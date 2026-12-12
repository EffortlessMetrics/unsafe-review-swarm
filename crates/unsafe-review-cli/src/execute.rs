use crate::command::{
    BaselineAddOptions, BaselineCommand, BaselineInitOptions, BaselineRefreshOptions,
    BaselineStatusOptions, CandidateCommand, CandidateImportOptions, CandidateLintOptions,
    CandidateListOptions, CandidateNewOptions, CandidateWitnessPlanOptions, CheckOptions, Command,
    ContextQuery, DiffInput, EnvFeatureSelect, ExternalPrSetupOptions, FirstPrOptions, Format,
    OutcomeOptions, ReceiptTemplateOptions, RepoOptions, SavedOutputReceiptOptions,
    SubcommandHelpTarget,
};
use serde_json::json;
#[cfg(unix)]
use signal_hook::consts::signal::{SIGINT, SIGTERM};
#[cfg(unix)]
use signal_hook::iterator::{Handle as SignalHandle, Signals};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::thread;
use std::time::{Duration, Instant};
use unsafe_review_core::{
    AnalysisAperture, AnalysisMode, AnalyzeInput, AnalyzeOutput, ApertureConfigurationInput,
    CardConfiguration, CardId, CargoCarefulReceiptInput, CfgInputs, ConcurrencyReceiptInput,
    ConfigurationArgs, DiffSource, DiscoveryOptions, EnvDiscoverOptions, EnvironmentSource,
    ImpactInventory, ImpactSubject, MiriReceiptInput, PolicyMode, ProofReceiptInput, Provenance,
    RepoScanPhase, RepoScanStatus, RepoStopReason, SanitizerReceiptInput, ScanCost, Scope,
    StageConfigurationInput, StageInventory, WITNESS_RECEIPT_SCHEMA_VERSION, WitnessReceipt,
    analyze, analyze_with_discovery, analyze_with_discovery_and_progress,
    analyze_with_discovery_and_repo_events, assemble_aperture, assemble_stage_inventory,
    audit_witness_receipts, baseline_add, baseline_init, baseline_init_preview,
    baseline_refresh_preview, baseline_status, changed_lines_in_diff, collect_context_range,
    compare_outcome_json, discover_environment, discover_repo_files, evaluate_configurations,
    evaluate_policy_report, evaluate_policy_report_from_output, lint_manual_candidate_text,
    load_manual_candidates, manual_candidate_implementer_handoff, new_manual_candidate_skeleton,
    read_manual_candidate, relate_same_owner, render_aperture_human, render_badge_jsons,
    render_baseline_refresh_human, render_baseline_refresh_json, render_baseline_status_human,
    render_baseline_status_json, render_comment_plan, render_configuration_human,
    render_gate_manifest, render_gate_manifest_repo, render_github_summary, render_human,
    render_human_short, render_impact_human, render_json, render_json_with_provenance,
    render_json_with_sections, render_lsp, render_manual_candidate_witness_plan, render_markdown,
    render_outcome_json, render_outcome_markdown, render_policy_report_json,
    render_policy_report_markdown, render_pr_summary, render_receipt_audit_json,
    render_receipt_audit_markdown, render_repair_queue, render_sarif, render_stages_human,
    render_usefulness_telemetry_with_cost, render_witness_plan, summarize_configurations,
    validate_witness_receipts,
};

mod agent;
mod base_materialization;
mod card_lookup;
mod confirm;
mod environment;
mod first_pr;
mod init;
mod movement_section;
mod scope;
mod work;

const NO_CHANGED_GAPS_MESSAGE: &str = "No changed unsafe-review gaps were found.";

/// Fail closed when a diff-scoped run resolved none of its changed Rust files
/// under the analysis root: emitting "no gaps found" over unscanned content
/// is the wrong-root footgun, not a clean review. A partially resolved scope
/// proceeds, but the missing files are returned for a loud warning so the
/// narrowed scope cannot pass unnoticed.
fn check_unresolved_diff_scope(output: &AnalyzeOutput) -> Result<Option<String>, String> {
    let mut missing: Vec<String> = output
        .unresolved_diff_files
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    missing.sort();
    let mut refused: Vec<String> = output
        .rejected_diff_files
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    refused.sort();
    // Hostile refusals (traversal, absolute, symlink-escaping paths) keep the
    // #1883 exit-0 contract: they are reported, never resolved, and never fail
    // the run. Only innocent absences can trigger the wrong-root error.
    if !refused.is_empty() && missing.is_empty() {
        return Ok(Some(format!(
            "warning: refused hostile diff paths (never resolved by design): {}",
            refused.join(", "),
        )));
    }
    if missing.is_empty() {
        return Ok(None);
    }
    if output.summary.changed_rust_files > 0 && output.diff_scoped_files.is_empty() {
        return Err(format!(
            "none of the {} changed Rust {} in the diff resolve under --root {} ({}); refusing to emit an empty review over unscanned content. Point --root at the tree containing the reviewed files, usually the PR head checkout",
            output.summary.changed_rust_files,
            if output.summary.changed_rust_files == 1 {
                "file"
            } else {
                "files"
            },
            output.root.display(),
            missing.join(", "),
        ));
    }
    let mut warning = format!(
        "warning: {}/{} changed Rust files not found under --root {} and were not scanned: {}. The review covers only the resolved files",
        missing.len(),
        output.summary.changed_rust_files,
        output.root.display(),
        missing.join(", "),
    );
    if !refused.is_empty() {
        warning.push_str(&format!(
            "; refused hostile paths (never resolved by design): {}",
            refused.join(", "),
        ));
    }
    Ok(Some(warning))
}
const NO_CHANGED_GAPS_LIMITATION: &str =
    "This does not prove the repo safe, UB-free, Miri-clean, or that any unsafe site executed.";
const FIRST_RUN_TRUST_BOUNDARY: &str = "static unsafe contract review only; not memory-safety proof, not UB-free status, not Miri-clean status, and not a site-execution claim unless a matching witness receipt says so.";

/// Shared exit-code contract footer for the top-level and review-command helps.
/// Exit codes are part of the scripting contract: agents branch on 0/1/2.
fn print_exit_code_footer() {
    println!("Exit codes:");
    println!("  0  ran to completion: clean, or advisory findings (advisory policy default)");
    println!("  1  ran to completion: no-new-debt policy found new or worsened coverage gaps");
    println!("  2  tool did not complete a review: usage, input/IO, or internal error");
    println!();
}
type FirstPrRenderer = fn(&AnalyzeOutput) -> String;

const REVIEW_KIT_ARTIFACT: &str = "review-kit.json";
const GATE_MANIFEST_ARTIFACT: &str = "unsafe-review-gate.json";
const RECEIPT_AUDIT_ARTIFACT: &str = "receipt-audit.md";
const RECEIPT_AUDIT_JSON_ARTIFACT: &str = "receipt-audit.json";
const POLICY_REPORT_JSON_ARTIFACT: &str = "policy-report.json";
const POLICY_REPORT_MARKDOWN_ARTIFACT: &str = "policy-report.md";
const MANUAL_CANDIDATES_ARTIFACT: &str = "manual-candidates.json";
const MOVEMENT_JSON_ARTIFACT: &str = "movement.json";
const MANUAL_REPAIR_QUEUE_ARTIFACT: &str = "manual-repair-queue.json";
const TOKMD_PACKETS_ARTIFACT: &str = "tokmd-packets.json";
const USEFULNESS_TELEMETRY_ARTIFACT: &str = "usefulness-telemetry.json";
const FIRST_PR_RENDERED_ARTIFACTS: [(&str, FirstPrRenderer); 8] = [
    ("cards.json", render_json),
    ("pr-summary.md", render_pr_summary),
    ("github-summary.md", render_github_summary),
    ("cards.sarif", render_sarif),
    ("comment-plan.json", render_comment_plan),
    ("witness-plan.md", render_witness_plan),
    ("lsp.json", render_lsp),
    ("repair-queue.json", render_repair_queue),
];
/// Bundle artifact filenames for `first-pr`, exposed so argument parsing can
/// reject a `--latency-out` destination that would overwrite one of them.
pub(crate) fn first_pr_artifact_names() -> &'static [&'static str] {
    &FIRST_PR_ARTIFACTS
}
const FIRST_PR_ARTIFACTS: [&str; 18] = [
    REVIEW_KIT_ARTIFACT,
    GATE_MANIFEST_ARTIFACT,
    "cards.json",
    "pr-summary.md",
    "github-summary.md",
    "cards.sarif",
    "comment-plan.json",
    "witness-plan.md",
    RECEIPT_AUDIT_ARTIFACT,
    RECEIPT_AUDIT_JSON_ARTIFACT,
    POLICY_REPORT_JSON_ARTIFACT,
    POLICY_REPORT_MARKDOWN_ARTIFACT,
    MANUAL_CANDIDATES_ARTIFACT,
    MANUAL_REPAIR_QUEUE_ARTIFACT,
    TOKMD_PACKETS_ARTIFACT,
    USEFULNESS_TELEMETRY_ARTIFACT,
    "lsp.json",
    "repair-queue.json",
];

/// Reject a `--root` that cannot be scanned, before any command runs.
///
/// Without this check a missing root surfaces the directory walker's raw IO
/// string, and a root that names a file scans nothing at all and reports
/// `cards: 0` — a clean review the user never actually ran.
fn ensure_review_root(root: &Path) -> Result<(), String> {
    if root.is_dir() {
        return Ok(());
    }
    Err(review_root_error(root, &root.try_exists(), root.is_file()))
}

/// Explain why a `--root` is not a usable scan directory.
///
/// `existence` is `Path::try_exists`, not `Path::exists`. `exists` collapses a
/// failed stat into `false`, so an unreadable directory would be reported as
/// missing and send the user hunting for a typo instead of a permission.
fn review_root_error(root: &Path, existence: &io::Result<bool>, is_file: bool) -> String {
    let hint =
        "Pass --root <dir> pointing at a Rust crate or workspace (default: the current directory).";
    let root = root.display();
    match existence {
        Ok(true) if is_file => format!("--root {root} is a file, not a directory. {hint}"),
        Ok(true) => format!("--root {root} is not a directory. {hint}"),
        Ok(false) => format!("--root {root} does not exist. {hint}"),
        Err(err) => format!("--root {root} cannot be read: {err}. {hint}"),
    }
}

pub(crate) fn execute(command: Command) -> Result<(), crate::RunFailure> {
    if let Some(root) = command.review_root() {
        ensure_review_root(root).map_err(crate::RunFailure::Tool)?;
    }
    match command {
        Command::Help => {
            print_help();
            Ok(())
        }
        Command::RepoHelp => {
            print_repo_help();
            Ok(())
        }
        Command::CandidateHelp => {
            print_candidate_help();
            Ok(())
        }
        Command::BaselineHelp => {
            print_baseline_help();
            Ok(())
        }
        Command::SubcommandHelp(target) => {
            print_subcommand_help(target);
            Ok(())
        }
        Command::Version => {
            println!("unsafe-review {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Support => {
            print_support();
            Ok(())
        }
        Command::Doctor { root } => doctor(&root).map_err(crate::RunFailure::Tool),
        Command::Init(options) => init::run(options).map_err(crate::RunFailure::Tool),
        Command::Check(options) => run_check(
            options,
            Scope::Diff,
            AnalysisMode::Draft,
            DiscoveryOptions::default(),
        ),
        Command::Repo(options) => repo(options),
        Command::Scope(options) => scope::run(&options).map_err(crate::RunFailure::Tool),
        Command::Work(options) => work::run(&options),
        Command::Agent(command) => agent::run(&command),
        Command::Environment(options) => {
            environment::run(&options).map_err(crate::RunFailure::Tool)
        }
        Command::Pilot(options) => run_check(
            options,
            Scope::Diff,
            AnalysisMode::Draft,
            DiscoveryOptions::default(),
        ),
        Command::FirstPr(options) => first_pr(options).map_err(crate::RunFailure::Tool),
        Command::PrSetup(options) => {
            pr_setup(options);
            Ok(())
        }
        Command::Badges { root, out } => badges(&root, &out).map_err(crate::RunFailure::Tool),
        Command::Explain { root, id, format } => {
            explain(&root, &id, format).map_err(crate::RunFailure::Tool)
        }
        Command::Context { root, query } => context(&root, query).map_err(crate::RunFailure::Tool),
        Command::Candidate(command) => candidate(command).map_err(crate::RunFailure::Tool),
        Command::Baseline(command) => run_baseline(command).map_err(crate::RunFailure::Tool),
        Command::Confirm(options) => confirm::run(options).map_err(crate::RunFailure::Tool),
        Command::ReceiptTemplate(options) => {
            receipt_template(options).map_err(crate::RunFailure::Tool)
        }
        Command::ReceiptValidate { root } => {
            receipt_validate(&root).map_err(crate::RunFailure::Tool)
        }
        Command::ReceiptAudit(options) => receipt_audit(options).map_err(crate::RunFailure::Tool),
        Command::ReceiptImportMiri(options) => {
            receipt_import_miri(options).map_err(crate::RunFailure::Tool)
        }
        Command::ReceiptImportCareful(options) => {
            receipt_import_careful(options).map_err(crate::RunFailure::Tool)
        }
        Command::ReceiptImportSanitizer(options) => {
            receipt_import_sanitizer(options).map_err(crate::RunFailure::Tool)
        }
        Command::ReceiptImportConcurrency(options) => {
            receipt_import_concurrency(options).map_err(crate::RunFailure::Tool)
        }
        Command::ReceiptImportProof(options) => {
            receipt_import_proof(options).map_err(crate::RunFailure::Tool)
        }
        Command::Outcome(options) => outcome(options).map_err(crate::RunFailure::Tool),
        Command::PolicyReport(options) => policy_report(options).map_err(crate::RunFailure::Tool),
        Command::Lsp => crate::lsp::serve().map_err(crate::RunFailure::Tool),
    }
}

fn print_support() {
    println!("unsafe-review support");
    println!();
    println!("Current posture:");
    println!("- ReviewCards: experimental; selected slices are fixture-backed or dogfood-backed.");
    println!(
        "- first-pr bundle: advisory; projects cards, summaries, SARIF, comment plans, witness plans, saved LSP JSON, and repair queues from ReviewCards, with manual candidates indexed separately."
    );
    println!(
        "- receipts: saved-output template/import/audit only; receipts attach external evidence to exact ReviewCard or manual candidate identities."
    );
    println!("- outcome comparison: saved snapshot comparison only.");
    println!("- policy report: advisory no-new-debt simulation only.");
    println!("- comment posting: not default.");
    println!("- source edits: not supported.");
    println!("- witness execution: not default.");
    println!("- blocking policy: not default.");
    println!(
        "- live LSP: re-analyzes the workspace on open/save/change; saved lsp.json remains the batch projection from first-pr."
    );
    println!();
    println!("Trust boundary:");
    println!("- static unsafe contract review only.");
    println!("- not memory-safety proof.");
    println!("- not UB-free status.");
    println!("- not Miri-clean status.");
    println!("- not a site-execution claim unless a matching witness receipt says so.");
    println!();
    println!("Docs:");
    println!("- docs/status/SUPPORT_SUMMARY.md");
    println!("- docs/status/SUPPORT_TIERS.md");
}

/// One evaluated configuration section for an explicit envelope selection.
struct ConfigurationBundle {
    digest: String,
    note: Option<String>,
    items: Vec<CardConfiguration>,
}

/// Evaluate card configurations when the caller selected an explicit
/// envelope (`--features` family or `--target`); `None` on default runs so
/// their output stays byte-stable. Environment discovery failure never fails
/// the run: feature and target atoms evaluate to unknown with a note.
fn configuration_bundle(
    root: &Path,
    features: &EnvFeatureSelect,
    target: Option<&str>,
    output: &AnalyzeOutput,
) -> Option<ConfigurationBundle> {
    if *features == EnvFeatureSelect::Default && target.is_none() {
        return None;
    }
    let selection = environment::feature_selection(features);
    let discover = EnvDiscoverOptions {
        probe_toolchain: true,
        expand_members: true,
        features: selection.clone(),
    };
    let (digest, note, inputs) = match discover_environment(
        root,
        EnvironmentSource::ExplicitCli,
        &discover,
    ) {
        Ok(env) => {
            let digest = env.digest.clone();
            let inputs = CfgInputs::from_environment(&env, target);
            (digest, None, inputs)
        }
        Err(err) => (
            "unknown".to_string(),
            Some(format!(
                "environment discovery failed ({err}); feature and target atoms stay unevaluated"
            )),
            CfgInputs::for_selection(&selection),
        ),
    };
    let items = evaluate_configurations(root, &output.cards, &inputs, &digest);
    Some(ConfigurationBundle {
        digest,
        note,
        items,
    })
}

/// Render human/json `check` output with any combination of additive
/// sections (configuration, aperture, impact, stages) in a fixed order.
/// Default runs select nothing and render exactly the historical output.
#[allow(
    clippy::too_many_arguments,
    reason = "one additive section per parameter keeps default runs byte-stable without a params-struct churn across the single call site"
)]
fn render_check_sections(
    output: &AnalyzeOutput,
    format: &Format,
    short: bool,
    provenance: Option<&Provenance>,
    bundle: Option<&ConfigurationBundle>,
    aperture: Option<&AnalysisAperture>,
    impact: Option<&ImpactInventory>,
    stages: Option<&StageInventory>,
) -> String {
    let selected = bundle.is_some() || aperture.is_some() || impact.is_some() || stages.is_some();
    if !selected {
        return render_with_format_and_provenance(output, format, short, provenance);
    }
    match format {
        Format::Human => {
            let mut rendered = if short {
                render_human_short(output)
            } else {
                render_human(output)
            };
            if let Some(bundle) = bundle {
                rendered.push_str(&render_configuration_human(
                    &bundle.items,
                    &bundle.digest,
                    bundle.note.as_deref(),
                ));
            }
            if let Some(aperture) = aperture {
                rendered.push_str(&render_aperture_human(aperture));
            }
            if let Some(impact) = impact {
                rendered.push_str(&render_impact_human(impact));
            }
            if let Some(stages) = stages {
                rendered.push_str(&render_stages_human(stages));
            }
            rendered
        }
        Format::Json => render_json_with_sections(
            output,
            provenance,
            bundle.map(|bundle| ConfigurationArgs {
                environment_digest: &bundle.digest,
                note: bundle.note.as_deref(),
                items: &bundle.items,
            }),
            aperture.cloned(),
            impact.cloned(),
            stages.cloned(),
        ),
        _ => render_with_format_and_provenance(output, format, short, provenance),
    }
}

/// Footer builder for a framed `run_check` invocation: rendered after the
/// analysis output is known, so it can name exact card follow-ups.
pub(crate) type CheckFooter = Box<dyn FnOnce(&AnalyzeOutput) -> String>;

/// Framing for one `run_check` invocation: which command name the latency
/// receipt carries, plus an optional human-only header/footer around the
/// rendered output. `check` and `pilot` pass no frame; `work` names its
/// scope, identities, and copyable next commands.
pub(crate) struct CheckFrame {
    pub command_name: &'static str,
    pub header: Option<String>,
    pub footer: Option<CheckFooter>,
}

fn run_check(
    options: CheckOptions,
    scope: Scope,
    mode: AnalysisMode,
    discovery: DiscoveryOptions,
) -> Result<(), crate::RunFailure> {
    let diff = diff_source(&options).map_err(crate::RunFailure::Tool)?;
    run_check_with_diff(
        options,
        scope,
        mode,
        discovery,
        diff,
        CheckFrame {
            command_name: "check",
            header: None,
            footer: None,
        },
    )
}

fn run_check_with_diff(
    options: CheckOptions,
    scope: Scope,
    mode: AnalysisMode,
    discovery: DiscoveryOptions,
    diff: DiffSource,
    frame: CheckFrame,
) -> Result<(), crate::RunFailure> {
    let mut clock = crate::latency::PhaseClock::start();
    let scope_name = scope.as_str();
    let provenance = build_provenance(&options);
    // Captured before `options.root` moves into the analysis input: the
    // configuration projection re-reads card files from the same root.
    let config_root = options.root.clone();
    let config_features = options.env_features.clone();
    let config_target = options.target.clone();
    // Captured before `diff` moves into the analysis input, and only when
    // `--impact` is selected: parsing the diff twice on every run would
    // waste a full parse plus a second diff-file read for nothing.
    let impact_changed = options.impact.then(|| changed_lines_in_diff(&diff));
    clock.tick(crate::latency::PHASE_INPUT);
    let policy = options.policy.clone();
    let output = analyze_with_discovery(
        AnalyzeInput {
            root: options.root,
            scope,
            diff,
            mode,
            policy,
            include_unchanged_tests: true,
            max_cards: options.max_cards,
        },
        discovery,
    )
    .map_err(crate::RunFailure::Tool)?;
    clock.tick(crate::latency::PHASE_ANALYZE);
    if let Some(warning) = check_unresolved_diff_scope(&output).map_err(crate::RunFailure::Tool)? {
        eprintln!("{warning}");
    }
    let bundle = configuration_bundle(
        &config_root,
        &config_features,
        config_target.as_deref(),
        &output,
    );
    let aperture = options.aperture.then(|| {
        let config = bundle.as_ref().map(|bundle| ApertureConfigurationInput {
            environment_digest: &bundle.digest,
            note: bundle.note.as_deref(),
            counts: summarize_configurations(&bundle.items),
        });
        assemble_aperture(&output, config)
    });
    let impact = impact_changed.as_ref().map(|changed| {
        let subjects: Vec<ImpactSubject> = output.cards.iter().map(ImpactSubject::from).collect();
        relate_same_owner(&config_root, changed, &subjects)
    });
    // Assembled after impact and the configuration bundle so the inventory
    // can reference both, including a failed environment discovery;
    // selecting `--stages` changes nothing else about the run, and default
    // runs skip this entirely.
    let stages = options.stages.then(|| {
        assemble_stage_inventory(
            &output,
            impact.as_ref(),
            bundle.as_ref().map(|bundle| StageConfigurationInput {
                environment_digest: bundle.digest.as_str(),
                note: bundle.note.as_deref(),
            }),
        )
    });
    let rendered = render_check_sections(
        &output,
        &options.format,
        options.short,
        Some(&provenance),
        bundle.as_ref(),
        aperture.as_ref(),
        impact.as_ref(),
        stages.as_ref(),
    );
    clock.tick(crate::latency::PHASE_PROJECTIONS);
    // The work frame wraps human output only: headers and next-command
    // footers are console guidance, never part of a machine artifact.
    let framed = match (&options.format, frame.header, frame.footer) {
        (Format::Human, header, footer) => {
            let mut out = String::new();
            if let Some(header) = header {
                out.push_str(&header);
            }
            out.push_str(&rendered);
            if let Some(footer) = footer {
                out.push_str(&footer(&output));
            }
            out
        }
        _ => rendered,
    };
    let output_bytes = framed.len() as u64;
    if let Some(path) = options.out {
        ensure_parent_dir(&path).map_err(crate::RunFailure::Tool)?;
        fs::write(&path, &framed).map_err(|err| {
            crate::RunFailure::Tool(format!("write {} failed: {err}", path.display()))
        })?;
    } else {
        println!("{framed}");
    }
    clock.tick(crate::latency::PHASE_ARTIFACT_WRITES);
    let policy_result = enforce_policy(&output);
    clock.tick(crate::latency::PHASE_POLICY_EVAL);
    let options_digest = crate::latency::digest_check_options(
        options.policy.as_str(),
        options.max_cards,
        &format!("{:?}", options.format),
        options.short,
    );
    let outcome = crate::latency::LatencyOutcome {
        policy: if policy_result.is_ok() {
            crate::latency::PolicyOutcome::Pass
        } else {
            crate::latency::PolicyOutcome::Fail
        },
        scan_capped: output.summary.scan_capped,
        card_cap: output.summary.card_cap,
        unresolved_diff_files: output.unresolved_diff_files.len(),
        rejected_diff_files: output.rejected_diff_files.len(),
    };
    crate::latency::write_receipt_if_requested(crate::latency::ReceiptParams {
        path: options.latency_out.as_deref(),
        command: frame.command_name,
        scope: scope_name,
        provenance: &provenance,
        options_digest: &options_digest,
        outcome: &outcome,
        clock: &clock,
        cards: output.cards.len(),
        output_bytes_total: output_bytes,
    })
    .map_err(crate::RunFailure::Tool)?;
    policy_result?;
    Ok(())
}

