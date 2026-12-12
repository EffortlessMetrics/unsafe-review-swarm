//! Repository inventory, progress, and recoverable report output.

mod file_list;
mod reporter;
mod status;

use super::{
    FIRST_RUN_TRUST_BOUNDARY, GATE_MANIFEST_ARTIFACT, build_provenance, diff_source,
    enforce_policy, ensure_parent_dir, print_exit_code_footer, render_with_format_and_provenance,
    write_artifact,
};
use crate::command::RepoOptions;
use file_list::repo_list_files;
use reporter::{
    RepoStatusReporter, maybe_exit_for_repo_stub_test, maybe_pause_for_repo_interrupt_test,
    repo_incomplete_error,
};
use status::write_scan_start_stub;
use std::fs;
use std::path::{Path, PathBuf};
use unsafe_review_core::{
    AnalysisMode, AnalyzeInput, DiscoveryOptions, Scope, analyze_with_discovery_and_progress,
    analyze_with_discovery_and_repo_events, render_gate_manifest_repo,
};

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

pub(super) fn run(options: RepoOptions) -> Result<(), crate::RunFailure> {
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
    let result = if report_path.is_some() {
        analyze_with_discovery_and_repo_events(input, options.discovery, |event| {
            reporter.record_event(event)
        })
    } else {
        analyze_with_discovery_and_progress(input, options.discovery, |status| {
            reporter.record_status(status, None)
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

pub(super) fn print_help() {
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