fn repo(options: RepoOptions) -> Result<(), crate::RunFailure> {
    if options.list_files {
        return repo_list_files(options).map_err(crate::RunFailure::Tool);
    }
    run_repo_check(options)
}

fn run_repo_check(options: RepoOptions) -> Result<(), crate::RunFailure> {
    let mut clock = crate::latency::PhaseClock::start();
    let options_digest = crate::latency::digest_repo_options(
        options.check.policy.as_str(),
        options.check.max_cards,
        &format!("{:?}", options.check.format),
        options.check.short,
        &options.discovery,
        options.timeout_seconds,
    );
    let check = options.check;
    let provenance = build_provenance(&check);
    let diff = diff_source(&check).map_err(crate::RunFailure::Tool)?;
    clock.tick(crate::latency::PHASE_INPUT);
    let policy = check.policy.clone();
    let report_path = check.out.clone();
    let partial_path = report_path.as_deref().map(repo_partial_path);
    let status_path = report_path.as_deref().map(repo_status_path);
    let scan_scope = RepoScanScopeMetadata::new(&check.root, &options.discovery);
    let mut reporter = RepoStatusReporter::new(
        status_path,
        partial_path.clone(),
        options.progress,
        check.format.clone(),
        check.short,
        options.timeout_seconds,
        scan_scope,
    )
    .map_err(crate::RunFailure::Tool)?;
    if let Some(path) = reporter.status_path.as_deref() {
        write_scan_start_stub(path, &reporter.scan_scope).map_err(crate::RunFailure::Tool)?;
    }
    maybe_pause_for_repo_interrupt_test();
    maybe_exit_for_repo_stub_test();
    let input = AnalyzeInput {
        root: check.root,
        scope: Scope::Repo,
        diff,
        mode: AnalysisMode::Repo,
        policy,
        include_unchanged_tests: true,
        max_cards: check.max_cards,
    };
    let result = if partial_path.is_some() {
        analyze_with_discovery_and_repo_events(input, options.discovery, |event| {
            reporter.record_event(&event.status, event.partial_output.as_ref())
        })
    } else {
        analyze_with_discovery_and_progress(input, options.discovery, |status| {
            reporter.record_event(status, None)
        })
    };
    let output = match result {
        Ok(output) => output,
        Err(err) => {
            return Err(crate::RunFailure::Tool(repo_incomplete_error(
                &mut reporter,
                &err,
                partial_path.as_deref(),
            )));
        }
    };
    if reporter.files_discovered() == 0 {
        eprintln!(
            "unsafe-review repo: no Rust files selected after include/exclude/ignores; check --root, --include, --exclude, --[no-]large-repo-ignores, and --[no-]respect-gitignore"
        );
    }
    clock.tick(crate::latency::PHASE_ANALYZE);
    let rendered =
        render_with_format_and_provenance(&output, &check.format, check.short, Some(&provenance));
    clock.tick(crate::latency::PHASE_PROJECTIONS);
    let rendered_bytes = rendered.len() as u64;
    if let Some(path) = report_path {
        let partial = repo_partial_path(&path);
        let output_bytes = match write_repo_report(&path, &partial, rendered) {
            Ok(bytes) => bytes,
            Err(err) => {
                return Err(crate::RunFailure::Tool(repo_incomplete_error(
                    &mut reporter,
                    &err,
                    Some(&partial),
                )));
            }
        };
        // Stamp the output byte count into the status sidecar now that the final
        // report has been written.  Errors here are non-fatal — the report is
        // already safely written; we surface the warning but do not fail the run.
        if let Err(err) = reporter.record_final_output_bytes(output_bytes) {
            eprintln!(
                "unsafe-review repo: warning: failed to update output_bytes in status sidecar: {err}"
            );
        }
        // Emit the gate manifest (SPEC-0034 parity with first-pr).
        // The manifest goes in the same directory as the main report, named
        // `unsafe-review-gate.json`.  The `cards` artifact pointer is the
        // basename of the report file so consumers can locate the ReviewCard
        // dataset relative to the manifest.  Errors are non-fatal: the report
        // is already written; we surface the warning but do not fail the run.
        // The manifest is advisory posture only — not a merge verdict, not
        // proof, not UB-free/Miri-clean/site-execution.
        let report_filename = path
            .file_name()
            .map(|n| n.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|| path.to_string_lossy().replace('\\', "/"));
        let gate_manifest_path = path
            .parent()
            .map(|dir| dir.join(GATE_MANIFEST_ARTIFACT))
            .unwrap_or_else(|| std::path::PathBuf::from(GATE_MANIFEST_ARTIFACT));
        if let Err(err) = write_artifact(
            &gate_manifest_path,
            render_gate_manifest_repo(&output, &report_filename),
        ) {
            eprintln!(
                "unsafe-review repo: warning: failed to write {}: {err}",
                gate_manifest_path.display()
            );
        }
    } else {
        println!("{rendered}");
    }
    clock.tick(crate::latency::PHASE_ARTIFACT_WRITES);
    let policy_result = enforce_policy(&output);
    clock.tick(crate::latency::PHASE_POLICY_EVAL);
    let outcome = crate::latency::LatencyOutcome {
        policy: if policy_result.is_ok() {
            crate::latency::PolicyOutcome::Pass
        } else {
            crate::latency::PolicyOutcome::Fail
        },
        scan_capped: output.summary.scan_capped,
        card_cap: output.summary.card_cap,
        unresolved_diff_files: output.unresolved_diff_files.len(),
        rejected_diff_files: output.rejected_diff_files.len(),
    };
    crate::latency::write_receipt_if_requested(crate::latency::ReceiptParams {
        path: check.latency_out.as_deref(),
        command: "repo",
        scope: "repo",
        provenance: &provenance,
        options_digest: &options_digest,
        outcome: &outcome,
        clock: &clock,
        cards: output.cards.len(),
        output_bytes_total: rendered_bytes,
    })
    .map_err(crate::RunFailure::Tool)?;
    policy_result?;
    Ok(())
}

fn repo_list_files(options: RepoOptions) -> Result<(), String> {
    let root = options.check.root.clone();
    let scan_scope = RepoScanScopeMetadata::new(&root, &options.discovery);
    let files = discover_repo_files(root.clone(), options.discovery)?;
    let rendered = render_repo_file_list(&root, &files, &options.check.format, &scan_scope)?;
    if let Some(path) = options.check.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn render_repo_file_list(
    root: &Path,
    files: &[PathBuf],
    format: &Format,
    scan_scope: &RepoScanScopeMetadata,
) -> Result<String, String> {
    match format {
        Format::Human => Ok(render_repo_file_list_human(root, files)),
        Format::Json => render_repo_file_list_json(root, files, scan_scope),
        Format::Markdown => Ok(render_repo_file_list_markdown(root, files, scan_scope)),
        _ => Err("repo --list-files only supports human, json, or markdown output".to_string()),
    }
}

fn render_repo_file_list_human(root: &Path, files: &[PathBuf]) -> String {
    let mut rendered = format!(
        "unsafe-review repo file list\nroot: {}\nfiles: {}\n",
        root.display(),
        files.len()
    );
    for file in files {
        rendered.push_str(&repo_path_display(file));
        rendered.push('\n');
    }
    rendered
}

fn render_repo_file_list_json(
    root: &Path,
    files: &[PathBuf],
    scan_scope: &RepoScanScopeMetadata,
) -> Result<String, String> {
    let file_paths = files
        .iter()
        .map(|file| repo_path_display(file))
        .collect::<Vec<_>>();
    let value = serde_json::json!({
        "schema_version": "repo-file-list/v1",
        "tool": "unsafe-review",
        "tool_version": env!("CARGO_PKG_VERSION"),
        "mode": "repo_list_files",
        "root": root.display().to_string(),
        "scan_scope": repo_scan_scope_json(scan_scope),
        "summary": {
            "selected_rust_files": file_paths.len(),
            "analysis_run": false,
            "reviewcards_created": 0,
            "witnesses_run": false,
        },
        "files": file_paths,
        "trust_boundary": repo_file_list_trust_boundary(),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render repo file list JSON failed: {err}"))?;
    rendered.push('\n');
    Ok(rendered)
}

fn render_repo_file_list_markdown(
    root: &Path,
    files: &[PathBuf],
    scan_scope: &RepoScanScopeMetadata,
) -> String {
    let mut out = String::new();
    out.push_str("# unsafe-review repo file list\n\n");
    out.push_str("Selected Rust files from the repo discovery pipeline.\n\n");
    out.push_str("## Summary\n\n");
    out.push_str(&format!("- Root: `{}`\n", root.display()));
    out.push_str(&format!("- Selected Rust files: `{}`\n", files.len()));
    out.push_str("- Analysis run: `false`\n");
    out.push_str("- ReviewCards created: `0`\n");
    out.push_str("- Witnesses run: `false`\n\n");
    out.push_str("## Scan Scope\n\n");
    out.push_str(&format!(
        "- Include: `{}`\n",
        repo_scope_patterns_display(&scan_scope.include)
    ));
    out.push_str(&format!(
        "- Exclude: `{}`\n",
        repo_scope_patterns_display(&scan_scope.exclude)
    ));
    out.push_str(&format!(
        "- Respect gitignore: `{}`\n",
        scan_scope.respect_gitignore
    ));
    out.push_str(&format!(
        "- Large-repo ignores: `{}`\n",
        scan_scope.large_repo_ignores
    ));
    out.push_str(&format!(
        "- Max files: `{}`\n\n",
        scan_scope
            .max_files
            .map(|max_files| max_files.to_string())
            .unwrap_or_else(|| "none".to_string())
    ));
    out.push_str("## Files\n\n");
    if files.is_empty() {
        out.push_str("No Rust files selected.\n\n");
    } else {
        for file in files {
            out.push_str(&format!("- `{}`\n", repo_path_display(file)));
        }
        out.push('\n');
    }
    out.push_str("## Trust Boundary\n\n");
    out.push_str(repo_file_list_trust_boundary());
    out.push('\n');
    out
}

fn repo_scope_patterns_display(patterns: &[String]) -> String {
    if patterns.is_empty() {
        "all".to_string()
    } else {
        patterns.join(", ")
    }
}

fn repo_file_list_trust_boundary() -> &'static str {
    "File selection dry run only; this does not analyze files, create ReviewCards, execute witnesses, prove site reach, prove repository safety, or make UB-free/Miri-clean claims."
}

fn repo_path_display(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

struct RepoStatusReporter {
    status_path: Option<PathBuf>,
    partial_path: Option<PathBuf>,
    progress: bool,
    timeout_seconds: Option<u64>,
    timeout: Option<Duration>,
    started: Instant,
    last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    format: Format,
    short: bool,
    scan_scope: RepoScanScopeMetadata,
    last_phase: Option<String>,
    last_discovery_heartbeat: usize,
    last_scan_heartbeat: usize,
    /// Set true the moment `record_event` detects a `--timeout-seconds` timeout
    /// and returns the timeout error.  This is the single source of truth that
    /// distinguishes a timeout incomplete-scan from an analysis/write error on
    /// the shared `record_incomplete` path.
    hit_timeout: bool,
    _signal_guard: Option<RepoSignalGuard>,
}

#[derive(Clone, Debug)]
struct RepoScanScopeMetadata {
    root: PathBuf,
    include: Vec<String>,
    exclude: Vec<String>,
    respect_gitignore: bool,
    large_repo_ignores: bool,
    max_files: Option<usize>,
}

impl RepoScanScopeMetadata {
    fn new(root: &Path, discovery: &DiscoveryOptions) -> Self {
        Self {
            root: root.to_path_buf(),
            include: discovery.include.clone(),
            exclude: discovery.exclude.clone(),
            respect_gitignore: discovery.respect_gitignore,
            large_repo_ignores: discovery.large_repo_ignores,
            max_files: discovery.max_files,
        }
    }
}

impl RepoStatusReporter {
    fn new(
        status_path: Option<PathBuf>,
        partial_path: Option<PathBuf>,
        progress: bool,
        format: Format,
        short: bool,
        timeout_seconds: Option<u64>,
        scan_scope: RepoScanScopeMetadata,
    ) -> Result<Self, String> {
        let last_status = Arc::new(Mutex::new(None));
        let partial_output = Arc::new(Mutex::new(None));
        let signal_guard = install_repo_signal_guard(
            status_path.clone(),
            partial_path.clone(),
            last_status.clone(),
            partial_output.clone(),
            format.clone(),
            scan_scope.clone(),
        )?;
        Ok(Self {
            status_path,
            partial_path,
            progress,
            timeout_seconds,
            timeout: timeout_seconds.map(Duration::from_secs),
            started: Instant::now(),
            last_status,
            partial_output,
            format,
            short,
            scan_scope,
            last_phase: None,
            last_discovery_heartbeat: 0,
            last_scan_heartbeat: 0,
            hit_timeout: false,
            _signal_guard: signal_guard,
        })
    }

    fn record_event(
        &mut self,
        status: &RepoScanStatus,
        partial_output: Option<&AnalyzeOutput>,
    ) -> Result<(), String> {
        let mut status = status.clone();
        self.refresh_elapsed(&mut status);
        *self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))? = Some(status.clone());
        if let Some(output) = partial_output {
            *self
                .partial_output
                .lock()
                .map_err(|err| format!("repo partial output lock poisoned: {err}"))? =
                Some(output.clone());
        }
        maybe_pause_for_repo_interrupt_after_scan(&status);
        self.refresh_elapsed(&mut status);
        *self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))? = Some(status.clone());
        if let Some(path) = &self.status_path {
            ensure_parent_dir(path)?;
            fs::write(path, render_repo_scan_status(&status, &self.scan_scope)?)
                .map_err(|err| format!("write {} failed: {err}", path.display()))?;
        }
        if self.progress && self.should_print(&status) {
            eprintln!("{}", format_repo_progress(&status));
        }
        if self.timed_out(&status) {
            self.hit_timeout = true;
            return Err(self.timeout_error());
        }
        Ok(())
    }

    fn record_incomplete(
        &mut self,
        error: &str,
        partial_path: Option<&Path>,
    ) -> Result<Option<PathBuf>, String> {
        let Some(path) = self.status_path.clone() else {
            return Ok(None);
        };
        ensure_parent_dir(&path)?;
        let last_status = self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))?
            .clone();
        // A timeout is only ever surfaced when `record_event` detects it and
        // returns the timeout error (setting `hit_timeout`).  Every other
        // incomplete stop on this shared path — analysis error mid-scan or a
        // report-write failure — is an `Error`, not a timeout.
        let stop_reason = if self.hit_timeout {
            RepoStopReason::Timeout
        } else {
            RepoStopReason::Error
        };
        fs::write(
            &path,
            render_repo_scan_incomplete_status(
                last_status.as_ref(),
                error,
                partial_path.filter(|path| path.exists()),
                &self.scan_scope,
                stop_reason,
            )?,
        )
        .map_err(|err| format!("write {} failed: {err}", path.display()))?;
        Ok(Some(path))
    }

    fn should_print(&mut self, status: &RepoScanStatus) -> bool {
        let phase = status.phase.as_str();
        let phase_changed = self.last_phase.as_deref() != Some(phase);
        if phase_changed {
            self.last_phase = Some(phase.to_string());
            return true;
        }
        if status.completed {
            return true;
        }
        if status.files_scanned >= self.last_scan_heartbeat + 100 {
            self.last_scan_heartbeat = status.files_scanned;
            return true;
        }
        if status.files_discovered >= self.last_discovery_heartbeat + 100 {
            self.last_discovery_heartbeat = status.files_discovered;
            return true;
        }
        false
    }

    fn write_partial_report(&self) -> Result<Option<PathBuf>, String> {
        let Some(path) = self.partial_path.as_ref() else {
            return Ok(None);
        };
        let partial_output = self
            .partial_output
            .lock()
            .map_err(|err| format!("repo partial output lock poisoned: {err}"))?
            .clone();
        let Some(output) = partial_output else {
            return Ok(None);
        };
        ensure_parent_dir(path)?;
        fs::write(path, render_with_format(&output, &self.format, self.short))
            .map_err(|err| format!("write partial repo report {} failed: {err}", path.display()))?;
        Ok(Some(path.clone()))
    }

    fn refresh_elapsed(&self, status: &mut RepoScanStatus) {
        status.elapsed_ms = status.elapsed_ms.max(self.elapsed_ms());
    }

    fn elapsed_ms(&self) -> u64 {
        self.started
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
    }

    fn timed_out(&self, status: &RepoScanStatus) -> bool {
        // A capped scan (stop_reason == MaxCards) is a terminal success, not a
        // timeout, even if the timeout clock has elapsed by the time the final
        // capped event arrives.  Only treat a non-terminal, non-capped status as
        // timed-out to avoid misreporting a successful max-cards run as timeout.
        if status.stop_reason == RepoStopReason::MaxCards {
            return false;
        }
        !status.completed
            && self
                .timeout
                .is_some_and(|timeout| self.started.elapsed() >= timeout)
    }

    fn timeout_error(&self) -> String {
        let seconds = self.timeout_seconds.unwrap_or_default();
        format!(
            "repo scan timed out after {seconds}s; use --include/--exclude/--max-files or a scoped --root to reduce scan scope"
        )
    }

    fn files_discovered(&self) -> usize {
        self.last_status
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|s| s.files_discovered))
            .unwrap_or(0)
    }

    /// Stamp the output byte count into the last-known status and re-write the
    /// status sidecar.  Called once, after the final report file is successfully
    /// written.  No-op when no `--out` path was given (stdout-only runs).
    ///
    /// The byte count is the disk footprint of this run's output artifact —
    /// diagnostic only, not a coverage claim, proof, UB-free, Miri-clean,
    /// site-execution, or performance guarantee.
    fn record_final_output_bytes(&mut self, output_bytes: u64) -> Result<(), String> {
        let Some(path) = self.status_path.clone() else {
            return Ok(());
        };
        let mut last_status = self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))?;
        let Some(ref mut status) = *last_status else {
            return Ok(());
        };
        status.output_bytes = Some(output_bytes);
        ensure_parent_dir(&path)?;
        fs::write(&path, render_repo_scan_status(status, &self.scan_scope)?)
            .map_err(|err| format!("write {} failed: {err}", path.display()))
    }
}

#[cfg(unix)]
struct RepoSignalState {
    status_path: Option<PathBuf>,
    partial_path: Option<PathBuf>,
    last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    format: Format,
    scan_scope: RepoScanScopeMetadata,
}

#[cfg(unix)]
struct RepoInterruptedArtifacts {
    status_path: PathBuf,
    partial_path: Option<PathBuf>,
}

#[cfg(unix)]
impl RepoSignalState {
    fn record_interrupted(
        &self,
        signal_name: &str,
    ) -> Result<Option<RepoInterruptedArtifacts>, String> {
        let Some(path) = self.status_path.as_ref() else {
            return Ok(None);
        };
        let last_status = self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))?
            .clone();
        let partial_path = self.write_interrupted_partial()?;
        ensure_parent_dir(path)?;
        fs::write(
            path,
            render_repo_scan_interrupted_status(
                last_status.as_ref(),
                signal_name,
                partial_path.as_deref(),
                &self.scan_scope,
            )?,
        )
        .map_err(|err| format!("write {} failed: {err}", path.display()))?;
        Ok(Some(RepoInterruptedArtifacts {
            status_path: path.clone(),
            partial_path,
        }))
    }

    fn write_interrupted_partial(&self) -> Result<Option<PathBuf>, String> {
        let Some(path) = self.partial_path.as_ref() else {
            return Ok(None);
        };
        let partial_output = self
            .partial_output
            .lock()
            .map_err(|err| format!("repo partial output lock poisoned: {err}"))?
            .clone();
        let Some(output) = partial_output else {
            return Ok(None);
        };
        ensure_parent_dir(path)?;
        // Signal-interrupt partials keep the full rendering: an interrupted
        // scan needs complete detail for diagnosis, not the short summary.
        fs::write(path, render_with_format(&output, &self.format, false))
            .map_err(|err| format!("write partial repo report {} failed: {err}", path.display()))?;
        Ok(Some(path.clone()))
    }
}

#[cfg(unix)]
struct RepoSignalGuard {
    handle: SignalHandle,
    thread: Option<thread::JoinHandle<()>>,
}

#[cfg(not(unix))]
struct RepoSignalGuard;

#[cfg(unix)]
impl Drop for RepoSignalGuard {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(thread) = self.thread.take() {
            let _joined = thread.join();
        }
    }
}

fn install_repo_signal_guard(
    status_path: Option<PathBuf>,
    partial_path: Option<PathBuf>,
    last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    format: Format,
    scan_scope: RepoScanScopeMetadata,
) -> Result<Option<RepoSignalGuard>, String> {
    install_repo_signal_guard_impl(
        status_path,
        partial_path,
        last_status,
        partial_output,
        format,
        scan_scope,
    )
}

#[cfg(unix)]
fn install_repo_signal_guard_impl(
    status_path: Option<PathBuf>,
    partial_path: Option<PathBuf>,
    last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    format: Format,
    scan_scope: RepoScanScopeMetadata,
) -> Result<Option<RepoSignalGuard>, String> {
    let state = RepoSignalState {
        status_path,
        partial_path,
        last_status,
        partial_output,
        format,
        scan_scope,
    };
    let mut signals = Signals::new([SIGTERM, SIGINT])
        .map_err(|err| format!("install repo signal handler failed: {err}"))?;
    let handle = signals.handle();
    let thread = thread::spawn(move || {
        if let Some(signal) = signals.forever().next() {
            let signal_name = repo_signal_name(signal);
            match state.record_interrupted(signal_name) {
                Ok(Some(artifacts)) => {
                    eprintln!(
                        "unsafe-review repo: interrupted by {signal_name}; incomplete repo status written to {}",
                        artifacts.status_path.display()
                    );
                    if let Some(partial_path) = artifacts.partial_path {
                        eprintln!(
                            "unsafe-review repo: partial repo report kept at {}",
                            partial_path.display()
                        );
                    }
                }
                Ok(None) => eprintln!(
                    "unsafe-review repo: interrupted by {signal_name}; rerun with --out to keep <out>.status.json"
                ),
                Err(err) => eprintln!(
                    "unsafe-review repo: interrupted by {signal_name}; failed to write incomplete repo status: {err}"
                ),
            }
            std::process::exit(128 + signal);
        }
    });
    Ok(Some(RepoSignalGuard {
        handle,
        thread: Some(thread),
    }))
}

#[cfg(not(unix))]
fn install_repo_signal_guard_impl(
    _status_path: Option<PathBuf>,
    _partial_path: Option<PathBuf>,
    _last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    _partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    _format: Format,
    _scan_scope: RepoScanScopeMetadata,
) -> Result<Option<RepoSignalGuard>, String> {
    Ok(None)
}

#[cfg(unix)]
fn repo_signal_name(signal: i32) -> &'static str {
    match signal {
        SIGTERM => "SIGTERM",
        SIGINT => "SIGINT",
        _ => "signal",
    }
}

fn render_repo_scan_status(
    status: &RepoScanStatus,
    scan_scope: &RepoScanScopeMetadata,
) -> Result<String, String> {
    let (operator_state, partial, stop_reason) = if status.partial {
        // max-cards cap: successful but bounded — not failure, not signal.
        ("capped", true, status.stop_reason.as_str())
    } else {
        ("complete", false, status.stop_reason.as_str())
    };
    // Render per-file timings when present.  The field is absent (null) for
    // large scans (>= FILE_TIMINGS_CAP files) — truncation honesty: we do not
    // silently emit a partial list.  Diagnostic only; not a proof, coverage
    // claim, UB-free, Miri-clean, site-execution, or performance guarantee.
    let file_timings_json = status.file_timings.as_ref().map(|timings| {
        timings
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "file": repo_path_display(&entry.file),
                    "scan_ms": entry.scan_ms,
                    "bytes": entry.bytes,
                    "lines": entry.lines,
                    "sites": entry.sites,
                })
            })
            .collect::<Vec<_>>()
    });
    let value = serde_json::json!({
        "schema_version": status.schema_version.as_str(),
        "phase": status.phase.as_str(),
        "scan_scope": repo_scan_scope_json(scan_scope),
        "elapsed_ms": status.elapsed_ms,
        "files_discovered": status.files_discovered,
        "files_scanned": status.files_scanned,
        "files_remaining": files_remaining(status),
        "cards_found": status.cards_found,
        "last_path": status.last_path.as_ref().map(|path| repo_path_display(path)),
        "completed": status.completed,
        "partial": partial,
        "stop_reason": stop_reason,
        "cap": status.cap,
        "file_timings": file_timings_json,
        // Total bytes written to the output artifact for this run.  Present only
        // when the final report was successfully written; null otherwise.
        // Diagnostic aperture only — not a coverage claim, proof, UB-free,
        // Miri-clean, site-execution, or performance guarantee.
        "output_bytes": status.output_bytes,
        "error": null,
        "signal": null,
        "partial_path": null,
        "operator": repo_status_operator_json(operator_state, None, status.cap),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render repo status JSON failed: {err}"))?;
    rendered.push('\n');
    Ok(rendered)
}

fn render_repo_scan_incomplete_status(
    status: Option<&RepoScanStatus>,
    error: &str,
    partial_path: Option<&Path>,
    scan_scope: &RepoScanScopeMetadata,
    stop_reason: RepoStopReason,
) -> Result<String, String> {
    let value = serde_json::json!({
        "schema_version": status
            .map(|status| status.schema_version.as_str())
            .unwrap_or("repo-scan-status/v1"),
        "phase": "failed",
        "scan_scope": repo_scan_scope_json(scan_scope),
        "elapsed_ms": status.map_or(0, |status| status.elapsed_ms),
        "files_discovered": status.map_or(0, |status| status.files_discovered),
        "files_scanned": status.map_or(0, |status| status.files_scanned),
        "files_remaining": status.map_or(0, files_remaining),
        "cards_found": status.map_or(0, |status| status.cards_found),
        "last_path": status
            .and_then(|status| status.last_path.as_ref())
            .map(|path| repo_path_display(path)),
        "completed": false,
        "partial": true,
        "stop_reason": stop_reason.as_str(),
        "cap": null,
        // Per-file timings are not available in incomplete/error states; the field
        // is null rather than a partial list (truncation honesty).
        "file_timings": serde_json::Value::Null,
        // No output artifact was produced for an incomplete scan.
        "output_bytes": serde_json::Value::Null,
        "error": error,
        "signal": null,
        "partial_path": partial_path.map(|path| path.display().to_string()),
        "operator": repo_status_operator_json("failed", partial_path, None),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render repo status JSON failed: {err}"))?;
    rendered.push('\n');
    Ok(rendered)
}

#[cfg(unix)]
fn render_repo_scan_interrupted_status(
    status: Option<&RepoScanStatus>,
    signal_name: &str,
    partial_path: Option<&Path>,
    scan_scope: &RepoScanScopeMetadata,
) -> Result<String, String> {
    let value = serde_json::json!({
        "schema_version": status
            .map(|status| status.schema_version.as_str())
            .unwrap_or("repo-scan-status/v1"),
        "phase": "terminated",
        "scan_scope": repo_scan_scope_json(scan_scope),
        "elapsed_ms": status.map_or(0, |status| status.elapsed_ms),
        "files_discovered": status.map_or(0, |status| status.files_discovered),
        "files_scanned": status.map_or(0, |status| status.files_scanned),
        "files_remaining": status.map_or(0, files_remaining),
        "cards_found": status.map_or(0, |status| status.cards_found),
        "last_path": status
            .and_then(|status| status.last_path.as_ref())
            .map(|path| repo_path_display(path)),
        "completed": false,
        "partial": true,
        "stop_reason": RepoStopReason::Terminated.as_str(),
        "cap": null,
        // Per-file timings are not available in signal-interrupted states; the field
        // is null rather than a partial list (truncation honesty).
        "file_timings": serde_json::Value::Null,
        // No output artifact was produced for a signal-interrupted scan.
        "output_bytes": serde_json::Value::Null,
        "error": format!("repo scan interrupted by {signal_name}"),
        "signal": signal_name,
        "partial_path": partial_path.map(|path| path.display().to_string()),
        "operator": repo_status_operator_json("terminated", partial_path, None),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render repo status JSON failed: {err}"))?;
    rendered.push('\n');
    Ok(rendered)
}

fn write_scan_start_stub(
    status_path: &Path,
    scan_scope: &RepoScanScopeMetadata,
) -> Result<(), String> {
    ensure_parent_dir(status_path)?;
    let value = serde_json::json!({
        "schema_version": "repo-scan-status/v1",
        "phase": "discovering",
        "scan_scope": repo_scan_scope_json(scan_scope),
        "elapsed_ms": 0u64,
        "files_discovered": 0u64,
        "files_scanned": 0u64,
        "files_remaining": 0u64,
        "cards_found": 0u64,
        "last_path": serde_json::Value::Null,
        "completed": false,
        "partial": false,
        "stop_reason": "none",
        "cap": serde_json::Value::Null,
        // Per-file timings are not available in the pre-discovery start stub.
        "file_timings": serde_json::Value::Null,
        // No output artifact has been produced yet at start-stub time.
        "output_bytes": serde_json::Value::Null,
        "error": serde_json::Value::Null,
        "signal": serde_json::Value::Null,
        "partial_path": serde_json::Value::Null,
        "operator": repo_status_operator_json("in_progress", None, None),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render repo status stub JSON failed: {err}"))?;
    rendered.push('\n');
    fs::write(status_path, rendered)
        .map_err(|err| format!("write {} failed: {err}", status_path.display()))?;
    Ok(())
}

fn repo_status_operator_json(
    state: &'static str,
    partial_path: Option<&Path>,
    cap: Option<usize>,
) -> serde_json::Value {
    let partial_report_available = partial_path.is_some();
    // Operational routing flag: true when a consumer (ub-review / agent / CI) can
    // safely ingest the scan output without further disambiguation.  A complete scan
    // and a max-cards capped scan both produce a usable report; in-progress, failed,
    // and terminated states do not.  This is routing metadata only — it is not a
    // memory-safety, UB-free, Miri-clean, site-execution, calibrated, or proof claim.
    let downstream_consumable = matches!(state, "complete" | "capped");
    // `partial_report_limitation` uses card-level wording for the capped arm
    // (all files were scanned; only the card list is truncated to `--max-cards`)
    // and file-level wording only for genuinely file-truncated paths.
    let partial_report_limitation: String = match (state, partial_report_available) {
        ("complete", _) => {
            "No partial report is retained after a successful scan; use the final report for the recorded scan scope.".to_string()
        }
        ("capped", _) => {
            // All files were scanned; the card list was truncated at the cap.
            // This is not file-level truncation — no files were skipped.
            match cap {
                Some(n) => format!(
                    "All files scanned; card list truncated to --max-cards (cap={n})."
                ),
                None => "All files scanned; card list truncated to --max-cards cap.".to_string(),
            }
        }
        ("in_progress", _) => {
            "No partial report is retained; the scan has not yet produced output.".to_string()
        }
        (_, true) => "Completed-file snapshot only; not complete repo posture.".to_string(),
        _ => {
            "No completed-file partial report was retained; the status sidecar is the durable incomplete-scan artifact.".to_string()
        }
    };
    let next_action = match (state, partial_report_available) {
        ("complete", _) => {
            "Use the promoted final report for the recorded scan_scope; rerun with adjusted include/exclude filters if the scope is not the intended review lane."
        }
        ("capped", _) => {
            "Inspect the capped report for completed-file findings, then narrow include/exclude filters or raise --max-cards to scan the remaining files; rerun with the same scan_scope to reproduce."
        }
        ("in_progress", _) => {
            "Scan has not yet produced output; if this sidecar persists the process was likely killed before the scan started. Rerun with the same scan_scope to reproduce."
        }
        ("failed", true) => {
            "Inspect partial_path for completed-file findings, then rerun repo with the recorded scan_scope after fixing the error, narrowing scope, or increasing timeout."
        }
        ("failed", false) => {
            "Inspect error and scan_scope, then rerun repo after fixing the error, narrowing scope, or increasing timeout."
        }
        ("terminated", true) => {
            "Inspect partial_path for completed-file findings, then rerun repo with the recorded scan_scope after restarting or narrowing the scan."
        }
        ("terminated", false) => {
            "Inspect signal and scan_scope, then rerun repo with --out after restarting or narrowing the scan."
        }
        _ => "Inspect scan_scope and status fields, then rerun repo with the intended scope.",
    };
    let mut obj = serde_json::json!({
        "state": state,
        "downstream_consumable": downstream_consumable,
        "partial_report_available": partial_report_available,
        "partial_report_limitation": partial_report_limitation,
        "next_action": next_action,
        "claim_boundary": "Operational scan status only; partial reports are completed-file snapshots and are not complete repo posture, witness execution, proof, UB-free status, Miri-clean status, site-execution proof, or policy gating.",
    });
    if let Some(cap_value) = cap {
        obj["cap"] = serde_json::json!(cap_value);
    }
    obj
}

fn repo_scan_scope_json(scan_scope: &RepoScanScopeMetadata) -> serde_json::Value {
    serde_json::json!({
        "root": scan_scope.root.display().to_string(),
        "include": &scan_scope.include,
        "exclude": &scan_scope.exclude,
        "respect_gitignore": scan_scope.respect_gitignore,
        "large_repo_ignores": scan_scope.large_repo_ignores,
        "max_files": scan_scope.max_files,
    })
}

fn files_remaining(status: &RepoScanStatus) -> usize {
    status.files_discovered.saturating_sub(status.files_scanned)
}

fn format_repo_progress(status: &RepoScanStatus) -> String {
    let last_path = status
        .last_path
        .as_ref()
        .map(|path| repo_path_display(path))
        .unwrap_or_else(|| "-".to_string());
    format!(
        "unsafe-review repo: phase={} elapsed_ms={} files_discovered={} files_scanned={} files_remaining={} cards_found={} last_path={} completed={}",
        status.phase.as_str(),
        status.elapsed_ms,
        status.files_discovered,
        status.files_scanned,
        files_remaining(status),
        status.cards_found,
        last_path,
        status.completed,
    )
}

fn repo_status_path(out: &Path) -> PathBuf {
    out_with_suffix(out, ".status.json")
}

fn repo_partial_path(out: &Path) -> PathBuf {
    out_with_suffix(out, ".partial")
}

/// Every filesystem output a `repo --out <report>` run owns, so argument
/// parsing can reject a `--latency-out` destination that would overwrite
/// one of them: the report itself, its status sidecar and partial file,
/// and the gate manifest written beside the report.
pub(crate) fn repo_protected_outputs(report: &Path) -> Vec<(&'static str, PathBuf)> {
    let gate_manifest = report
        .parent()
        .map(|dir| dir.join(GATE_MANIFEST_ARTIFACT))
        .unwrap_or_else(|| PathBuf::from(GATE_MANIFEST_ARTIFACT));
    vec![
        ("--out", report.to_path_buf()),
        ("status sidecar", repo_status_path(report)),
        ("partial report", repo_partial_path(report)),
        ("gate manifest", gate_manifest),
    ]
}

fn out_with_suffix(out: &Path, suffix: &str) -> PathBuf {
    if let Some(file_name) = out.file_name() {
        let mut suffixed_file_name = file_name.to_os_string();
        suffixed_file_name.push(suffix);
        out.with_file_name(suffixed_file_name)
    } else {
        PathBuf::from(format!("{}{}", out.display(), suffix))
    }
}

/// Write the final repo report via write-then-rename, returning the number of
/// bytes written.  The byte count is the disk footprint of this run's output
/// artifact — diagnostic only, not a coverage or safety claim.
fn write_repo_report(path: &Path, partial_path: &Path, rendered: String) -> Result<u64, String> {
    ensure_parent_dir(partial_path)?;
    let byte_count = rendered.len() as u64;
    fs::write(partial_path, rendered).map_err(|err| {
        format!(
            "write partial repo report {} failed: {err}",
            partial_path.display()
        )
    })?;
    fs::rename(partial_path, path).map_err(|err| {
        format!(
            "rename partial repo report {} to {} failed: {err}",
            partial_path.display(),
            path.display()
        )
    })?;
    Ok(byte_count)
}

fn repo_incomplete_error(
    reporter: &mut RepoStatusReporter,
    error: &str,
    partial_path: Option<&Path>,
) -> String {
    let mut message = error.to_string();
    let mut retained_partial = partial_path
        .filter(|path| path.exists())
        .map(Path::to_path_buf);
    if retained_partial.is_none() {
        match reporter.write_partial_report() {
            Ok(partial) => retained_partial = partial,
            Err(partial_err) => {
                message.push_str(&format!(
                    "; failed to write partial repo report: {partial_err}"
                ));
            }
        }
    }
    match reporter.record_incomplete(error, retained_partial.as_deref()) {
        Ok(Some(status_path)) => {
            message.push_str(&format!(
                "; incomplete repo status written to {}",
                status_path.display()
            ));
        }
        Ok(None) => {}
        Err(status_err) => {
            message.push_str(&format!(
                "; failed to update incomplete repo status: {status_err}"
            ));
        }
    }
    if let Some(partial_path) = retained_partial {
        message.push_str(&format!(
            "; partial repo report kept at {}",
            partial_path.display()
        ));
    }
    message
}

#[cfg(debug_assertions)]
fn touch_repo_interrupt_ready_file() {
    // Lets kill-based e2e tests wait for the pause instead of guessing with a
    // fixed sleep: the test polls for this file, then delivers the signal
    // while the child is deterministically parked.
    if let Ok(path) = std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_READY_FILE") {
        let _ = std::fs::write(path, "paused\n");
    }
}

#[cfg(debug_assertions)]
fn maybe_pause_for_repo_interrupt_test() {
    let Ok(raw) = std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_MS") else {
        return;
    };
    let Ok(ms) = raw.parse::<u64>() else {
        return;
    };
    touch_repo_interrupt_ready_file();
    std::thread::sleep(Duration::from_millis(ms));
}

#[cfg(not(debug_assertions))]
fn maybe_pause_for_repo_interrupt_test() {}

#[cfg(debug_assertions)]
fn maybe_pause_for_repo_interrupt_after_scan(status: &RepoScanStatus) {
    let Ok(raw_threshold) =
        std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCANNED")
    else {
        return;
    };
    let Ok(threshold) = raw_threshold.parse::<usize>() else {
        return;
    };
    if status.phase != RepoScanPhase::Scanning
        || status.completed
        || status.files_scanned < threshold
    {
        return;
    }
    let ms = std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCAN_MS")
        .or_else(|_| std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_MS"))
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(5_000);
    touch_repo_interrupt_ready_file();
    std::thread::sleep(Duration::from_millis(ms));
}

#[cfg(not(debug_assertions))]
fn maybe_pause_for_repo_interrupt_after_scan(_status: &RepoScanStatus) {}

#[cfg(debug_assertions)]
fn maybe_exit_for_repo_stub_test() {
    if std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_STUB_TEST_EXIT").is_ok() {
        std::process::exit(3);
    }
}

#[cfg(not(debug_assertions))]
fn maybe_exit_for_repo_stub_test() {}

/// Detect the git repository root that contains `start_dir`.
///
/// Runs `git rev-parse --show-toplevel` in `start_dir`.  Returns the
/// repository root as an absolute path, or an actionable error naming the
/// exact command to run instead.
fn detect_git_root(start_dir: &Path) -> Result<PathBuf, String> {
    let output = ProcessCommand::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(start_dir)
        .output()
        .map_err(|err| {
            format!(
                "failed to run git: {err}. \
                 Run `unsafe-review pr --root <repo> --base <ref>` to supply the paths explicitly."
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "could not detect a git repository in the current directory ({}).\n\
             Run `unsafe-review pr --root <repo> --base <ref>` to supply them explicitly.",
            stderr.trim()
        ));
    }
    let root = String::from_utf8_lossy(&output.stdout).trim().to_string();
    Ok(PathBuf::from(root))
}

/// Detect a sensible default base ref for `unsafe-review pr` in `repo_root`.
///
/// Resolution order:
/// 1. Try `origin/HEAD` — run `git symbolic-ref refs/remotes/origin/HEAD` and
///    strip the `refs/remotes/` prefix (e.g. `origin/main`).
/// 2. Try whether `origin/main` exists via `git rev-parse --verify origin/main`.
/// 3. Try whether `origin/master` exists via `git rev-parse --verify origin/master`.
///
/// If none resolve, return an actionable error naming `--base`.
fn detect_default_base(repo_root: &Path) -> Result<String, String> {
    // Step 1: try origin/HEAD symbolic ref.
    let sym_output = ProcessCommand::new("git")
        .args(["symbolic-ref", "refs/remotes/origin/HEAD"])
        .current_dir(repo_root)
        .output();
    if let Ok(out) = sym_output
        && out.status.success()
    {
        let target = String::from_utf8_lossy(&out.stdout).trim().to_string();
        // target looks like "refs/remotes/origin/main"; strip "refs/remotes/"
        let base = target
            .strip_prefix("refs/remotes/")
            .unwrap_or(&target)
            .to_string();
        if !base.is_empty() {
            return Ok(base);
        }
    }
    // Step 2: try origin/main, then origin/master.
    for candidate in ["origin/main", "origin/master"] {
        let verify_output = ProcessCommand::new("git")
            .args(["rev-parse", "--verify", candidate])
            .current_dir(repo_root)
            .output();
        if let Ok(out) = verify_output
            && out.status.success()
        {
            return Ok(candidate.to_string());
        }
    }
    Err(
        "could not detect a default base ref (tried origin/HEAD, origin/main, origin/master).\n\
         Run `unsafe-review pr --base <ref>` or `unsafe-review first-pr --base <ref>` \
         and pass a branch, tag, or commit SHA that exists in the repository \
         (e.g. --base origin/main)."
            .to_string(),
    )
}

fn first_pr(options: FirstPrOptions) -> Result<(), String> {
    let terminal_command = options.entrypoint.terminal_command();
    let expected_head_sha = options.expected_head_sha;
    let mut check = options.check;
    check.policy = PolicyMode::Advisory;
    // When the caller requested auto-detection (i.e. `unsafe-review pr` with no
    // explicit --root/--base/--diff), resolve the git root and default base ref
    // from the current working directory.  This happens in execute, not parse,
    // so parse only ever sees the user-supplied arguments.
    if options.auto_detect {
        let cwd = std::env::current_dir()
            .map_err(|err| format!("could not read current directory: {err}"))?;
        let detected_root = detect_git_root(&cwd)?;
        let detected_base = detect_default_base(&detected_root)?;
        check.root = detected_root;
        check.base = Some(detected_base);
    }
    if let Some(expected_head_sha) = &expected_head_sha {
        validate_expected_head_sha(
            &check.root,
            check.base.as_deref(),
            expected_head_sha,
            terminal_command,
        )?;
    }
    let mut clock = crate::latency::PhaseClock::start();
    let latency_out = check.latency_out.clone();
    let provenance = build_provenance(&check);
    let diff = diff_source(&check)?;
    let root = check.root.clone();
    clock.tick(crate::latency::PHASE_INPUT);
    // Start wall-clock timer before analysis — used to populate scan_cost in
    // usefulness-telemetry.json (SPEC-0038 §scan_cost).  Core must not measure
    // wall time for cost claims; wall clocks live in this emit layer only.
    let scan_started = Instant::now();
    let output = analyze(AnalyzeInput {
        root: root.clone(),
        scope: Scope::Diff,
        diff: diff.clone(),
        mode: AnalysisMode::Draft,
        policy: PolicyMode::Advisory,
        include_unchanged_tests: true,
        max_cards: check.max_cards,
    })?;
    clock.tick(crate::latency::PHASE_ANALYZE);
    if let Some(warning) = check_unresolved_diff_scope(&output)? {
        eprintln!("{warning}");
    }
    let receipt_audit = audit_witness_receipts(AnalyzeInput {
        root: root.clone(),
        scope: Scope::Diff,
        diff,
        mode: AnalysisMode::Draft,
        policy: PolicyMode::Advisory,
        include_unchanged_tests: true,
        max_cards: check.max_cards,
    })?;
    // The receipt_audit span covers the audit's own receipt-less
    // re-analysis plus receipt auditing: auditing witness receipts
    // requires analyzing the same input without them. Comparing this
    // span's cost with the analyze span is expected, not double counting.
    clock.tick(crate::latency::PHASE_RECEIPT_AUDIT);
    let policy_report = evaluate_policy_report_from_output(&output)?;
    // The policy_eval span covers policy report evaluation plus loading
    // the manual candidates, which are policy-domain bundle inputs read
    // from `.unsafe-review/candidates/`.
    let manual_candidates = load_manual_candidates(&root)?;
    clock.tick(crate::latency::PHASE_POLICY_EVAL);
    // Additive base/head movement section (#2271 PR2): materialize the base
    // commit, analyze it at repo scope with the head's analyzer settings, and
    // join with the already-computed head output. Fail-soft by construction:
    // materialization or base-analysis failure yields an unknown section while
    // the head output, exit path, and policy gate stay exactly as today.
    let movement_section = movement_section::compute_movement_section(
        &root,
        check.base.as_deref(),
        check.max_cards,
        &output,
    );
    let movement_line = movement_section::format_movement_overview_line(&movement_section);

    fs::create_dir_all(&options.out_dir)
        .map_err(|err| artifact_write_failure("create", &options.out_dir, err))?;
    // The phase vocabulary is a strict render/write partition shared by all
    // three review commands: `projections` renders every artifact in memory
    // and writes nothing; `artifact_writes` writes every rendered artifact
    // and renders nothing (except the cost-dependent telemetry file, whose
    // byte total is only known after the other writes).
    let mut rendered_artifacts: Vec<(&str, String)> = Vec::new();
    let mut comment_plan_artifact = None;
    for (name, renderer) in FIRST_PR_RENDERED_ARTIFACTS {
        // cards.json uses the provenance-aware renderer to emit schema 0.2.
        let raw_rendered = if name == "cards.json" {
            render_json_with_provenance(&output, &provenance)
        } else {
            renderer(&output)
        };
        let rendered = first_pr::render_first_pr_front_door_artifact(
            name,
            raw_rendered,
            &root,
            &manual_candidates,
        );
        if name == "comment-plan.json" {
            comment_plan_artifact = Some(rendered.clone());
        }
        rendered_artifacts.push((name, rendered));
    }
    rendered_artifacts.push((
        RECEIPT_AUDIT_ARTIFACT,
        render_receipt_audit_markdown(&receipt_audit),
    ));
    rendered_artifacts.push((
        RECEIPT_AUDIT_JSON_ARTIFACT,
        render_receipt_audit_json(&receipt_audit),
    ));
    rendered_artifacts.push((
        POLICY_REPORT_JSON_ARTIFACT,
        render_policy_report_json(&policy_report),
    ));
    rendered_artifacts.push((
        POLICY_REPORT_MARKDOWN_ARTIFACT,
        render_policy_report_markdown(&policy_report),
    ));
    rendered_artifacts.push((
        MANUAL_CANDIDATES_ARTIFACT,
        first_pr::render_manual_candidates_artifact(&root, &manual_candidates),
    ));
    rendered_artifacts.push((
        MANUAL_REPAIR_QUEUE_ARTIFACT,
        first_pr::render_manual_repair_queue_artifact(&root, &manual_candidates),
    ));
    rendered_artifacts.push((
        TOKMD_PACKETS_ARTIFACT,
        first_pr::render_tokmd_packets_artifact(
            &root,
            &manual_candidates,
            comment_plan_artifact.as_deref(),
        ),
    ));
    rendered_artifacts.push((
        REVIEW_KIT_ARTIFACT,
        first_pr::render_review_kit_manifest(
            &output,
            &root,
            &check,
            &manual_candidates,
            &FIRST_PR_ARTIFACTS,
        ),
    ));
    rendered_artifacts.push((GATE_MANIFEST_ARTIFACT, render_gate_manifest(&output)));
    // The movement bundle file rides the same artifact write path (so the
    // reported output-byte total stays exact) but is deliberately NOT part of
    // FIRST_PR_ARTIFACTS: the review-kit manifest, the "Artifacts: N files"
    // line, and every existing projection stay byte-identical.
    rendered_artifacts.push((
        MOVEMENT_JSON_ARTIFACT,
        movement_section::render_movement_json(&movement_section),
    ));
    clock.tick(crate::latency::PHASE_PROJECTIONS);
    // Accumulate bytes written across all artifact writes.  The total is
    // the disk footprint of this run's output bundle — diagnostic only,
    // not a coverage claim, proof, UB-free, Miri-clean, site-execution, or
    // performance guarantee.
    let mut output_bytes: u64 = 0;
    for (name, rendered) in &rendered_artifacts {
        output_bytes += write_artifact(&options.out_dir.join(name), rendered.clone())?;
    }
    // Build scan_cost for the telemetry injection.  elapsed_ms is measured here
    // (after all other artifacts are written); output_bytes at this point is the
    // subtotal excluding the telemetry file itself (it cannot include its own
    // size because it is rendered before being written).
    // Diagnostic only — not a coverage claim, proof, UB-free, Miri-clean,
    // site-execution, or performance guarantee.
    let scan_cost = ScanCost {
        elapsed_ms: scan_started.elapsed().as_millis() as u64,
        output_bytes_total: output_bytes,
    };
    output_bytes += write_artifact(
        &options.out_dir.join(USEFULNESS_TELEMETRY_ARTIFACT),
        render_usefulness_telemetry_with_cost(&output, Some(&scan_cost)),
    )?;
    clock.tick(crate::latency::PHASE_ARTIFACT_WRITES);
    let options_digest =
        crate::latency::digest_check_options("advisory", check.max_cards, "bundle", false);
    let outcome = crate::latency::LatencyOutcome {
        policy: crate::latency::PolicyOutcome::NotEvaluated,
        scan_capped: output.summary.scan_capped,
        card_cap: output.summary.card_cap,
        unresolved_diff_files: output.unresolved_diff_files.len(),
        rejected_diff_files: output.rejected_diff_files.len(),
    };
    crate::latency::write_receipt_if_requested(crate::latency::ReceiptParams {
        path: latency_out.as_deref(),
        command: "first-pr",
        scope: "diff",
        provenance: &provenance,
        options_digest: &options_digest,
        outcome: &outcome,
        clock: &clock,
        cards: output.cards.len(),
        output_bytes_total: output_bytes,
    })?;

    first_pr::print_first_pr_report(first_pr::FirstPrReport {
        terminal_command,
        output: &output,
        out_dir: &options.out_dir,
        root: &root,
        check: &check,
        manual_candidates: &manual_candidates,
        comment_plan: comment_plan_artifact.as_deref(),
        no_changed_gaps_message: NO_CHANGED_GAPS_MESSAGE,
        no_changed_gaps_limitation: NO_CHANGED_GAPS_LIMITATION,
        artifacts: &FIRST_PR_ARTIFACTS,
        output_bytes,
        movement_line: movement_line.as_str(),
    });

    Ok(())
}

/// Explain a `no-new-debt` failure that has no baseline ledger to compare against,
/// or return an empty string when a ledger exists.
///
/// An absent ledger is not an error — brownfield adoption starts there, and the
/// loader correctly treats "no ledger" as "no recorded floor". But the resulting
/// count then means something different from what the flag's name implies: with
/// no floor, *every* open actionable gap is "new", including debt that predates
/// the change under review. The bare count cannot be told apart from a genuine
/// regression against a recorded baseline, so say which one this is.
///
/// Diagnosis only. The exit code, the counts, and what counts as new debt are all
/// unchanged, and this is not a memory-safety, UB-free, Miri-clean, or
/// site-execution claim.
fn absent_baseline_note(root: &Path) -> String {
    let ledger = unsafe_review_core::baseline_ledger_path(root);
    // `is_file` (not `try_exists`): an unreadable ledger is a load failure that
    // surfaces its own error before policy is evaluated, so reaching here with an
    // unreadable path is not a case this note should try to describe.
    if ledger.is_file() {
        return String::new();
    }
    format!(
        ". No baseline ledger at {}, so every open actionable gap counts as new — \
         this is not necessarily debt your change introduced. Record the current \
         state as the floor with `{}` from a clean base branch, then re-run.",
        ledger.display(),
        first_pr::baseline_init_command(root)
    )
}

fn enforce_policy(output: &unsafe_review_core::AnalyzeOutput) -> Result<(), crate::RunFailure> {
    match output.policy {
        PolicyMode::Advisory => Ok(()),
        PolicyMode::NoNewDebt => {
            // SPEC-0030: fail iff `new` OR `worsened` movement is non-empty.
            // Inherited debt (baseline-known cards) must NOT fail the gate.
            // This replaces the previous zero-debt check that blocked brownfield adoption.
            let new = output.summary.new_gaps;
            let worsened = output.summary.worsened_gaps;
            if new == 0 && worsened == 0 {
                Ok(())
            } else {
                Err(crate::RunFailure::PolicyViolation(format!(
                    "no-new-debt policy: {} new gap(s), {} worsened gap(s){}",
                    new,
                    worsened,
                    absent_baseline_note(&output.root)
                )))
            }
        }
        // PolicyMode::Blocking is not a policy violation — the tool did not
        // complete a review because the mode is unimplemented.
        PolicyMode::Blocking => Err(crate::RunFailure::Tool(
            "blocking policy is not implemented".to_string(),
        )),
    }
}

/// Write a single artifact file, returning the number of bytes written.
/// The byte count contributes to the run's total output footprint telemetry —
/// diagnostic only, not a coverage claim, proof, UB-free, Miri-clean,
/// site-execution, or performance guarantee.
fn write_artifact(path: &Path, rendered: String) -> Result<u64, String> {
    ensure_parent_dir(path)
        .map_err(|err| artifact_write_failure("prepare", path, std::io::Error::other(err)))?;
    let byte_count = rendered.len() as u64;
    fs::write(path, rendered).map_err(|err| artifact_write_failure("write", path, err))?;
    Ok(byte_count)
}

fn artifact_write_failure(action: &str, path: &Path, err: impl std::fmt::Display) -> String {
    format!(
        "{action} {} failed: {err}\nRecovery:\n  unsafe-review doctor --root .\n  choose a writable output directory or parent for {}",
        path.display(),
        path.display()
    )
}

fn diff_source(options: &CheckOptions) -> Result<DiffSource, String> {
    if let Some(diff) = &options.diff {
        return match diff {
            DiffInput::File(path) => {
                let resolved = resolve_diff_path(&options.root, path);
                ensure_readable_diff(path, &resolved, &options.root)?;
                Ok(DiffSource::File(resolved))
            }
            DiffInput::Stdin => read_stdin_diff(),
        };
    }
    if let Some(base) = &options.base {
        let output = ProcessCommand::new("git")
            .arg("diff")
            .arg(format!("{base}...HEAD"))
            .current_dir(&options.root)
            .output()
            .map_err(|err| format!("failed to run git diff: {err}"))?;
        if !output.status.success() {
            let git_stderr = String::from_utf8_lossy(&output.stderr);
            let git_stderr = git_stderr.trim();
            return Err(git_ref_error(&options.root, base, git_stderr));
        }
        return Ok(DiffSource::Text(
            String::from_utf8_lossy(&output.stdout).into_owned(),
        ));
    }
    Ok(DiffSource::NoneRepoScan)
}

/// Format a `git diff` failure into an actionable error message.
///
/// When git stderr contains well-known "unknown revision" phrases we add a hint
/// that names the bad ref and suggests valid alternatives.  The original git
/// message is always preserved so power users retain the full detail.
fn git_ref_error(root: &Path, base: &str, git_stderr: &str) -> String {
    let is_ref_error = git_stderr.contains("unknown revision")
        || git_stderr.contains("ambiguous argument")
        || git_stderr.contains("bad revision")
        || git_stderr.contains("not a tree object")
        || git_stderr.contains("does not exist")
        || git_stderr.contains("no merge base")
        || git_stderr.contains("shallow");
    if is_ref_error {
        return format!(
            "base ref '{base}' could not be resolved by git ({git_stderr}). \
             Pass a branch, tag, or commit SHA that exists in the repository \
             (e.g. --base origin/main), or supply --diff <file> instead.\n\
             Recovery:\n  \
             git fetch --no-tags origin\n  \
             # For a shallow checkout, use this instead:\n  \
             git fetch --unshallow origin\n  \
             unsafe-review pr --root \"{}\" --base {base}",
            root.display()
        );
    }
    // Outside a work tree git answers with its full `diff --no-index` usage
    // text, which buries the actual problem. Name the condition instead.
    if git_stderr.contains("Not a git repository") || git_stderr.contains("not a git repository") {
        return format!(
            "--root is not inside a git repository, so --base '{base}' cannot be \
             resolved. Run unsafe-review from a git checkout, pass --root <repo>, \
             or supply --diff <file> instead."
        );
    }
    // Every other git failure — dubious repository ownership, a shallow clone with no
    // merge base, a corrupt object — still shows git's own text, because that text is
    // the only description of the problem we have. Keep it, but stop ending there: the
    // two escape hatches are the same regardless of which git error it was, and a user
    // reading raw git output has no reason to know either exists.
    format!(
        "git diff failed while resolving --base '{base}': {git_stderr}. \
         Fix the repository state git is reporting, or supply --diff <file> to review a \
         saved patch instead."
    )
}

fn validate_expected_head_sha(
    root: &Path,
    base_ref: Option<&str>,
    expected_head_sha: &str,
    terminal_command: &str,
) -> Result<(), String> {
    let actual = git_rev_parse(root, "HEAD").ok_or_else(|| {
        format!(
            "could not resolve HEAD in `{}` for --head-sha validation. \
             Fetch and check out the external PR head SHA, or use --diff <file>.",
            root.display()
        )
    })?;
    if !actual.eq_ignore_ascii_case(expected_head_sha) {
        let base_ref = base_ref.unwrap_or("<base-sha>");
        let root_display = root.display();
        Err(format!(
            "current HEAD in `{root_display}` is {actual}, but --head-sha expected {expected_head_sha}. \
             Prepare the exact external PR checkout before running {terminal_command}:\n\
             \n  gh pr view <number> --repo <owner>/<repo> --json baseRefName,baseRefOid,headRefOid\n  \
             git -C \"{root_display}\" fetch origin <base-ref-name> pull/<number>/head\n  \
             git -C \"{root_display}\" checkout --detach {expected_head_sha}\n  \
             unsafe-review {terminal_command} --root \"{root_display}\" --base-sha {base_ref} --head-sha {expected_head_sha}"
        ))
    } else if git_dirty_worktree(root).unwrap_or(true) {
        Err(format!(
            "dirty worktree in `{}` is not allowed with --head-sha. \
             Commit, stash, or discard local changes before running {terminal_command}, \
             or use --diff <file> for a saved patch input.",
            root.display()
        ))
    } else {
        Ok(())
    }
}

fn read_stdin_diff() -> Result<DiffSource, String> {
    let mut text = String::new();
    io::stdin()
        .read_to_string(&mut text)
        .map_err(|err| format!("read diff from stdin failed: {err}"))?;
    Ok(DiffSource::Text(text))
}

/// Build a [`Provenance`] block from CLI `CheckOptions`.
///
/// This is the seam between the CLI layer (where argv, base ref, and diff path are
/// known) and the core JSON renderer.  Git queries use the same `ProcessCommand`
/// pattern as the existing base-diff computation in `diff_source`.  Resolution
/// failures are silent — "when available" semantics per the brief.
fn build_provenance(options: &CheckOptions) -> Provenance {
    let mut prov = Provenance::new_now();

    // Resolved absolute root.
    prov.root_abs = options
        .root
        .canonicalize()
        .ok()
        .map(|p| p.to_string_lossy().replace('\\', "/"));

    // --base mode: resolve base and head SHAs via `git rev-parse`.
    if let Some(base) = &options.base {
        prov.base_sha = git_rev_parse(&options.root, base);
        prov.head_sha = git_rev_parse(&options.root, "HEAD");
    }

    // --diff <file> mode: record path + SHA-256 of content.
    if let Some(DiffInput::File(diff_path)) = &options.diff {
        let resolved = resolve_diff_path(&options.root, diff_path);
        prov.diff_path = Some(resolved.to_string_lossy().replace('\\', "/"));
        if let Ok(bytes) = fs::read(&resolved) {
            prov.diff_sha256 = Some(unsafe_review_core::sha256_hex_of(&bytes));
        }
    }

    // Dirty-worktree marker when git is available.
    prov.dirty_worktree = git_dirty_worktree(&options.root);

    prov
}

/// Run `git rev-parse <ref>` in `root` and return the trimmed stdout on success.
fn git_rev_parse(root: &Path, reference: &str) -> Option<String> {
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(root)
        .arg("rev-parse")
        .arg("--verify")
        .arg(reference)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if sha.is_empty() { None } else { Some(sha) }
}

/// Return `Some(true)` when `git status --porcelain` is non-empty (dirty),
/// `Some(false)` when clean, or `None` when git is unavailable / not a repo.
fn git_dirty_worktree(root: &Path) -> Option<bool> {
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(root)
        .arg("status")
        .arg("--porcelain")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(!output.stdout.is_empty())
}

/// Reject an unusable `--diff` argument before any scan runs, naming the flag and
/// the fix rather than surfacing a bare `io::Error` from deep in the pipeline
/// (SPEC-0023 §9.2: an input failure prints an actionable message naming the exact
/// flag to use).
///
/// The relative-path case gets its own sentence because `resolve_diff_path` joins a
/// relative `--diff` onto `--root`: a user who ran from a different directory would
/// otherwise see a path they never typed, with nothing explaining where it came
/// from. `requested` is what they wrote; `resolved` is what was opened.
///
/// This reports on reading the file only. It is not a claim that the diff is
/// well-formed — parse rejection stays where it is, in the pipeline — and says
/// nothing about memory safety, UB-free status, or Miri-clean status.
fn ensure_readable_diff(requested: &Path, resolved: &Path, root: &Path) -> Result<(), String> {
    // `try_exists` distinguishes "absent" from "cannot be determined": an unreadable
    // parent directory is a permission problem, not a typo, and must not be reported
    // as a missing file (matching `ensure_review_root`).
    let relative_note = if requested == resolved {
        String::new()
    } else {
        format!(
            " The relative path `{}` was resolved against --root, giving `{}`; \
             pass an absolute path to --diff if that is not what you meant.",
            requested.display(),
            root.join(requested).display()
        )
    };
    let unreadable = |err: &dyn std::fmt::Display| {
        format!(
            "diff file {} could not be read: {err}.{relative_note} Check the path and its \
             directory permissions, then pass a readable file to --diff.",
            resolved.display()
        )
    };
    let existence = resolved.try_exists().map_err(|err| unreadable(&err))?;
    if !existence {
        return Err(format!(
            "diff file {} does not exist.{relative_note} Capture one with \
             `git diff --binary --full-index --output=<file> <base-sha>...<head-sha>`, \
             pass `--diff -` to read a diff from stdin, or use `--base <ref>` to let \
             unsafe-review run the diff itself.",
            resolved.display()
        ));
    }
    if resolved.is_dir() {
        return Err(format!(
            "diff file {} is a directory, not a file.{relative_note} Pass the unified-diff \
             file itself to --diff.",
            resolved.display()
        ));
    }
    // Existence is not readability: a file the process cannot open passes `try_exists`
    // and would then fail inside the pipeline with the bare `read diff … failed` error
    // this preflight exists to replace. Open it here so the permission case is reported
    // at the boundary like every other unusable-input case.
    std::fs::File::open(resolved).map_err(|err| unreadable(&err))?;
    Ok(())
}

fn resolve_diff_path(root: &Path, path: &Path) -> PathBuf {
    if path.exists() || path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create {} failed: {err}", parent.display()))?;
    }
    Ok(())
}

fn render_with_format(
    output: &unsafe_review_core::AnalyzeOutput,
    format: &Format,
    short: bool,
) -> String {
    render_with_format_and_provenance(output, format, short, None)
}

fn render_with_format_and_provenance(
    output: &unsafe_review_core::AnalyzeOutput,
    format: &Format,
    short: bool,
    provenance: Option<&Provenance>,
) -> String {
    match format {
        Format::Human if short => render_human_short(output),
        Format::Human => render_human(output),
        Format::Json => {
            if let Some(prov) = provenance {
                render_json_with_provenance(output, prov)
            } else {
                render_json(output)
            }
        }
        Format::Markdown => render_markdown(output),
        Format::PrSummary => render_pr_summary(output),
        Format::GithubSummary => render_github_summary(output),
        Format::Sarif => render_sarif(output),
        Format::CommentPlan => render_comment_plan(output),
        Format::Lsp => render_lsp(output),
        Format::WitnessPlan => render_witness_plan(output),
    }
}

fn doctor(root: &Path) -> Result<(), String> {
    if !root.is_dir() {
        return Err(format!("root {} is not a directory", root.display()));
    }
    let git_available = tool_available("git");
    let git_repo = git_available && git_root_status(root).is_some();
    let base_ref_available = git_repo && git_ref_available(root, "origin/main");
    let cargo_metadata_available = cargo_metadata_available(root);
    let artifact_dir = root.join("target").join("unsafe-review");
    let artifact_dir_writable = artifact_dir_writable(root);

    println!("unsafe-review doctor");
    println!("workspace root: {}", root.display());
    println!("git command: {}", yes_no(git_available));
    println!("git repository: {}", yes_no(git_repo));
    println!("base ref origin/main: {}", yes_no(base_ref_available));
    println!("cargo metadata: {}", yes_no(cargo_metadata_available));
    println!(
        "artifact dir {}: {}",
        artifact_dir.display(),
        writable_status(artifact_dir_writable)
    );
    println!();
    println!("Witness tool signals");
    println!("miri: {}", yes_no(cargo_subcommand_available("miri")));
    println!(
        "cargo-careful: {}",
        yes_no(cargo_subcommand_available("careful") || tool_available("cargo-careful"))
    );
    println!("sanitizers: configure externally with the appropriate Rust toolchain and RUSTFLAGS");
    println!(
        "loom: {}",
        cargo_manifest_hint(root, "loom")
            .unwrap_or("no Cargo.toml dependency hint detected".to_string())
    );
    println!(
        "shuttle: {}",
        cargo_manifest_hint(root, "shuttle")
            .unwrap_or("no Cargo.toml dependency hint detected".to_string())
    );
    println!("kani: {}", yes_no(tool_available("kani")));
    println!("crux: {}", yes_no(tool_available("crux")));
    println!(
        "missing witness tools are informational only: review and witness routing still work without them; install a tool only to run its opt-in witness"
    );
    println!();
    println!("policy: advisory by default");
    println!("witness execution: not run by doctor or by default");
    println!("trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
    Ok(())
}

fn tool_available(name: &str) -> bool {
    ProcessCommand::new(name).arg("--version").output().is_ok()
}

fn cargo_subcommand_available(subcommand: &str) -> bool {
    ProcessCommand::new("cargo")
        .arg(subcommand)
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn cargo_metadata_available(root: &Path) -> bool {
    ProcessCommand::new("cargo")
        .arg("metadata")
        .arg("--no-deps")
        .arg("--format-version")
        .arg("1")
        .current_dir(root)
        .output()
        .is_ok_and(|output| output.status.success())
}

fn artifact_dir_writable(root: &Path) -> bool {
    let target_dir = root.join("target");
    let artifact_dir = target_dir.join("unsafe-review");
    let target_existed = target_dir.exists();
    let artifact_existed = artifact_dir.exists();
    if fs::create_dir_all(&artifact_dir).is_err() {
        return false;
    }
    let probe = artifact_dir.join(format!(".doctor-write-check-{}", std::process::id()));
    let wrote = fs::write(&probe, b"ok")
        .and_then(|_| fs::remove_file(&probe))
        .is_ok();
    if !artifact_existed {
        let _ = fs::remove_dir(&artifact_dir);
    }
    if !target_existed {
        let _ = fs::remove_dir(&target_dir);
    }
    wrote
}

fn writable_status(writable: bool) -> &'static str {
    if writable { "writable" } else { "not writable" }
}

fn git_root_status(root: &Path) -> Option<String> {
    let output = ProcessCommand::new("git")
        .arg("-C")
        .arg(root)
        .arg("rev-parse")
        .arg("--show-toplevel")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn git_ref_available(root: &Path, reference: &str) -> bool {
    ProcessCommand::new("git")
        .arg("-C")
        .arg(root)
        .arg("rev-parse")
        .arg("--verify")
        .arg(reference)
        .output()
        .is_ok_and(|output| output.status.success())
}

fn cargo_manifest_hint(root: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(root.join("Cargo.toml")).ok()?;
    if text.contains(name) {
        Some("Cargo.toml dependency hint detected".to_string())
    } else {
        None
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn badges(root: &Path, out: &Path) -> Result<(), String> {
    fs::create_dir_all(out).map_err(|err| format!("create {} failed: {err}", out.display()))?;
    let output = analyze(AnalyzeInput {
        root: root.to_path_buf(),
        scope: Scope::Repo,
        diff: DiffSource::NoneRepoScan,
        mode: AnalysisMode::Repo,
        policy: PolicyMode::Advisory,
        include_unchanged_tests: true,
        max_cards: None,
    })?;
    let (main, plus) = render_badge_jsons(&output);
    fs::write(out.join("unsafe-review.json"), main)
        .map_err(|err| format!("write badge failed: {err}"))?;
    fs::write(out.join("unsafe-review-plus.json"), plus)
        .map_err(|err| format!("write badge failed: {err}"))?;
    println!("wrote:");
    println!("  {}", out.join("unsafe-review.json").display());
    println!("  {}", out.join("unsafe-review-plus.json").display());
    println!();
    println!("next:");
    println!("  git add {}", out.display());
    println!("  add Shields endpoint badges for your own OWNER/REPO/BRANCH");
    println!();
    println!("trust boundary:");
    println!(
        "  badge JSON counts unsafe-review gaps; it is not safety, UB-free, or Miri-clean status."
    );
    Ok(())
}

fn explain(root: &Path, id: &str, format: Format) -> Result<(), String> {
    let output = card_lookup::analyze_repo_cards(root)?;
    let id = CardId(id.to_string());
    let detail = match card_lookup::explain_text(&output, &id) {
        Ok(detail) => detail,
        Err(_) => card_lookup::manual_candidate_explain(root, &id.0)?
            .ok_or_else(|| card_lookup::card_not_found(root, &id.0))?,
    };
    match format {
        Format::Json => {
            let packet = match card_lookup::context_packet(&output, &id) {
                Ok(packet) => packet,
                Err(_) => card_lookup::manual_candidate_context(root, &id.0)?
                    .ok_or_else(|| card_lookup::card_not_found(root, &id.0))?,
            };
            println!("{packet}");
        }
        _ => println!("{detail}"),
    }
    Ok(())
}

fn context(root: &Path, query: ContextQuery) -> Result<(), String> {
    match query {
        ContextQuery::CardId(id) => {
            let output = card_lookup::analyze_repo_cards(root)?;
            let card_id = CardId(id.clone());
            let packet = match card_lookup::context_packet(&output, &card_id) {
                Ok(packet) => packet,
                Err(_) => card_lookup::manual_candidate_context(root, &id)?
                    .ok_or_else(|| card_lookup::card_not_found(root, &id))?,
            };
            println!("{packet}");
            Ok(())
        }
        ContextQuery::FileRange {
            file,
            line_start,
            line_end,
            changed_only,
        } => {
            let output = card_lookup::analyze_repo_cards(root)?;
            let envelope =
                collect_context_range(&output, root, &file, line_start, line_end, changed_only);
            println!("{envelope}");
            Ok(())
        }
    }
}

fn candidate(command: CandidateCommand) -> Result<(), String> {
    match command {
        CandidateCommand::New(options) => candidate_new(options),
        CandidateCommand::Import(options) => candidate_import(options),
        CandidateCommand::Lint(options) => candidate_lint(options),
        CandidateCommand::List(options) => candidate_list(options),
        CandidateCommand::WitnessPlan(options) => candidate_witness_plan(options),
    }
}

fn candidate_new(options: CandidateNewOptions) -> Result<(), String> {
    let candidate = new_manual_candidate_skeleton(&options.class, &options.id)?;
    let rendered = candidate.to_pretty_json()?;
    if let Some(out) = options.out {
        ensure_parent_dir(&out)?;
        fs::write(&out, rendered).map_err(|err| {
            format!(
                "write manual candidate skeleton {} failed: {err}",
                out.display()
            )
        })?;
        println!("wrote manual candidate skeleton: {}", out.display());
        println!("id: {}", candidate.id);
        println!("stable-byte class: {}", options.class);
        println!("source: manual");
        println!("manual_candidate: true");
        println!(
            "next: replace the TODO placeholders, then run `unsafe-review candidate lint {}` before `candidate import`.",
            out.display()
        );
        println!(
            "boundary: this skeleton is an authoring aid only; it is not analyzer discovery, not witness execution, not proof, and not policy gating."
        );
        println!("trust boundary: {}", candidate.trust_boundary);
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn candidate_lint(options: CandidateLintOptions) -> Result<(), String> {
    let text = fs::read_to_string(&options.input).map_err(|err| {
        format!(
            "read manual candidate {} failed: {err}",
            options.input.display()
        )
    })?;
    let problems = lint_manual_candidate_text(&text);
    if problems.is_empty() {
        println!("candidate lint: ok");
        println!(
            "checked: manual-candidate/v1 schema, cross-field consistency, and TODO markers; nothing was imported or written."
        );
        println!(
            "boundary: lint is advisory authoring validation only; it is not analyzer discovery, not witness execution, not proof of memory safety, not UB-free status, not Miri-clean status, not a site-execution claim, and not policy gating."
        );
        return Ok(());
    }
    let mut message = format!(
        "candidate lint: {} problem(s) in {}",
        problems.len(),
        options.input.display()
    );
    for problem in &problems {
        message.push_str(&format!("\n- {problem}"));
    }
    message.push_str(
        "\nlint reports the first schema or cross-field error plus all TODO markers; nothing was imported or written.",
    );
    Err(message)
}

fn candidate_import(options: CandidateImportOptions) -> Result<(), String> {
    let candidate = read_manual_candidate(&options.input)?;
    let rendered = candidate.to_pretty_json()?;
    if let Some(out) = options.out {
        ensure_parent_dir(&out)?;
        fs::write(&out, rendered)
            .map_err(|err| format!("write manual candidate {} failed: {err}", out.display()))?;
        println!("wrote manual candidate: {}", out.display());
        println!("id: {}", candidate.id);
        println!("source: manual");
        println!("manual_candidate: true");
        println!("trust boundary: {}", candidate.trust_boundary);
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn candidate_list(options: CandidateListOptions) -> Result<(), String> {
    if !options.root.is_dir() {
        return Err(format!(
            "root {} is not a directory",
            options.root.display()
        ));
    }
    let candidates = load_manual_candidates(&options.root)?;
    let rendered = match options.format {
        Format::Json => render_candidate_list_json(&options.root, &candidates)?,
        Format::Markdown => render_candidate_list_markdown(&options.root, &candidates),
        _ => return Err("candidate list only supports json or markdown output".to_string()),
    };
    if let Some(out) = options.out {
        write_artifact(&out, rendered)?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn render_candidate_list_json(
    root: &Path,
    candidates: &[unsafe_review_core::ManualCandidate],
) -> Result<String, String> {
    let evidence_refs = candidates
        .iter()
        .map(|candidate| candidate.evidence.len())
        .sum::<usize>();
    let operation_families = first_pr::manual_candidate_operation_family_counts(candidates);
    let evidence_kinds = first_pr::manual_candidate_evidence_kind_counts(candidates);
    let value = serde_json::json!({
        "schema_version": "manual-candidates/v1",
        "tool": "unsafe-review",
        "tool_version": env!("CARGO_PKG_VERSION"),
        "mode": "manual_candidate_index",
        "source": "candidate_list",
        "root": root.display().to_string(),
        "summary": {
            "manual_candidates": candidates.len(),
            "external_evidence_refs": evidence_refs,
            "operation_families": operation_families,
            "evidence_kinds": evidence_kinds,
            "analyzer_discovered": 0,
        },
        "candidates": candidates
            .iter()
            .map(|candidate| manual_candidate_list_entry(root, candidate))
            .collect::<Vec<_>>(),
        "reviewcard_artifact_relationship": manual_candidate_reviewcard_relationship(),
        "reviewcard_artifact_applicability": manual_candidate_reviewcard_applicability(),
        "trust_boundary": manual_candidate_list_trust_boundary(),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render manual candidate list JSON failed: {err}"))?;
    rendered.push('\n');
    Ok(rendered)
}

fn manual_candidate_list_entry(
    root: &Path,
    candidate: &unsafe_review_core::ManualCandidate,
) -> serde_json::Value {
    let mut value = serde_json::to_value(candidate).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(object) = value.as_object_mut() {
        object.insert("source".to_string(), serde_json::json!("manual"));
        object.insert("manual_candidate".to_string(), serde_json::json!(true));
        object.insert("analyzer_discovered".to_string(), serde_json::json!(false));
        object.insert(
            "location_text".to_string(),
            serde_json::json!(manual_candidate_location_text(candidate)),
        );
        object.insert(
            "explain_command".to_string(),
            serde_json::json!(candidate_explain_command(root, &candidate.id)),
        );
        object.insert(
            "context_json_command".to_string(),
            serde_json::json!(candidate_context_command(root, &candidate.id)),
        );
        object.insert(
            "witness_plan_command".to_string(),
            serde_json::json!(candidate_witness_plan_command(root, &candidate.id)),
        );
        object.insert(
            "implementer_handoff".to_string(),
            manual_candidate_implementer_handoff(candidate),
        );
    }
    value
}

fn render_candidate_list_markdown(
    root: &Path,
    candidates: &[unsafe_review_core::ManualCandidate],
) -> String {
    let evidence_refs = candidates
        .iter()
        .map(|candidate| candidate.evidence.len())
        .sum::<usize>();
    let operation_families = first_pr::manual_candidate_operation_family_counts(candidates);
    let evidence_kinds = first_pr::manual_candidate_evidence_kind_counts(candidates);
    let mut out = String::new();
    out.push_str("# unsafe-review manual candidate list\n\n");
    out.push_str("This is a manual/advisory candidate ledger. It lists imported `.unsafe-review/candidates/*.json` artifacts and does not make them analyzer-discovered ReviewCards.\n\n");
    out.push_str("## Summary\n\n");
    out.push_str(&format!("- Root: `{}`\n", root.display()));
    out.push_str(&format!("- Manual candidates: `{}`\n", candidates.len()));
    out.push_str(&format!("- External evidence refs: `{evidence_refs}`\n"));
    out.push_str(&format!(
        "- Operation families: `{}`\n",
        first_pr::render_count_map(&operation_families)
    ));
    out.push_str(&format!(
        "- Evidence kinds: `{}`\n",
        first_pr::render_count_map(&evidence_kinds)
    ));
    out.push_str("- Analyzer-discovered: `0`\n\n");
    if candidates.is_empty() {
        out.push_str("No imported manual candidates found.\n\n");
    } else {
        out.push_str("## Candidates\n\n");
        for candidate in candidates {
            out.push_str(&format!("### `{}`\n\n", candidate.id));
            out.push_str(&format!("- Title: {}\n", candidate.title));
            out.push_str(&format!(
                "- Location: `{}`\n",
                manual_candidate_location_text(candidate)
            ));
            out.push_str(&format!(
                "- Operation family: `{}`\n",
                candidate.operation_family
            ));
            out.push_str("- Source: `manual`\n");
            out.push_str("- Manual candidate: `true`\n");
            out.push_str("- Analyzer-discovered: `false`\n");
            out.push_str(&format!(
                "- Evidence refs: `{}`\n",
                candidate.evidence.len()
            ));
            out.push_str("#### Implementer Handoff\n\n");
            append_manual_candidate_list_handoff_markdown(&mut out, root, candidate);
        }
    }
    out.push_str("## ReviewCard Artifact Relationship\n\n");
    out.push_str("- `cards.json`: ReviewCard-only analyzer output; manual candidates are listed only by manual-candidate ledger surfaces.\n");
    out.push_str("- `comment-plan.json`: ReviewCard-only comment planning; manual candidates are not selected for automatic comment plans.\n");
    out.push_str("- `repair-queue.json`: ReviewCard-only repair queue; manual candidates are not automatic repair tasks.\n");
    out.push_str("- `policy-report`: ReviewCard-only policy simulation; manual candidates are not policy gating inputs.\n\n");
    out.push_str("## Trust Boundary\n\n");
    out.push_str(manual_candidate_list_trust_boundary());
    out.push('\n');
    out
}

fn append_manual_candidate_list_handoff_markdown(
    out: &mut String,
    root: &Path,
    candidate: &unsafe_review_core::ManualCandidate,
) {
    let handoff = manual_candidate_implementer_handoff(candidate);
    out.push_str(&format!(
        "- Inspect: `{}`\n",
        manual_candidate_location_text(candidate)
    ));
    out.push_str(&format!(
        "- Route: `{}` -> `{}`\n",
        candidate.safe_caller, candidate.unsafe_operation
    ));
    out.push_str(&format!("- Invariant at risk: {}\n", candidate.invariant));
    if let Some(evidence) = handoff
        .get("external_evidence")
        .and_then(serde_json::Value::as_array)
    {
        if evidence.is_empty() {
            out.push_str("- Evidence packet: no external evidence refs yet.\n");
        } else {
            out.push_str(&format!(
                "- Evidence packet: `{}` external reference(s)\n",
                evidence.len()
            ));
            for item in evidence {
                let kind = json_string_field(item, "kind").unwrap_or("other");
                out.push_str(&format!("  - `{kind}`"));
                if let Some(path) = json_string_field(item, "path") {
                    out.push_str(&format!(" at `{path}`"));
                }
                if let Some(summary) = json_string_field(item, "summary") {
                    out.push_str(&format!(": {summary}"));
                }
                out.push('\n');
                if let Some(command) = json_string_field(item, "command") {
                    out.push_str(&format!("    - Command: `{command}`\n"));
                }
                if let Some(limitation) = json_string_field(item, "limitation") {
                    out.push_str(&format!("    - Limitation: {limitation}\n"));
                }
            }
        }
    }
    append_json_string_list_markdown(&handoff, "fix_options", "Fix options", out);
    append_json_string_list_markdown(&handoff, "test_targets", "Test targets", out);
    append_json_string_list_markdown(&handoff, "do_not_touch", "Do not touch", out);
    append_json_string_list_markdown(&handoff, "suggested_next_steps", "Next steps", out);
    append_json_string_list_markdown(&handoff, "non_goals", "Non-goals", out);
    let stop_condition = json_string_field(&handoff, "stop_condition")
        .unwrap_or("stop before source edits if the route no longer matches this manual candidate");
    out.push_str(&format!("- Stop line: {stop_condition}.\n"));
    out.push_str(&format!(
        "- Explain: `{}`\n",
        candidate_explain_command(root, &candidate.id)
    ));
    out.push_str(&format!(
        "- Context: `{}`\n",
        candidate_context_command(root, &candidate.id)
    ));
    out.push_str(&format!(
        "- Witness plan: `{}`\n\n",
        candidate_witness_plan_command(root, &candidate.id)
    ));
}

fn append_json_string_list_markdown(
    value: &serde_json::Value,
    field: &str,
    label: &str,
    out: &mut String,
) {
    let Some(items) = value.get(field).and_then(serde_json::Value::as_array) else {
        return;
    };
    if items.is_empty() {
        return;
    }
    out.push_str(&format!("- {label}:\n"));
    for item in items {
        if let Some(text) = item.as_str().filter(|text| !text.trim().is_empty()) {
            out.push_str(&format!("  - {text}\n"));
        }
    }
}

fn json_string_field<'a>(value: &'a serde_json::Value, field: &str) -> Option<&'a str> {
    value
        .get(field)
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

fn manual_candidate_reviewcard_relationship() -> serde_json::Value {
    serde_json::json!({
        "cards.json": "ReviewCard-only analyzer output; manual candidates are listed only by manual-candidate ledger surfaces.",
        "cards.sarif": "ReviewCard-only analyzer output; manual candidates are not emitted as SARIF analyzer results.",
        "comment-plan.json": "ReviewCard-only comment planning; manual candidates are not selected for automatic comment plans.",
        "lsp.json": "ReviewCard-only saved editor projection; manual candidates are not emitted as analyzer diagnostics.",
        "repair-queue.json": "ReviewCard-only repair queue; manual candidates are not automatic repair tasks.",
        "receipt-audit.md": "Receipts may match manual candidate IDs as manual/advisory targets without importing them as ReviewCard witness evidence.",
        "policy-report.json": "ReviewCard-only policy simulation; manual candidates are not policy gating inputs.",
        "policy-report.md": "ReviewCard-only policy simulation; manual candidates are not policy gating inputs."
    })
}

fn manual_candidate_reviewcard_applicability() -> serde_json::Value {
    serde_json::json!({
        "cards.json": manual_candidate_reviewcard_applicability_entry(
            "reviewcard_only",
            "Manual candidates stay in manual-candidate ledger surfaces and are not emitted as analyzer ReviewCards."
        ),
        "cards.sarif": manual_candidate_reviewcard_applicability_entry(
            "reviewcard_only",
            "Manual candidates are not emitted as SARIF analyzer results."
        ),
        "comment-plan.json": manual_candidate_reviewcard_applicability_entry(
            "reviewcard_only",
            "Manual candidates are not selected for automatic comment plans."
        ),
        "lsp.json": manual_candidate_reviewcard_applicability_entry(
            "reviewcard_only",
            "Manual candidates are not emitted as saved editor diagnostics."
        ),
        "repair-queue.json": manual_candidate_reviewcard_applicability_entry(
            "reviewcard_only",
            "Manual candidates are not automatic repair tasks."
        ),
        "policy-report.json": manual_candidate_reviewcard_applicability_entry(
            "reviewcard_only",
            "Manual candidates are not policy gating inputs for the JSON policy report."
        ),
        "policy-report.md": manual_candidate_reviewcard_applicability_entry(
            "reviewcard_only",
            "Manual candidates are not policy gating inputs for the Markdown policy report."
        )
    })
}

fn manual_candidate_reviewcard_applicability_entry(
    decision: &str,
    reason: &str,
) -> serde_json::Value {
    serde_json::json!({
        "decision": decision,
        "applies_to_manual_candidates": false,
        "manual_candidate_markers_allowed": false,
        "reason": reason,
    })
}

fn manual_candidate_list_trust_boundary() -> &'static str {
    "Manual/advisory static unsafe contract review candidate ledger only; candidates are not analyzer-discovered ReviewCards, not a proof of UB, not a proof of memory safety, not UB-free status, not Miri-clean status, not a site-execution claim unless a matching witness receipt says so, not repository safety, and not policy gating. unsafe-review did not run witnesses, post comments, edit source, run an agent, or enforce blocking policy."
}

fn manual_candidate_location_text(candidate: &unsafe_review_core::ManualCandidate) -> String {
    format!(
        "{}:{}",
        candidate.location.file.display(),
        candidate.location.line
    )
}

fn candidate_explain_command(root: &Path, candidate_id: &str) -> String {
    format!(
        "unsafe-review explain --root {} {}",
        shell_arg(&root.display().to_string()),
        shell_arg(candidate_id)
    )
}

fn candidate_context_command(root: &Path, candidate_id: &str) -> String {
    format!(
        "unsafe-review context --root {} {} --json",
        shell_arg(&root.display().to_string()),
        shell_arg(candidate_id)
    )
}

fn candidate_witness_plan_command(root: &Path, candidate_id: &str) -> String {
    format!(
        "unsafe-review candidate witness-plan --root {} {}",
        shell_arg(&root.display().to_string()),
        shell_arg(candidate_id)
    )
}

fn shell_arg(value: &str) -> String {
    if value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-'))
    {
        value.to_string()
    } else {
        format!("\"{}\"", value.replace('"', "\\\""))
    }
}

fn candidate_witness_plan(options: CandidateWitnessPlanOptions) -> Result<(), String> {
    let candidate = unsafe_review_core::load_manual_candidate(&options.root, &options.id)?
        .ok_or_else(|| format!("manual candidate `{}` not found", options.id))?;
    let rendered = render_manual_candidate_witness_plan(&candidate);
    if let Some(out) = options.out {
        ensure_parent_dir(&out)?;
        fs::write(&out, rendered).map_err(|err| {
            format!(
                "write manual candidate witness plan {} failed: {err}",
                out.display()
            )
        })?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn receipt_template(options: ReceiptTemplateOptions) -> Result<(), String> {
    let command_hash = options.command.as_deref().map(WitnessReceipt::command_hash);
    let receipt = WitnessReceipt {
        schema_version: WITNESS_RECEIPT_SCHEMA_VERSION.to_string(),
        card_id: options.card_id,
        tool: options.tool,
        strength: options.strength,
        author: Some(options.author),
        recorded_at: Some(options.recorded_at),
        expires_at: Some(options.expires_at),
        summary: options.summary,
        command: options.command,
        command_hash,
        limitations: if options.limitations.is_empty() {
            None
        } else {
            Some(options.limitations)
        },
        // Templates never claim a run happened, so no verdict is emitted;
        // authors may add one after an actual run.
        verdict: None,
        // A template records no execution; terminal status stays unknown,
        // never an assumed clean exit.
        exit_code: None,
        terminated_by_signal: None,
        // A template records no observation; it stays unbound.
        subject: None,
    };
    receipt.validate()?;
    let rendered = receipt.to_pretty_json()?;
    if let Some(path) = options.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn receipt_validate(root: &Path) -> Result<(), String> {
    if !root.is_dir() {
        return Err(format!("root {} is not a directory", root.display()));
    }
    let count = validate_witness_receipts(root.to_path_buf())?;
    println!("witness receipts: {count} valid");
    Ok(())
}

fn receipt_audit(options: CheckOptions) -> Result<(), String> {
    let scope = if options.base.is_some() || options.diff.is_some() {
        Scope::Diff
    } else {
        Scope::Repo
    };
    let mode = match &scope {
        Scope::Diff => AnalysisMode::Draft,
        Scope::Repo => AnalysisMode::Repo,
    };
    let diff = diff_source(&options)?;
    let report = audit_witness_receipts(AnalyzeInput {
        root: options.root,
        scope,
        diff,
        mode,
        policy: PolicyMode::Advisory,
        include_unchanged_tests: true,
        max_cards: options.max_cards,
    })?;
    let rendered = match options.format {
        Format::Json => render_receipt_audit_json(&report),
        Format::Markdown => render_receipt_audit_markdown(&report),
        _ => return Err("receipt audit only supports json or markdown output".to_string()),
    };
    if let Some(path) = options.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        println!("{rendered}");
    }
    Ok(())
}

fn outcome(options: OutcomeOptions) -> Result<(), String> {
    let before = fs::read_to_string(&options.before)
        .map_err(|err| format!("read {} failed: {err}", options.before.display()))?;
    let after = fs::read_to_string(&options.after)
        .map_err(|err| format!("read {} failed: {err}", options.after.display()))?;
    let report = compare_outcome_json(&before, &after)?;
    let rendered = match options.format {
        Format::Json => render_outcome_json(&report),
        Format::Markdown => render_outcome_markdown(&report),
        _ => return Err("outcome only supports json or markdown output".to_string()),
    };
    if let Some(path) = options.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        println!("{rendered}");
    }
    Ok(())
}

fn policy_report(options: CheckOptions) -> Result<(), String> {
    let scope = if options.base.is_some() || options.diff.is_some() {
        Scope::Diff
    } else {
        Scope::Repo
    };
    let mode = match &scope {
        Scope::Diff => AnalysisMode::Draft,
        Scope::Repo => AnalysisMode::Repo,
    };
    let diff = diff_source(&options)?;
    let report = evaluate_policy_report(AnalyzeInput {
        root: options.root,
        scope,
        diff,
        mode,
        policy: PolicyMode::Advisory,
        include_unchanged_tests: true,
        max_cards: options.max_cards,
    })?;
    let rendered = match options.format {
        Format::Json => render_policy_report_json(&report),
        Format::Markdown => render_policy_report_markdown(&report),
        _ => return Err("policy report only supports json or markdown output".to_string()),
    };
    if let Some(path) = options.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        println!("{rendered}");
    }
    Ok(())
}

fn receipt_import_miri(options: SavedOutputReceiptOptions) -> Result<(), String> {
    let output = fs::read_to_string(&options.log)
        .map_err(|err| format!("read {} failed: {err}", options.log.display()))?;
    let receipt = WitnessReceipt::from_miri_output(MiriReceiptInput {
        card_id: options.card_id,
        output,
        author: options.author,
        recorded_at: options.recorded_at,
        expires_at: options.expires_at,
        command: options.command,
        limitations: options.limitations,
        terminal_status: None,
        subject: None,
    })?;
    let rendered = receipt.to_pretty_json()?;
    if let Some(path) = options.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn receipt_import_careful(options: SavedOutputReceiptOptions) -> Result<(), String> {
    let output = fs::read_to_string(&options.log)
        .map_err(|err| format!("read {} failed: {err}", options.log.display()))?;
    let receipt = WitnessReceipt::from_cargo_careful_output(CargoCarefulReceiptInput {
        card_id: options.card_id,
        output,
        author: options.author,
        recorded_at: options.recorded_at,
        expires_at: options.expires_at,
        command: options.command,
        limitations: options.limitations,
        terminal_status: None,
        subject: None,
    })?;
    let rendered = receipt.to_pretty_json()?;
    if let Some(path) = options.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn receipt_import_sanitizer(options: SavedOutputReceiptOptions) -> Result<(), String> {
    let output = fs::read_to_string(&options.log)
        .map_err(|err| format!("read {} failed: {err}", options.log.display()))?;
    let receipt = WitnessReceipt::from_sanitizer_output(SanitizerReceiptInput {
        card_id: options.card_id,
        tool: options
            .tool
            .ok_or_else(|| "missing value for --tool".to_string())?,
        output,
        author: options.author,
        recorded_at: options.recorded_at,
        expires_at: options.expires_at,
        command: options.command,
        limitations: options.limitations,
        terminal_status: None,
        subject: None,
        allow_runtime: options.allow_runtime,
    })?;
    let rendered = receipt.to_pretty_json()?;
    if let Some(path) = options.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn receipt_import_concurrency(options: SavedOutputReceiptOptions) -> Result<(), String> {
    let output = fs::read_to_string(&options.log)
        .map_err(|err| format!("read {} failed: {err}", options.log.display()))?;
    let receipt = WitnessReceipt::from_concurrency_output(ConcurrencyReceiptInput {
        card_id: options.card_id,
        tool: options
            .tool
            .ok_or_else(|| "missing value for --tool".to_string())?,
        output,
        author: options.author,
        recorded_at: options.recorded_at,
        expires_at: options.expires_at,
        command: options.command,
        limitations: options.limitations,
        terminal_status: None,
        subject: None,
    })?;
    let rendered = receipt.to_pretty_json()?;
    if let Some(path) = options.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn receipt_import_proof(options: SavedOutputReceiptOptions) -> Result<(), String> {
    let output = fs::read_to_string(&options.log)
        .map_err(|err| format!("read {} failed: {err}", options.log.display()))?;
    let receipt = WitnessReceipt::from_proof_output(ProofReceiptInput {
        card_id: options.card_id,
        tool: options
            .tool
            .ok_or_else(|| "missing value for --tool".to_string())?,
        output,
        author: options.author,
        recorded_at: options.recorded_at,
        expires_at: options.expires_at,
        command: options.command,
        limitations: options.limitations,
        terminal_status: None,
        subject: None,
    })?;
    let rendered = receipt.to_pretty_json()?;
    if let Some(path) = options.out {
        ensure_parent_dir(&path)?;
        fs::write(&path, rendered)
            .map_err(|err| format!("write {} failed: {err}", path.display()))?;
    } else {
        print!("{rendered}");
    }
    Ok(())
}

fn run_baseline(command: BaselineCommand) -> Result<(), String> {
    match command {
        BaselineCommand::Init(options) => run_baseline_init(options),
        BaselineCommand::Add(options) => run_baseline_add(options),
        BaselineCommand::Status(options) => run_baseline_status(options),
        BaselineCommand::Refresh(options) => run_baseline_refresh(options),
        BaselineCommand::Help => {
            print_baseline_help();
            Ok(())
        }
    }
}

const BASELINE_REFRESH_PLAN_ARTIFACT: &str = "baseline-refresh-plan.json";

/// `baseline status` (issue #1893): read-only baseline-ledger health report. Human and
/// JSON output project from the same `BaselineHealthReport`, so they always report
/// identical bucket counts and entry identities.
fn run_baseline_status(options: BaselineStatusOptions) -> Result<(), String> {
    let report = baseline_status(&options.root)?;
    match options.format {
        Format::Json => println!("{}", render_baseline_status_json(&report)),
        _ => print!("{}", render_baseline_status_human(&report)),
    }
    Ok(())
}

/// `baseline refresh --dry-run` (issue #1893): deterministic per-entry refresh preview.
/// Writes nothing to policy, source, or snapshot files; `--out`, if given, additionally
/// writes the JSON plan to `<out>/baseline-refresh-plan.json`.
fn run_baseline_refresh(options: BaselineRefreshOptions) -> Result<(), String> {
    let plan = baseline_refresh_preview(&options.root)?;
    print!("{}", render_baseline_refresh_human(&plan));
    if let Some(out) = &options.out {
        let path = out.join(BASELINE_REFRESH_PLAN_ARTIFACT);
        write_artifact(&path, render_baseline_refresh_json(&plan))?;
        println!("plan written: {}", repo_path_display(&path));
    }
    Ok(())
}

fn run_baseline_init(options: BaselineInitOptions) -> Result<(), String> {
    let result = if options.dry_run {
        baseline_init_preview(
            &options.root,
            options.out.as_deref(),
            options.review_after.as_deref(),
        )?
    } else {
        baseline_init(
            &options.root,
            options.out.as_deref(),
            options.review_after.as_deref(),
        )?
    };
    match options.format {
        Format::Json => println!("{}", render_baseline_init_json(&result, options.dry_run)?),
        _ => print_baseline_init_human(&result, options.dry_run),
    }
    Ok(())
}

const BASELINE_INIT_TRUST_BOUNDARY: &str = "baseline entries are debt records, not safety records; a baseline init pass records pre-existing gaps and does not prove memory safety, UB-free status, Miri-clean status, or site execution";

fn render_baseline_init_json(
    result: &unsafe_review_core::BaselineInitResult,
    dry_run: bool,
) -> Result<String, String> {
    let cards = result
        .cards
        .iter()
        .map(|card| {
            json!({
                "card_id": card.id.0,
                "path": repo_path_display(&card.site.location.file),
                "line": card.site.location.line,
                "operation_family": card.operation.family.as_str(),
                "hazards": card.hazards.iter().map(|hazard| hazard.as_str()).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    serde_json::to_string_pretty(&json!({
        "mode": if dry_run { "preview" } else { "apply" },
        "writes_files": !dry_run,
        "captured": result.captured,
        "ledger_existed": result.ledger_existed,
        "ledger_path": repo_path_display(&result.ledger_path),
        "snapshot_path": repo_path_display(&result.snapshot_path),
        "cards": cards,
        "trust_boundary": BASELINE_INIT_TRUST_BOUNDARY,
    }))
    .map_err(|error| format!("render baseline init JSON failed: {error}"))
}

fn print_baseline_init_human(result: &unsafe_review_core::BaselineInitResult, dry_run: bool) {
    if dry_run {
        println!("baseline init: preview (no files written)");
    } else {
        println!("baseline init: ok");
    }
    println!("captured: {} open actionable card(s)", result.captured);
    if !result.cards.is_empty() {
        println!("debt scope:");
        for card in &result.cards {
            let file = repo_path_display(&card.site.location.file);
            let line = card.site.location.line;
            let family = card.operation.family.as_str();
            let hazards: Vec<&str> = card.hazards.iter().map(|h| h.as_str()).collect();
            println!(
                "  {}  {}:{}  {}  [{}]",
                card.id.0,
                file,
                line,
                family,
                hazards.join(", ")
            );
        }
    }
    if dry_run {
        println!("would write ledger: {}", result.ledger_path.display());
        println!("would write snapshot: {}", result.snapshot_path.display());
        println!("note: preview only; the scanned repository was not modified.");
    } else {
        println!("ledger: {}", result.ledger_path.display());
        println!("snapshot: {}", result.snapshot_path.display());
        if result.ledger_existed {
            println!(
                "note: ledger already existed; merged existing entries (new entries added, unchanged entries kept)."
            );
        } else {
            println!("note: new ledger created.");
        }
        println!();
        println!("next:");
        println!(
            "  git add {} {}",
            result.ledger_path.display(),
            result.snapshot_path.display()
        );
        println!("  git commit -m 'baseline: record pre-existing debt floor'");
        println!("  # from now on:");
        println!(
            "  unsafe-review check --policy no-new-debt   # fails only when the diff adds or worsens debt"
        );
    }
    println!();
    println!("trust boundary: {BASELINE_INIT_TRUST_BOUNDARY}.");
}

fn run_baseline_add(options: BaselineAddOptions) -> Result<(), String> {
    baseline_add(
        &options.root,
        &options.card_id,
        &options.owner,
        &options.reason,
        &options.evidence,
        options.review_after.as_deref(),
        options.out.as_deref(),
    )?;
    println!("baseline add: ok");
    println!("card: {}", options.card_id);
    println!("owner: {}", options.owner);
    println!(
        "trust boundary: baseline entries are debt records, not safety records. Adding a card to the baseline records that the gap pre-existed; it does not prove memory safety, UB-free status, Miri-clean status, or that the unsafe site executed safely."
    );
    Ok(())
}

fn pr_setup(options: ExternalPrSetupOptions) {
    let root = shell_path_arg(&options.root);
    let out_dir = shell_path_arg(&options.out_dir);
    let diff_out = shell_path_arg(&options.diff_out);
    let diff_out_parent = options
        .diff_out
        .parent()
        .map(shell_path_arg)
        .unwrap_or_else(|| shell_path_arg(Path::new(".")));
    println!("unsafe-review pr-setup");
    println!();
    println!(
        "Read-only setup commands for external GitHub PR {}#{}.",
        options.repo, options.number
    );
    println!(
        "This command did not fetch, checkout, run unsafe-review, execute witnesses, post comments, or edit source."
    );
    println!();
    println!("Capture immutable PR refs:");
    println!(
        "  gh pr view {} --repo {} --json baseRefName,baseRefOid,headRefOid",
        options.number, options.repo
    );
    println!();
    println!("Checkout-based review route (copy as one shell block):");
    println!(
        "  git -C {root} fetch origin {} pull/{}/head && git -C {root} checkout --detach {} && unsafe-review pr --root {root} --base-sha {} --head-sha {} --out-dir {out_dir}",
        options.base_ref, options.number, options.head_sha, options.base_sha, options.head_sha,
    );
    println!();
    println!("Saved raw-diff route (copy as one shell block after checkout):");
    println!(
        "  mkdir -p {diff_out_parent} && git -C {root} diff --binary --full-index --output={diff_out} {}...{} && unsafe-review pr --root {root} --diff {diff_out} --out-dir {out_dir}",
        options.base_sha, options.head_sha,
    );
    println!();
    println!("Inputs kept visible:");
    println!("  repo: {}", options.repo);
    println!("  number: {}", options.number);
    println!("  baseRefName: {}", options.base_ref);
    println!("  baseRefOid: {}", options.base_sha);
    println!("  headRefOid: {}", options.head_sha);
    println!("  out_dir: {}", options.out_dir.display());
    println!();
    println!("Trust boundary: always advisory; {FIRST_RUN_TRUST_BOUNDARY}");
}

fn shell_path_arg(path: &Path) -> String {
    let raw = path.display().to_string();
    format!("\"{}\"", normalize_shell_path(&raw))
}

#[cfg(windows)]
fn normalize_shell_path(raw: &str) -> String {
    raw.replace('\\', "/")
}

#[cfg(not(windows))]
fn normalize_shell_path(raw: &str) -> String {
    raw.to_string()
}

fn print_subcommand_help(target: SubcommandHelpTarget) {
    match target {
        SubcommandHelpTarget::Check => print_check_help(),
        SubcommandHelpTarget::FirstPr => print_first_pr_help(),
        SubcommandHelpTarget::Pilot => print_pilot_help(),
        SubcommandHelpTarget::Explain => print_explain_help(),
        SubcommandHelpTarget::Context => print_context_help(),
        SubcommandHelpTarget::Confirm => print_confirm_help(),
        SubcommandHelpTarget::Receipt => print_receipt_help(),
        SubcommandHelpTarget::Outcome => print_outcome_help(),
        SubcommandHelpTarget::Policy => print_policy_help(),
        SubcommandHelpTarget::Init => print_init_help(),
        SubcommandHelpTarget::PrSetup => print_pr_setup_help(),
        SubcommandHelpTarget::Doctor => print_doctor_help(),
        SubcommandHelpTarget::Scope => print_scope_help(),
        SubcommandHelpTarget::Work => print_work_help(),
        SubcommandHelpTarget::Agent => agent::print_agent_help(),
        SubcommandHelpTarget::Environment => print_environment_help(),
        SubcommandHelpTarget::Badges => print_badges_help(),
        SubcommandHelpTarget::Lsp => print_lsp_help(),
        SubcommandHelpTarget::Support => print_support(),
    }
}

fn print_scope_help() {
    println!("unsafe-review scope: name the analyzed source state");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review scope [--root .] [--staged|--unstaged|--worktree] [--base <ref> [--head <ref>]] \
         [--format human|json]"
    );
    println!();
    println!("Read-only: prints the canonical change-set identity (scope, Git identities,");
    println!("included/omitted files, completeness, digest).");
    println!("The default scope is --worktree. --base selects a commit range (head defaults");
    println!("to HEAD). Identity only: no analysis runs and no safety claim is made.");
}

fn print_work_help() {
    println!("unsafe-review work: review local changes in one screen");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review work [--root .] [--staged|--unstaged|--worktree] [--short] \\\n         [--format human|json] [--max-cards <N>]"
    );
    println!();
    println!("Advisory review of staged (HEAD -> index), unstaged (index -> worktree),");
    println!("or combined worktree changes against HEAD. The default scope is --worktree;");
    println!("the chosen scope and its identities headline every run. Same canonical");
    println!("cards and renderers as `check`; no PR bundle, no source edits, no hooks.");
    println!("Files both staged and unstaged are named loudly on --staged runs because");
    println!("worktree bytes are analyzed. Human and json project the same tasks.");
}

fn print_environment_help() {
    println!("unsafe-review environment: name the analyzed configuration envelope");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review environment [--root .] [--features <a,b>] [--all-features] \\\n         [--no-default-features] [--no-toolchain-probe] [--no-member-expand] \\\n         [--format human|json]"
    );
    println!();
    println!("Read-only: prints the canonical environment identity (workspace, packages,");
    println!("targets, feature selection, toolchain facts, unknown inputs, digest).");
    println!("At most one feature-selection flag may be given. Identity only: no analysis");
    println!("runs, no cards are filtered, and no applicability claim is made.");
}

fn print_init_help() {
    println!("unsafe-review init: preview a guided repository adoption proposal");
    println!();
    println!("Usage:");
    println!("  unsafe-review init [--root .] [--format human|json] [--out <directory>]");
    println!();
    println!("Preview-only by default: no repository files are written. The proposal shows");
    println!("workflow content, conflicts, warnings, rollback guidance, and next commands.");
    println!("Use `unsafe-review doctor` and `unsafe-review pr` after reviewing the proposal.");
}

fn print_check_help() {
    println!("unsafe-review check: advisory diff-scoped unsafe contract review");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review check [--root .] [--base <ref> | --diff <file|->] \
         [--format human|json|markdown|pr-summary|github-summary|sarif|comment-plan|lsp|witness-plan] \
         [--short] [--policy advisory|no-new-debt] [--out <file>] [--max-cards <N>] [--latency-out <file>] \
         [--aperture] [--impact] [--stages]"
    );
    println!();
    println!("Options:");
    println!(
        "- --root <dir>     repository or subdirectory to review (default: current directory)"
    );
    println!("- --base <ref>     git ref to diff against HEAD; e.g. origin/main");
    println!("- --diff <file|->  read a unified diff from a file or stdin (-)");
    println!(
        "- --format <name>  output format: human (default), json, markdown, pr-summary, github-summary, sarif, comment-plan, lsp, or witness-plan"
    );
    println!(
        "- --short          human output only: one risk-ranked line per card (highest risk first)"
    );
    println!(
        "- --policy <name>  advisory (default, exit 0) or no-new-debt (exit 1 for new/worsened gaps)"
    );
    println!("- --out <file>     write rendered output to a file instead of stdout");
    println!("- --max-cards <N>  stop collecting after N cards");
    println!(
        "- --latency-out <file> write a machine-readable phase-latency receipt (diagnostic only)"
    );
    println!("- --aperture       append the per-analysis aperture manifest (human/json only)");
    println!("- --impact         append the same-owner impact inventory (human/json only)");
    println!("- --stages         append the stage/fact-requirement inventory (human/json only)");
    println!("- --json           shorthand for --format json");
    println!("- --markdown       shorthand for --format markdown");
    println!();
    println!("Examples:");
    println!("  unsafe-review check --base origin/main");
    println!("  unsafe-review check --diff change.diff --format json --out target/cards.json");
    println!("  unsafe-review check --diff - --format sarif < patch.diff");
    println!("  unsafe-review check --base origin/main --policy no-new-debt");
    println!();
    print_exit_code_footer();
    println!("Trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_first_pr_help() {
    println!("unsafe-review first-pr: write a full advisory PR artifact bundle");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review first-pr [--root .] [--base origin/main | --base-sha <sha> [--head-sha <sha>] | --diff <file|->] \
         [--out-dir target/unsafe-review] [--max-cards <N>] [--latency-out <file>]"
    );
    println!();
    println!("  pr       preferred first-run entry point for the same advisory bundle");
    println!("  review   alias for first-pr");
    println!();
    println!("What first-pr writes:");
    print_first_pr_artifacts_help();
    println!();
    println!("Options:");
    println!("- --root <dir>    repository or subdirectory to review (default: current directory)");
    println!("- --base <ref>    git ref to diff against HEAD (default: origin/main)");
    println!("- --base-sha <sha> exact 40-hex base commit SHA for an external PR");
    println!(
        "- --head-sha <sha> exact 40-hex expected HEAD SHA; validates the checkout before analysis"
    );
    println!("- --diff <file|-> read diff from a file or stdin instead of --base");
    println!("- --out-dir <dir> directory for all artifacts (default: target/unsafe-review)");
    println!("- --max-cards <N> stop collecting after N cards");
    println!(
        "- --latency-out <file> write a machine-readable phase-latency receipt (diagnostic only)"
    );
    println!();
    println!("Examples:");
    println!("  unsafe-review pr");
    println!("  unsafe-review pr --base origin/main");
    println!(
        "  unsafe-review pr --root /path/to/repo --base-sha <base-sha> --head-sha <head-sha> --out-dir /path/to/review-kit"
    );
    println!("  unsafe-review pr --diff change.diff --out-dir target/review");
    println!("  unsafe-review review --base origin/main --max-cards 20");
    println!();
    println!("External PR setup:");
    println!(
        "  gh pr view <number> --repo <owner>/<repo> --json baseRefName,baseRefOid,headRefOid"
    );
    println!(
        "  unsafe-review pr-setup --repo <owner>/<repo> --number <number> --base-ref <base-ref-name> --base-sha <base-sha> --head-sha <head-sha> --root /path/to/repo --out-dir /path/to/review-kit --diff-out /path/to/change.diff"
    );
    println!("Checkout-based review route (copy as one shell block):");
    println!(
        "  git -C /path/to/repo fetch origin <base-ref-name> pull/<number>/head && git -C /path/to/repo checkout --detach <head-sha> && unsafe-review pr --root /path/to/repo --base-sha <base-sha> --head-sha <head-sha> --out-dir /path/to/review-kit"
    );
    println!("Saved raw-diff route (copy as one shell block after checkout):");
    println!(
        "  mkdir -p /path/to && git -C /path/to/repo diff --binary --full-index --output=/path/to/change.diff <base-sha>...<head-sha> && unsafe-review pr --root /path/to/repo --diff /path/to/change.diff --out-dir /path/to/review-kit"
    );
    println!();
    print_exit_code_footer();
    println!("Trust boundary: always advisory; {FIRST_RUN_TRUST_BOUNDARY}");
    println!(
        "unsafe-review does not execute witnesses, post comments, edit source, or enforce blocking policy by default."
    );
}

fn print_pr_setup_help() {
    println!("unsafe-review pr-setup: print read-only external GitHub PR setup commands");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review pr-setup --repo <owner>/<repo> --number <pr> --base-ref <baseRefName> --base-sha <baseRefOid> --head-sha <headRefOid> [--root .] [--out-dir target/unsafe-review] [--diff-out target/unsafe-review/external-pr.diff]"
    );
    println!();
    println!("What pr-setup does:");
    println!(
        "- Expands exact PR metadata into copyable checkout, first-pr, and raw-diff commands."
    );
    println!(
        "- Prints commands only; it does not run gh, git, unsafe-review, witnesses, agents, or comments."
    );
    println!("- Keeps exact base/head SHAs visible for pilot receipts and review handoffs.");
    println!();
    println!("Inputs:");
    println!("- --repo <owner>/<repo>      GitHub repository slug from `gh pr view --repo`");
    println!("- --number <pr>             GitHub PR number");
    println!("- --base-ref <baseRefName>  base branch name reported by `gh pr view`");
    println!("- --base-sha <baseRefOid>   exact 40-hex base commit SHA");
    println!("- --head-sha <headRefOid>   exact 40-hex head commit SHA");
    println!("- --root <dir>              local checkout path to use in printed commands");
    println!(
        "- --out-dir <dir>           advisory bundle path; relative values resolve from the current directory"
    );
    println!(
        "- --diff-out <file>         raw diff path; relative values resolve from the current directory"
    );
    println!();
    println!("Example:");
    println!("  gh pr view 827 --repo tokio-rs/bytes --json baseRefName,baseRefOid,headRefOid");
    println!(
        "  unsafe-review pr-setup --repo tokio-rs/bytes --number 827 --base-ref main --base-sha <baseRefOid> --head-sha <headRefOid> --root /path/to/bytes --out-dir target/external-pilots/bytes-pr827/first-pr --diff-out target/external-pilots/bytes-pr827.diff"
    );
    println!();
    println!("Trust boundary: always advisory; {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_first_pr_artifacts_help() {
    for chunk in FIRST_PR_ARTIFACTS.chunks(4) {
        println!("- {}", chunk.join(", "));
    }
}

fn print_pilot_help() {
    println!("unsafe-review pilot: quick diff review capped at 5 cards");
    println!();
    println!("Usage:");
    println!("  unsafe-review pilot [--root .] [--base <ref> | --diff <file|->] [--max-cards <N>]");
    println!();
    println!("What pilot does:");
    println!(
        "- Same diff-scoped analysis as `check`, but defaults --max-cards to 5 for a fast first look."
    );
    println!("- Accepts all `check` flags except --policy (always advisory) and --out.");
    println!();
    println!("Examples:");
    println!("  unsafe-review pilot --base origin/main");
    println!("  unsafe-review pilot --diff change.diff --format json");
    println!("  unsafe-review pilot --base origin/main --max-cards 10");
    println!();
    print_exit_code_footer();
    println!("Trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_explain_help() {
    println!("unsafe-review explain: show full detail for a single ReviewCard");
    println!();
    println!("Usage:");
    println!("  unsafe-review explain [--root .] [--format markdown|json] <card-id>");
    println!();
    println!("Options:");
    println!("- --root <dir>    repository root (default: current directory)");
    println!("- --format <name> markdown (default) or json");
    println!("- --json          shorthand for --format json");
    println!("- --markdown      shorthand for --format markdown");
    println!();
    println!("Examples:");
    println!("  unsafe-review explain UR-abc123-c1");
    println!("  unsafe-review explain --format markdown UR-abc123-c1");
    println!("  unsafe-review explain --json --root /path/to/repo UR-abc123-c1");
    println!();
    println!("Trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_context_help() {
    println!("unsafe-review context: emit an LLM-ready context packet for a card or file range");
    println!();
    println!("Usage:");
    println!("  unsafe-review context [--root .] [--json] <card-id>");
    println!(
        "  unsafe-review context [--root .] --file <path> --lines Y-Z [--changed-only] --json"
    );
    println!();
    println!("Options:");
    println!("- --root <dir>      repository root (default: current directory)");
    println!("- --json            output format (context only supports json)");
    println!("- --file <path>     file path for file-range scan mode");
    println!("- --lines Y-Z       line range to include in the context packet");
    println!("- --changed-only    restrict to changed lines within the range");
    println!();
    println!("Examples:");
    println!("  unsafe-review context --json UR-abc123-c1");
    println!("  unsafe-review context --root /path/to/repo --json UR-abc123-c1");
    println!("  unsafe-review context --file src/lib.rs --lines 10-50 --json");
    println!("  unsafe-review context --file src/lib.rs --lines 10-50 --changed-only --json");
    println!();
    println!("Trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_confirm_help() {
    println!("unsafe-review confirm: route and optionally execute a witness for a ReviewCard");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review confirm <card-id> --dry-run [--author <owner>] [--root .] \
         [--base <ref> | --diff <file>] [--expires-at <YYYY-MM-DD>] \
         [--timeout-seconds 600] [--command <override>] [--out <file>]"
    );
    println!(
        "  unsafe-review confirm <card-id> --allow-heavy --author <owner> [--root .] \
         [--base <ref> | --diff <file>] [--expires-at <YYYY-MM-DD>] \
         [--timeout-seconds 600] [--command <override>] [--out <file>]"
    );
    println!();
    println!("Options:");
    println!("- --dry-run            preview the routed witness command without executing it");
    println!(
        "- --allow-heavy        execute the routed witness command (required opt-in; never default)"
    );
    println!(
        "- --author <owner>     who is running the confirmation (required with --allow-heavy)"
    );
    println!("- --root <dir>         repository root (default: current directory)");
    println!("- --base <ref>         git ref to diff against HEAD");
    println!("- --diff <file>        read diff from a file");
    println!("- --expires-at <date>  expiry date for the witness receipt (YYYY-MM-DD)");
    println!("- --timeout-seconds N  witness timeout in seconds (default: 600)");
    println!("- --command <cmd>      override the routed witness command");
    println!("- --out <file>         write the receipt to a file instead of stdout");
    println!();
    println!("Examples:");
    println!("  unsafe-review confirm UR-abc123-c1 --dry-run");
    println!(
        "  unsafe-review confirm UR-abc123-c1 --allow-heavy --author alice --expires-at 2026-12-31"
    );
    println!();
    println!("Trust boundary:");
    println!(
        "- confirm executes the routed witness command only with --allow-heavy; unsafe-review never executes witnesses by default."
    );
    println!("- --dry-run previews the confirmation step without executing.");
    println!("- {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_receipt_help() {
    println!("unsafe-review receipt: manage witness receipts for ReviewCards");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review receipt template <card-id> --tool <lane> \
         --strength <level> --author <owner> --recorded-at <utc> \
         --expires-at <date> [--summary <text>] [--command <text>] \
         [--limitation <text>] [--out <file>]"
    );
    println!(
        "  unsafe-review receipt import-miri <card-id> --log <file> \
         --author <owner> --recorded-at <utc> --expires-at <date> \
         --command <cmd> [--limitation <text>] [--out <file>]"
    );
    println!(
        "  unsafe-review receipt import-careful <card-id> --log <file> \
         --author <owner> --recorded-at <utc> --expires-at <date> \
         --command <cmd> [--limitation <text>] [--out <file>]"
    );
    println!(
        "  unsafe-review receipt import-sanitizer <card-id> --tool asan|msan|tsan|lsan \
         --log <file> --author <owner> --recorded-at <utc> --expires-at <date> \
         --command <cmd> [--allow-runtime] [--limitation <text>] [--out <file>]"
    );
    println!(
        "  unsafe-review receipt import-concurrency <card-id> --tool loom|shuttle \
         --log <file> --author <owner> --recorded-at <utc> --expires-at <date> \
         --command <cmd> [--limitation <text>] [--out <file>]"
    );
    println!(
        "  unsafe-review receipt import-proof <card-id> --tool kani|crux \
         --log <file> --author <owner> --recorded-at <utc> --expires-at <date> \
         --command <cmd> [--limitation <text>] [--out <file>]"
    );
    println!("  unsafe-review receipt validate [--root .]");
    println!(
        "  unsafe-review receipt audit [--root .] [--base <ref> | --diff <file>] \
         [--format json|markdown] [--out <file>] [--max-cards <N>]"
    );
    println!();
    println!("Subcommands:");
    println!("- template         emit a receipt skeleton for manual authoring");
    println!("- import-miri      import a saved cargo-miri test log as a witness receipt");
    println!("- import-careful   import a saved cargo-careful test log as a witness receipt");
    println!(
        "- import-sanitizer  import a saved sanitizer (asan/msan/tsan/lsan) log as a witness receipt"
    );
    println!(
        "- import-concurrency import a saved concurrency-checker (loom/shuttle) log as a witness receipt"
    );
    println!(
        "- import-proof      import a saved formal-proof tool (kani/crux) log as a witness receipt"
    );
    println!("- validate         validate all receipts in .unsafe-review/receipts/");
    println!("- audit            check receipt coverage for cards found in a diff or repo scan");
    println!();
    println!("Examples:");
    println!("  unsafe-review receipt import-miri UR-abc123-c1 \\");
    println!("    --log target/miri-output.txt --author alice \\");
    println!("    --recorded-at 2026-06-10T12:00:00Z --expires-at 2026-12-31 \\");
    println!("    --command 'cargo +nightly miri test'");
    println!("  unsafe-review receipt validate");
    println!("  unsafe-review receipt audit --base origin/main --format markdown");
    println!();
    println!("Trust boundary:");
    println!(
        "- Receipts record external evidence; they do not prove memory safety or UB-free status."
    );
    println!("- {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_outcome_help() {
    println!("unsafe-review outcome: compare two cards.json snapshots");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review outcome --before <cards.json> --after <cards.json> \
         [--format json|markdown] [--out <file>]"
    );
    println!();
    println!("Options:");
    println!("- --before <file>  path to the baseline cards.json snapshot");
    println!("- --after <file>   path to the updated cards.json snapshot");
    println!("- --format <name>  json (default) or markdown");
    println!("- --json           shorthand for --format json");
    println!("- --markdown       shorthand for --format markdown");
    println!("- --out <file>     write rendered output to a file instead of stdout");
    println!();
    println!("Examples:");
    println!("  unsafe-review outcome --before before/cards.json --after after/cards.json");
    println!(
        "  unsafe-review outcome --before before/cards.json --after after/cards.json --format markdown --out outcome.md"
    );
    println!();
    println!("Trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_policy_help() {
    println!("unsafe-review policy: advisory policy simulation");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review policy report [--root .] [--base <ref> | --diff <file>] \
         [--format json|markdown] [--out <file>] [--max-cards <N>]"
    );
    println!();
    println!("Subcommands:");
    println!("- report   show which cards would trigger a no-new-debt policy gate");
    println!();
    println!("Options:");
    println!("- --root <dir>    repository root (default: current directory)");
    println!("- --base <ref>    git ref to diff against HEAD");
    println!("- --diff <file>   read diff from a file");
    println!("- --format <name> json (default) or markdown");
    println!("- --out <file>    write rendered output to a file instead of stdout");
    println!("- --max-cards <N> stop collecting after N cards");
    println!();
    println!("Examples:");
    println!("  unsafe-review policy report --base origin/main");
    println!("  unsafe-review policy report --diff change.diff --format markdown");
    println!();
    println!("Trust boundary:");
    println!("- Policy report is advisory simulation only; it does not enforce gating.");
    println!("- {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_doctor_help() {
    println!("unsafe-review doctor: check the repository setup");
    println!();
    println!("Usage:");
    println!("  unsafe-review doctor [--root .]");
    println!();
    println!("Options:");
    println!("- --root <dir>  repository root to inspect (default: current directory)");
    println!();
    println!("Examples:");
    println!("  unsafe-review doctor");
    println!("  unsafe-review doctor --root /path/to/repo");
    println!();
    println!("Trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_badges_help() {
    println!("unsafe-review badges: generate badge JSON files for the repository");
    println!();
    println!("Usage:");
    println!("  unsafe-review badges [--root .] [--out badges]");
    println!();
    println!("Options:");
    println!("- --root <dir>  repository root to scan (default: current directory)");
    println!("- --out <dir>   output directory for badge JSON files (default: badges)");
    println!();
    println!("Examples:");
    println!("  unsafe-review badges");
    println!("  unsafe-review badges --root /path/to/repo --out target/badges");
    println!();
    println!("Trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_lsp_help() {
    println!("unsafe-review lsp: start the Language Server Protocol server");
    println!();
    println!("Usage:");
    println!("  unsafe-review lsp");
    println!();
    println!("What lsp does:");
    println!(
        "- Starts a live Language Server Protocol server over stdio that re-analyzes the workspace on open/save/change and publishes diagnostics, hovers, code actions, and commands (SPEC-0018)."
    );
    println!(
        "- This is distinct from the saved lsp.json batch projection emitted by first-pr (SPEC-0012); the live server is the editor-integration entrypoint."
    );
    println!();
    println!("Examples:");
    println!("  unsafe-review lsp");
    println!();
    println!("Trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
}

fn print_baseline_help() {
    println!("unsafe-review baseline: record pre-existing debt as the coverage floor (SPEC-0030)");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review baseline init [--root .] [--out policy/unsafe-review-baseline.toml] [--review-after YYYY-MM-DD] [--dry-run] [--format human|json]"
    );
    println!(
        "  unsafe-review baseline add --card-id <UR-...-cN> --owner <name> --reason <text> --evidence <text> [--root .] [--review-after YYYY-MM-DD] [--out policy/unsafe-review-baseline.toml]"
    );
    println!("  unsafe-review baseline status [--root .] [--format human|json]");
    println!(
        "  unsafe-review baseline refresh --dry-run [--root .] [--out target/baseline-refresh]"
    );
    println!();
    println!("What baseline does:");
    println!(
        "- `init` scans the repo for open actionable cards and records each as a baseline ledger entry with its current coverage state in the snapshot."
    );
    println!(
        "- `init --dry-run` previews the same ledger and snapshot plan without writing repository files; `--format json` emits the same proposal fields in machine-readable form."
    );
    println!(
        "- `add` adds or updates a single ledger entry and its snapshot state without rescanning the entire ledger."
    );
    println!(
        "- `status` is a read-only health report: it classifies every ledger entry (and every unbaselined open actionable card) into one of ten SPEC-0030 buckets — active_unchanged, active_improved, active_worsened, resolved, review_due, snapshot_missing_or_invalid, duplicate_or_conflicting_entry, suppression_overlap, identity_unmatched, new_unbaselined."
    );
    println!(
        "- `refresh --dry-run` previews the per-entry action a maintainer could take (keep, update_snapshot, mark_resolved, advance_review_after, add_new_debt, conflict); it leaves repository policy, source, and snapshot state unchanged, writing a plan artifact only when --out is explicitly given, and there is no apply mode."
    );
    println!(
        "- The baseline ledger is `policy/unsafe-review-baseline.toml`; the snapshot is `policy/unsafe-review-baseline-snapshot.toml`."
    );
    println!();
    println!("Brownfield onboarding:");
    println!("  unsafe-review baseline init --dry-run --format json");
    println!("  unsafe-review baseline init");
    println!(
        "  git add policy/unsafe-review-baseline.toml policy/unsafe-review-baseline-snapshot.toml"
    );
    println!("  git commit -m 'baseline: record pre-existing debt floor'");
    println!("  # from now on:");
    println!("  unsafe-review check --policy no-new-debt");
    println!("  # to check ledger health before refreshing it:");
    println!("  unsafe-review baseline status");
    println!();
    println!("Trust boundary:");
    println!(
        "- Baseline entries are debt records, not safety records. A baseline init pass means only that the open actionable gaps were recorded as pre-existing debt."
    );
    println!(
        "- Adding a card to the baseline does not prove memory safety, UB-free status, Miri-clean status, or that any unsafe site executed safely."
    );
    println!(
        "- `status` and `refresh --dry-run` are read-only: they classify existing SPEC-0030 movement/ledger signals. `status` writes nothing. `refresh` never edits policy, source, or snapshot files, and writes a plan artifact only when --out is explicitly given."
    );
    println!(
        "- unsafe-review does not execute witnesses, post comments, edit source, run an agent, or enforce blocking policy by default."
    );
}

fn print_help() {
    println!("unsafe-review: cheap unsafe contract review for Rust");
    println!();
    println!(
        "unsafe-review finds unsafe Rust changes missing a safety contract, guard, test, or witness."
    );
    println!();
    println!("Usage:");
    println!("  unsafe-review <command> [flags]");
    println!("  unsafe-review <command> --help    full flags and examples for one command");
    println!();
    println!("Start here:");
    println!(
        "  unsafe-review doctor                    check this repository is set up for review"
    );
    println!(
        "  unsafe-review init                      preview a guided, read-only adoption proposal"
    );
    println!(
        "  unsafe-review pr                        review the current PR and write the bundle"
    );
    println!("  unsafe-review check --base origin/main  advisory review of the current diff");
    println!();
    println!("Review a change:");
    println!("  check        advisory review of a diff; the core command");
    println!("  pr           first-run PR review bundle: auto-detects root and base ref");
    println!(
        "  first-pr     same bundle as `pr`, with inputs passed explicitly (compatibility name)"
    );
    println!("  review       alias for first-pr");
    println!("  pilot        quick diff review capped at 5 cards");
    println!("  repo         advisory review of every Rust file under --root, not a diff");
    println!("  scope        name the analyzed source state (read-only change-set identity)");
    println!("  work         review staged, unstaged, or combined local changes in one screen");
    println!("  agent        machine task index over local changes for LLM consumers");
    println!("  environment  name the analyzed configuration envelope (read-only)");
    println!("  pr-setup     print read-only external GitHub PR checkout and raw-diff commands");
    println!();
    println!("Inspect a finding:");
    println!("  explain      show full detail for a single ReviewCard");
    println!("  context      emit an LLM-ready context packet for a card or file range");
    println!("  badges       generate badge JSON files for the repository");
    println!("  lsp          start the Language Server Protocol server over stdio for editors");
    println!();
    println!("Track and discharge coverage debt:");
    println!(
        "  baseline     record pre-existing debt as the coverage floor (init/add/status/refresh)"
    );
    println!("  policy       advisory no-new-debt policy simulation report");
    println!("  outcome      compare two cards.json snapshots for movement");
    println!(
        "  confirm      route a witness for one card: `confirm <card-id> --dry-run|--allow-heavy`"
    );
    println!(
        "            executes the routed witness command only with --allow-heavy; never default;"
    );
    println!("            --dry-run previews without executing");
    println!("  receipt      create, import, validate, and audit witness receipts");
    println!("            `receipt-template` is a compatibility name for `receipt template`");
    println!("  candidate    import and project manual advisory candidates");
    println!();
    println!("Repository posture:");
    println!("  doctor       check the repository setup");
    println!("  init         preview repository adoption without writing files");
    println!("  support      print the current support tiers and advisory posture");
    println!();
    println!("Flags may be passed as `--flag value` or `--flag=value`.");
    println!();
    print_exit_code_footer();
    println!("Trust boundary: {FIRST_RUN_TRUST_BOUNDARY}");
    println!(
        "unsafe-review does not run witnesses, post comments, edit source, or block by default."
    );
}

fn print_repo_help() {
    println!("unsafe-review repo: advisory unsafe contract review for a whole Rust repo");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review repo [--root .] [--include glob] [--exclude glob] [--list-files|--dry-run] [--progress] [--timeout-seconds N] [--respect-gitignore|--no-respect-gitignore] [--large-repo-ignores|--no-large-repo-ignores] [--max-files N] [--format human|json|markdown|pr-summary|github-summary|sarif|comment-plan|lsp|witness-plan] [--short] [--policy advisory|no-new-debt] [--out file] [--max-cards N] [--latency-out file]"
    );
    println!();
    println!("What repo scans today:");
    println!("- Discovers *.rs files under --root, defaulting to the current directory.");
    println!(
        "- Discovery respects gitignore files by default and skips .git, .github, .unsafe-review*, target, node_modules, vendor, build, dist, and generated directories."
    );
    println!(
        "- Discovery also skips large-repo directories (node_modules, vendor, build, dist, generated) by default; use --no-large-repo-ignores to include them."
    );
    println!(
        "- Repo mode scans the selected Rust files; --base and --diff are accepted by the shared parser but do not make repo a diff-only scan."
    );
    println!("- Use check or first-pr when you want changed-file review from --base or --diff.");
    println!();
    println!("Options:");
    println!("- --root <dir> chooses the repository or subdirectory to scan.");
    println!("- --include <glob> adds a root-relative Rust file include filter.");
    println!("- --exclude <glob> removes root-relative Rust files from the selection.");
    println!(
        "- --respect-gitignore is the default; --no-respect-gitignore includes ignored Rust files."
    );
    println!(
        "- --large-repo-ignores is the default; --no-large-repo-ignores disables the large-repo directory skip set."
    );
    println!(
        "- --list-files prints selected Rust files and exits without analysis; --dry-run is an alias."
    );
    println!("- With --list-files, --format supports human, json, or markdown output.");
    println!("- --progress prints scan-status heartbeats to stderr during analysis.");
    println!(
        "- --timeout-seconds <N> stops analysis after roughly N seconds at repo event boundaries."
    );
    println!("- --max-files <N> truncates the selected file list before analysis.");
    println!(
        "- --format <name> chooses human, json, markdown, pr-summary, github-summary, sarif, comment-plan, lsp, or witness-plan output."
    );
    println!(
        "- --short renders one risk-ranked line per card (highest risk first); human output only."
    );
    println!(
        "- --policy advisory is the default; --policy no-new-debt exits 1 for new or worsened coverage gaps."
    );
    println!("- --out <file> writes the rendered report to a file instead of stdout.");
    println!("- --max-cards <N> stops after N cards are collected; it does not limit discovery.");
    println!(
        "- --latency-out <file> writes a machine-readable phase-latency receipt (diagnostic only)."
    );
    println!();
    println!("Large-repo guidance:");
    println!(
        "- Prefer scoped roots or include/exclude filters such as --include 'src/**/*.rs' and --exclude '**/generated/**'."
    );
    println!(
        "- Use --list-files or --dry-run before a large scan to confirm the selected Rust files."
    );
    println!(
        "- Use --timeout-seconds with --out on long scans to keep an incomplete status sidecar and any completed-file partial report."
    );
    println!();
    println!("Output and cancellation:");
    println!(
        "- --out renders to <out>.partial, then renames it to <out> only after a successful render."
    );
    println!(
        "- <out>.status.json records scan scope, phase, elapsed time, discovered/scanned/remaining files, cards found, last path, completion, normal errors, Unix interruption signals, and operator next-step diagnostics."
    );
    println!(
        "- On normal errors, incomplete status is kept; if a rendered partial report exists, it is left at <out>.partial."
    );
    println!(
        "- On Unix SIGTERM/SIGINT, repo records phase=terminated and the signal in <out>.status.json when --out is set; after completed files it also keeps the latest partial report at <out>.partial."
    );
    println!("- Without --out, Unix SIGTERM/SIGINT prints an interruption diagnostic to stderr.");
    println!();
    print_exit_code_footer();
    println!("Trust boundary:");
    println!("- ReviewCards are advisory static findings: {FIRST_RUN_TRUST_BOUNDARY}");
    println!(
        "- unsafe-review does not execute witnesses, post comments, edit source, or enforce blocking policy by default."
    );
}

fn print_candidate_help() {
    println!("unsafe-review candidate: import and project manual advisory candidates");
    println!();
    println!("Usage:");
    println!(
        "  unsafe-review candidate new --class <stable-byte-class> [--id R4R2-S000-TODO] [--out file]"
    );
    println!(
        "  unsafe-review candidate import <manual-candidate.json> [--out .unsafe-review/candidates/<id>.json]"
    );
    println!("  unsafe-review candidate lint <manual-candidate.json>");
    println!("  unsafe-review candidate list [--root .] [--format json|markdown] [--out file]");
    println!("  unsafe-review candidate witness-plan [--root .] <candidate-id> [--out file]");
    println!();
    println!("What manual candidates are:");
    println!(
        "- Manual candidates are externally discovered advisory unsafe-review artifacts supplied by a reviewer."
    );
    println!(
        "- They use schema_version `manual-candidate/v1` and preserve source `manual`, manual_candidate `true`, and analyzer_discovered `false`."
    );
    println!(
        "- They can carry a title, file:line location, operation family, unsafe operation, invariant, safe caller route, evidence references, optional fix/test/do-not-touch guidance, and a trust boundary."
    );
    println!();
    println!("Commands:");
    println!(
        "- new emits a schema-correct manual-candidate skeleton for one stable-byte class with TODO placeholder text in free-text fields; cross-field consistency (class, proof mode, fix boundary, PR aperture) is pre-filled so only authoring content remains."
    );
    println!(
        "- new accepts --class with one of: stable-byte-source-getter-reentry, stable-byte-source-rab-async, stable-byte-source-sab-race, stable-byte-source-helper-dependent, stable-byte-source-pathlike-live-view, stable-byte-source-native-ffi-read."
    );
    println!(
        "- import reads a manual candidate JSON file, validates it, and writes a canonical artifact."
    );
    println!(
        "- lint validates a manual candidate file with the same schema and cross-field checks as import, without importing or writing anything, and also flags remaining TODO placeholder markers; it reports the first schema error plus all TODO markers."
    );
    println!(
        "- lint exits 0 with `candidate lint: ok` when clean and exits 2 listing the problems otherwise."
    );
    println!(
        "- list reports imported manual candidates from .unsafe-review/candidates without adding them to ReviewCard-only outputs."
    );
    println!(
        "- witness-plan renders the candidate's advisory witness-plan projection by candidate ID."
    );
    println!();
    println!("Authoring flow:");
    println!(
        "  unsafe-review candidate new --class stable-byte-source-getter-reentry > draft.json"
    );
    println!("  # edit draft.json and replace every TODO placeholder");
    println!("  unsafe-review candidate lint draft.json");
    println!(
        "  unsafe-review candidate import draft.json --out .unsafe-review/candidates/<id>.json"
    );
    println!();
    println!("After import:");
    println!(
        "- explain and context can load the manual candidate by ID when no analyzer ReviewCard has that ID."
    );
    println!(
        "- first-pr writes a separate manual-candidates.json handoff with optional guidance fields; cards.json, SARIF, comment-plan, LSP, repair-queue, and policy-report artifacts stay ReviewCard-only."
    );
    println!(
        "- receipts may audit against manual candidate IDs as external evidence for that manual target, not as imported ReviewCard witness evidence."
    );
    println!();
    println!("Trust boundary:");
    println!(
        "- Manual candidates are not analyzer-discovered findings, not proof of memory safety, not UB-free status, not Miri-clean status, not a site-execution claim unless a matching witness receipt says so, and not policy gating."
    );
    println!(
        "- candidate new and candidate lint are authoring aids only: manual candidates remain manual/advisory with source `manual`, manual_candidate `true`, and analyzer_discovered `false`; a passing lint is not analyzer discovery, not witness execution, and not proof."
    );
    println!(
        "- unsafe-review does not execute witnesses, post comments, edit source, run an agent, or enforce blocking policy by default."
    );
}

#[cfg(test)]
mod tests {
    use super::{
        RepoScanScopeMetadata, check_unresolved_diff_scope, ensure_readable_diff,
        ensure_review_root, git_ref_error, render_repo_scan_incomplete_status,
        render_repo_scan_status, repo_status_operator_json, resolve_diff_path, review_root_error,
        shell_path_arg, writable_status, yes_no,
    };
    use std::collections::BTreeMap;
    use std::io;
    use std::path::{Path, PathBuf};
    use unsafe_review_core::{
        AnalysisIdentity, AnalysisMode, AnalyzeOutput, DiscoveryOptions, PerFileScanStats,
        PolicyMode, RepoScanPhase, RepoScanStatus, RepoStopReason, Scope, api::Summary,
    };

    fn test_scan_scope() -> RepoScanScopeMetadata {
        RepoScanScopeMetadata::new(Path::new("/tmp/repo"), &DiscoveryOptions::repo_defaults())
    }

    #[test]
    fn ensure_review_root_accepts_a_directory() -> Result<(), String> {
        ensure_review_root(Path::new("."))
    }

    fn diff_scope_output(
        changed_rust: usize,
        resolved: &[&str],
        unresolved: &[&str],
    ) -> AnalyzeOutput {
        diff_scope_output_with_rejected(changed_rust, resolved, unresolved, &[])
    }

    fn diff_scope_output_with_rejected(
        changed_rust: usize,
        resolved: &[&str],
        unresolved: &[&str],
        rejected: &[&str],
    ) -> AnalyzeOutput {
        AnalyzeOutput {
            analysis_identity: AnalysisIdentity::new("diff"),
            schema_version: "0.1".to_string(),
            tool: "unsafe-review".to_string(),
            root: PathBuf::from("/tmp/foreign-repo"),
            scope: Scope::Diff,
            mode: AnalysisMode::Draft,
            policy: PolicyMode::Advisory,
            summary: Summary {
                changed_rust_files: changed_rust,
                ..Default::default()
            },
            cards: Vec::new(),
            diff_scoped_files: resolved.iter().map(PathBuf::from).collect(),
            unresolved_diff_files: unresolved.iter().map(PathBuf::from).collect(),
            rejected_diff_files: rejected.iter().map(PathBuf::from).collect(),
            coverage_snapshot: BTreeMap::new(),
        }
    }

    #[test]
    fn unresolved_scope_is_clean_when_everything_resolves() -> Result<(), String> {
        let output = diff_scope_output(2, &["src/a.rs", "src/b.rs"], &[]);
        assert_eq!(check_unresolved_diff_scope(&output)?, None);
        Ok(())
    }

    #[test]
    fn unresolved_scope_fails_closed_when_nothing_resolves() {
        let output = diff_scope_output(2, &[], &["src/a.rs", "src/b.rs"]);
        let err = check_unresolved_diff_scope(&output)
            .err()
            .unwrap_or_default();
        assert!(err.contains("--root /tmp/foreign-repo"), "{err}");
        assert!(err.contains("refusing to emit an empty review"), "{err}");
        assert!(err.contains("src/a.rs"), "{err}");
        assert!(err.contains("PR head checkout"), "{err}");
    }

    #[test]
    fn unresolved_scope_warns_but_proceeds_on_partial_resolution() -> Result<(), String> {
        let output = diff_scope_output(3, &["src/a.rs", "src/b.rs"], &["src/c.rs"]);
        let warning = check_unresolved_diff_scope(&output)?
            .ok_or_else(|| "partial scope must warn".to_string())?;
        assert!(warning.contains("1/3"), "{warning}");
        assert!(warning.contains("src/c.rs"), "{warning}");
        assert!(warning.contains("were not scanned"), "{warning}");
        Ok(())
    }

    #[test]
    fn unresolved_scope_keeps_hostile_exit_zero_with_a_warning() -> Result<(), String> {
        // Traversal-only scope: nothing innocent is missing, so the #1883
        // exit-0 contract holds, but the refusal must still be loud.
        let output = diff_scope_output_with_rejected(1, &[], &[], &["../../../../etc/passwd.rs"]);
        let warning = check_unresolved_diff_scope(&output)?
            .ok_or_else(|| "hostile refusal must warn".to_string())?;
        assert!(warning.contains("refused hostile"), "{warning}");
        assert!(warning.contains("passwd.rs"), "{warning}");
        Ok(())
    }

    #[test]
    fn ensure_review_root_rejects_a_missing_root_by_name() -> Result<(), String> {
        let Err(err) = ensure_review_root(Path::new("definitely-not-here-9a1f")) else {
            return Err("a missing root must not scan".to_string());
        };
        assert!(
            err.contains("--root definitely-not-here-9a1f does not exist"),
            "{err}"
        );
        assert!(err.contains("Pass --root <dir>"), "{err}");
        Ok(())
    }

    #[test]
    fn ensure_review_root_rejects_a_file_root_instead_of_reporting_a_clean_scan()
    -> Result<(), String> {
        // A file root walks to zero Rust files, which would otherwise render as
        // `cards: 0` — a clean review the user never ran.
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        assert!(file.is_file(), "test needs an existing file path");
        let Err(err) = ensure_review_root(&file) else {
            return Err("a file root must not scan".to_string());
        };
        assert!(err.contains("is a file, not a directory"), "{err}");
        assert!(err.contains("Pass --root <dir>"), "{err}");
        Ok(())
    }

    #[test]
    fn review_root_error_separates_unreadable_from_missing() {
        // `Path::exists` reports a permission failure as "not there"; the user
        // needs to know the path could not be read at all.
        let unreadable = review_root_error(
            Path::new("/srv/restricted"),
            &Err(io::Error::from(io::ErrorKind::PermissionDenied)),
            false,
        );
        assert!(unreadable.contains("cannot be read"), "{unreadable}");
        assert!(!unreadable.contains("does not exist"), "{unreadable}");

        let missing = review_root_error(Path::new("/srv/gone"), &Ok(false), false);
        assert!(missing.contains("does not exist"), "{missing}");

        let file = review_root_error(Path::new("/srv/lib.rs"), &Ok(true), true);
        assert!(file.contains("is a file, not a directory"), "{file}");

        let other = review_root_error(Path::new("/srv/sock"), &Ok(true), false);
        assert!(other.contains("is not a directory"), "{other}");
        assert!(!other.contains("is a file"), "{other}");

        for message in [unreadable, missing, file, other] {
            assert!(message.contains("Pass --root <dir>"), "{message}");
        }
    }

    #[test]
    fn git_ref_error_names_an_unresolvable_ref() {
        let err = git_ref_error(
            Path::new("."),
            "origin/nope",
            "fatal: ambiguous argument 'origin/nope...HEAD': unknown revision",
        );
        assert!(
            err.contains("base ref 'origin/nope' could not be resolved by git"),
            "{err}"
        );
        assert!(err.contains("--diff <file>"), "{err}");
    }

    /// A git failure we do not specifically classify still keeps git's own text —
    /// it is the only description of the problem we have — but must not end there.
    /// Drift-lock: restore the bare `git diff failed: {stderr}` fallback → RED.
    #[test]
    fn git_ref_error_fallback_keeps_git_text_and_adds_a_way_out() {
        let err = git_ref_error(
            Path::new("."),
            "origin/main",
            "fatal: detected dubious ownership in repository at '/repo'",
        );
        assert!(err.contains("detected dubious ownership"), "{err}");
        assert!(err.contains("--base 'origin/main'"), "{err}");
        assert!(err.contains("--diff <file>"), "{err}");
    }

    #[test]
    fn git_ref_error_adds_recovery_for_shallow_merge_failures() {
        let err = git_ref_error(
            Path::new("/workspace/project"),
            "origin/main",
            "fatal: no merge base",
        );
        assert!(err.contains("no merge base"), "{err}");
        assert!(err.contains("git fetch --unshallow origin"), "{err}");
        assert!(err.contains("unsafe-review pr --root"), "{err}");
    }

    #[test]
    fn ensure_readable_diff_accepts_an_existing_file() -> Result<(), String> {
        let root = Path::new(".");
        let existing = Path::new("Cargo.toml");
        ensure_readable_diff(existing, existing, root)
    }

    #[test]
    fn ensure_readable_diff_notes_root_resolution_only_when_it_happened()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = Path::new("/workspace/project");
        let requested = Path::new("missing.diff");
        let resolved = root.join(requested);

        let relative = match ensure_readable_diff(requested, &resolved, root) {
            Err(message) => message,
            Ok(()) => return Err("a missing diff file must be rejected".into()),
        };
        assert!(relative.contains("resolved against --root"), "{relative}");

        // An absolute path was not resolved against --root, so explaining the
        // resolution would describe something that did not happen.
        let absolute = Path::new("/tmp/missing.diff");
        let untouched = match ensure_readable_diff(absolute, absolute, root) {
            Err(message) => message,
            Ok(()) => return Err("a missing diff file must be rejected".into()),
        };
        assert!(
            !untouched.contains("resolved against --root"),
            "{untouched}"
        );
        Ok(())
    }

    #[test]
    fn git_ref_error_names_a_missing_repository_instead_of_echoing_git_usage() {
        // Outside a work tree git replies with its whole `diff --no-index`
        // usage block; the user needs the condition, not the manual page.
        let git_stderr = "warning: Not a git repository. Use --no-index to compare two paths outside a working tree\nusage: git diff --no-index [<options>] <path> <path>";
        let err = git_ref_error(Path::new("."), "origin/main", git_stderr);
        assert!(
            err.contains("--root is not inside a git repository"),
            "{err}"
        );
        assert!(err.contains("--base 'origin/main'"), "{err}");
        assert!(err.contains("--diff <file>"), "{err}");
        assert!(!err.contains("usage: git diff --no-index"), "{err}");
    }

    /// An unclassified git failure must keep git's own text — we cannot describe a
    /// condition we did not recognize, and paraphrasing would lose the only
    /// diagnosis available.
    ///
    /// This originally asserted byte-equality with a bare `git diff failed: {stderr}`.
    /// The guarantee it exists to protect is the *preservation* of git's text, not the
    /// absence of anything after it, so it now asserts preservation directly and
    /// leaves room for the escape hatches (which are the same whatever git said).
    #[test]
    fn git_ref_error_preserves_unclassified_git_failures() {
        let err = git_ref_error(
            Path::new("."),
            "origin/main",
            "fatal: something else entirely",
        );
        assert!(
            err.contains("fatal: something else entirely"),
            "git's own text is the only diagnosis for an unclassified failure: {err}"
        );
        assert!(
            err.starts_with("git diff failed"),
            "the message must still lead with the failure, not the remedy: {err}"
        );
    }

    #[test]
    fn shell_path_arg_only_rewrites_backslashes_on_windows() {
        let formatted = shell_path_arg(Path::new(r"dir\name"));
        if cfg!(windows) {
            assert_eq!(formatted, "\"dir/name\"");
        } else {
            assert_eq!(formatted, "\"dir\\name\"");
        }
    }

    #[test]
    fn incomplete_status_labels_timeout_distinctly_from_error() -> Result<(), String> {
        let scope = test_scan_scope();

        // The shared record_incomplete path serves timeout AND non-timeout
        // (analysis/write) errors. The stop_reason must be accurate for each.
        let timeout_json = render_repo_scan_incomplete_status(
            None,
            "repo scan timed out after 1s",
            None,
            &scope,
            RepoStopReason::Timeout,
        )?;
        let timeout: serde_json::Value = serde_json::from_str(&timeout_json)
            .map_err(|err| format!("parse timeout status failed: {err}"))?;
        assert_eq!(timeout["phase"], "failed");
        assert_eq!(timeout["partial"], true);
        assert_eq!(timeout["stop_reason"], "timeout");
        assert_eq!(
            timeout["operator"]["downstream_consumable"], false,
            "a timed-out scan is not downstream-consumable"
        );

        let error_json = render_repo_scan_incomplete_status(
            None,
            "rename partial repo report failed: is a directory",
            None,
            &scope,
            RepoStopReason::Error,
        )?;
        let error: serde_json::Value = serde_json::from_str(&error_json)
            .map_err(|err| format!("parse error status failed: {err}"))?;
        assert_eq!(error["phase"], "failed");
        assert_eq!(error["partial"], true);
        assert_eq!(
            error["stop_reason"], "error",
            "a non-timeout incomplete scan must not be mislabeled as a timeout"
        );
        assert_eq!(
            error["operator"]["downstream_consumable"], false,
            "a failed scan is not downstream-consumable"
        );

        Ok(())
    }

    #[test]
    fn resolve_diff_path_joins_relative_path_to_root() {
        let root = Path::new("/workspace/project");
        let diff = Path::new("fixtures/example.diff");

        let resolved = resolve_diff_path(root, diff);

        assert_eq!(
            resolved,
            PathBuf::from("/workspace/project/fixtures/example.diff")
        );
    }

    #[test]
    fn resolve_diff_path_preserves_absolute_paths() {
        let root = Path::new("/workspace/project");
        let diff = Path::new("/tmp/patch.diff");

        let resolved = resolve_diff_path(root, diff);

        assert_eq!(resolved, PathBuf::from("/tmp/patch.diff"));
    }

    #[test]
    fn yes_no_and_writable_status_report_expected_labels() {
        assert_eq!(yes_no(true), "yes");
        assert_eq!(yes_no(false), "no");
        assert_eq!(writable_status(true), "writable");
        assert_eq!(writable_status(false), "not writable");
    }

    /// Bug A regression: `repo_status_operator_json` for the "capped" state must
    /// use card-level wording (all files scanned, card list truncated) rather than
    /// file-level truncation wording.  The cap value must appear in the limitation.
    #[test]
    fn capped_operator_json_uses_card_level_wording() {
        let op = repo_status_operator_json("capped", None, Some(3));
        let limitation = op["partial_report_limitation"].as_str().unwrap_or("");
        assert!(
            limitation.contains("All files scanned"),
            "capped limitation must say all files were scanned (not file-level truncation): {limitation}"
        );
        assert!(
            limitation.contains("card list truncated"),
            "capped limitation must say card list was truncated: {limitation}"
        );
        assert!(
            limitation.contains("cap=3") || limitation.contains("3"),
            "capped limitation must include the cap value: {limitation}"
        );
        assert!(
            !limitation.contains("Completed-file snapshot only"),
            "capped limitation must not use file-level snapshot wording: {limitation}"
        );
        // downstream_consumable must remain true for capped scans.
        assert_eq!(
            op["downstream_consumable"], true,
            "capped scan must remain downstream-consumable"
        );
    }

    /// Bug A regression: a capped-success status (stop_reason=MaxCards) must not be
    /// treated as a timeout by `render_repo_scan_status`, even if the timeout clock
    /// has elapsed.  This covers the `timed_out()` guard on the MaxCards terminal state.
    ///
    /// We verify via the rendered JSON that a MaxCards status produces
    /// state="capped" (not "failed") and stop_reason="max_cards" (not "timeout").
    #[test]
    fn capped_status_json_is_not_labelled_as_timeout() -> Result<(), String> {
        let scope = test_scan_scope();
        let status = RepoScanStatus {
            schema_version: "repo-scan-status/v1".to_string(),
            phase: RepoScanPhase::Complete,
            elapsed_ms: 5000,
            files_discovered: 10,
            files_scanned: 5,
            cards_found: 1,
            last_path: None,
            completed: false,
            partial: true,
            stop_reason: RepoStopReason::MaxCards,
            cap: Some(1),
            file_timings: None,
            output_bytes: None,
        };
        let rendered = render_repo_scan_status(&status, &scope)?;
        let value: serde_json::Value = serde_json::from_str(&rendered)
            .map_err(|err| format!("parse capped status failed: {err}"))?;
        assert_eq!(
            value["stop_reason"], "max_cards",
            "capped status must carry stop_reason=max_cards, not timeout"
        );
        assert_eq!(
            value["operator"]["state"], "capped",
            "capped status operator state must be 'capped', not 'failed'"
        );
        assert_eq!(
            value["operator"]["downstream_consumable"], true,
            "capped scan must be downstream-consumable"
        );
        let limitation = value["operator"]["partial_report_limitation"]
            .as_str()
            .unwrap_or("");
        assert!(
            limitation.contains("All files scanned"),
            "capped limitation must use card-level wording: {limitation}"
        );
        Ok(())
    }

    /// Verify that `render_repo_scan_status` on a capped status with cap=N embeds
    /// the actual cap value in the operator limitation string.
    #[test]
    fn capped_operator_limitation_embeds_cap_value() -> Result<(), String> {
        let scope = test_scan_scope();
        let status = RepoScanStatus {
            schema_version: "repo-scan-status/v1".to_string(),
            phase: RepoScanPhase::Complete,
            elapsed_ms: 100,
            files_discovered: 4,
            files_scanned: 4,
            cards_found: 7,
            last_path: None,
            completed: false,
            partial: true,
            stop_reason: RepoStopReason::MaxCards,
            cap: Some(7),
            file_timings: Some(Vec::<PerFileScanStats>::new()),
            output_bytes: None,
        };
        let rendered = render_repo_scan_status(&status, &scope)?;
        let value: serde_json::Value = serde_json::from_str(&rendered)
            .map_err(|err| format!("parse capped status failed: {err}"))?;
        let limitation = value["operator"]["partial_report_limitation"]
            .as_str()
            .unwrap_or("");
        assert!(
            limitation.contains("cap=7") || limitation.contains("7"),
            "limitation must embed the cap value 7: {limitation}"
        );
        Ok(())
    }
}
