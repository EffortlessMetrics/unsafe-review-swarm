use crate::command::{
    AgentCommand, AgentTasksOptions, BaselineAddOptions, BaselineCommand, BaselineInitOptions,
    BaselineRefreshOptions, BaselineStatusOptions, CandidateCommand, CandidateImportOptions,
    CandidateLintOptions, CandidateListOptions, CandidateNewOptions, CandidateWitnessPlanOptions,
    CheckOptions, Command, ContextQuery, DiffInput, EnvFeatureSelect, EnvOptions,
    ExternalPrSetupOptions, FirstPrEntrypoint, FirstPrOptions, Format, InitOptions, OutcomeOptions,
    RepoOptions, ScopeOptions, ScopeSelect, SubcommandHelpTarget, WorkOptions,
};
use std::{
    env,
    path::{Path, PathBuf},
};
use unsafe_review_core::{MANUAL_CANDIDATE_STABLE_BYTE_CLASSES, PolicyMode};

const DEFAULT_CANDIDATE_SKELETON_ID: &str = "R4R2-S000-TODO";

mod check_parse;
mod confirm;
mod policy;
mod receipt;

pub(crate) fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut rest = args.into_iter();
    let _binary = rest.next();
    let mut rest = rest.collect::<Vec<_>>();
    if rest.is_empty() {
        return Ok(Command::Help);
    }
    let command = rest.remove(0);
    if matches!(command.as_str(), "--help" | "-h" | "help") {
        return Ok(Command::Help);
    }
    if command == "repo" && (has_help_flag(&rest) || is_exact_help_word(&rest)) {
        return Ok(Command::RepoHelp);
    }
    if command == "candidate"
        && (rest.is_empty()
            || is_candidate_help_word(&rest)
            || (has_help_flag(&rest) && is_known_subcommand(command.as_str(), &rest)))
    {
        return Ok(Command::CandidateHelp);
    }
    if command == "baseline"
        && (rest.is_empty()
            || is_exact_help_word(&rest)
            || (has_help_flag(&rest) && is_known_subcommand(command.as_str(), &rest)))
    {
        return Ok(Command::BaselineHelp);
    }
    if has_help_flag(&rest)
        && is_known_command(command.as_str())
        && is_known_subcommand(command.as_str(), &rest)
    {
        return Ok(subcommand_help_for(&command));
    }
    match command.as_str() {
        "--version" | "-V" => Ok(Command::Version),
        "support" => parse_support(rest),
        "doctor" => parse_doctor(rest),
        "init" => parse_init(rest).map(Command::Init),
        "check" => parse_check(rest).map(Command::Check),
        "first-pr" | "review" => parse_first_pr(rest).map(Command::FirstPr),
        "pr-setup" => parse_pr_setup(rest).map(Command::PrSetup),
        "pr" => {
            let auto_detect = !has_explicit_pr_input(&rest);
            parse_first_pr(rest).map(|mut options| {
                // `pr` runs the same advisory bundle as `first-pr`; execute
                // auto-detects the git root and base ref when the user did not
                // supply explicit --root/--base/--diff arguments.
                options.entrypoint = FirstPrEntrypoint::Pr;
                options.auto_detect = auto_detect;
                Command::FirstPr(options)
            })
        }
        "repo" => parse_repo(rest).map(Command::Repo),
        "scope" => parse_scope(rest).map(Command::Scope),
        "work" => parse_work(rest).map(Command::Work),
        "agent" => parse_agent(rest).map(Command::Agent),
        "environment" => parse_environment(rest).map(Command::Environment),
        "pilot" => parse_check(rest).map(|mut options| {
            options.max_cards = Some(options.max_cards.unwrap_or(5));
            Command::Pilot(options)
        }),
        "badges" => parse_badges(rest),
        "explain" => parse_explain(rest),
        "context" => parse_context(rest),
        "candidate" => parse_candidate(rest).map(Command::Candidate),
        "baseline" => parse_baseline(rest).map(Command::Baseline),
        "confirm" => confirm::parse_confirm(rest).map(Command::Confirm),
        "outcome" => parse_outcome(rest).map(Command::Outcome),
        "policy" => policy::parse_policy_command(rest),
        "receipt" => receipt::parse_receipt(rest),
        "receipt-template" => receipt::parse_receipt_template(rest).map(Command::ReceiptTemplate),
        "lsp" => Ok(Command::Lsp),
        other => Err(format!(
            "unknown command `{other}`. Run `unsafe-review --help`."
        )),
    }
}

fn is_known_command(command: &str) -> bool {
    matches!(
        command,
        "--version"
            | "-V"
            | "support"
            | "doctor"
            | "init"
            | "check"
            | "first-pr"
            | "review"
            | "pr-setup"
            | "pr"
            | "repo"
            | "scope"
            | "work"
            | "agent"
            | "environment"
            | "pilot"
            | "badges"
            | "explain"
            | "context"
            | "candidate"
            | "baseline"
            | "confirm"
            | "outcome"
            | "policy"
            | "receipt"
            | "receipt-template"
            | "lsp"
    )
}

/// Commands with a fixed subcommand vocabulary only take the `--help`
/// shortcut when the requested subcommand is known (or absent, or the bare
/// `help` word). An unknown subcommand keeps failing as a usage error even
/// with `--help`; `--help` excuses flag errors, not a wrong subcommand.
/// Leaf commands take opaque positionals (card ids, paths), so they are not
/// gated here.
fn is_known_subcommand(command: &str, args: &[String]) -> bool {
    let Some(positional) = args
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .map(String::as_str)
    else {
        return true;
    };
    if positional == "help" {
        return true;
    }
    match command {
        "receipt" => matches!(
            positional,
            "import-miri"
                | "import-careful"
                | "import-cargo-careful"
                | "import-sanitizer"
                | "import-concurrency"
                | "import-proof"
                | "template"
                | "validate"
                | "audit"
        ),
        "candidate" => matches!(
            positional,
            "new" | "import" | "lint" | "list" | "witness-plan"
        ),
        "baseline" => matches!(positional, "init" | "add" | "status" | "refresh"),
        "policy" => matches!(positional, "report"),
        _ => true,
    }
}

fn has_explicit_pr_input(args: &[String]) -> bool {
    args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--root" | "--base" | "--base-sha" | "--head-sha" | "--diff"
        ) || arg.starts_with("--root=")
            || arg.starts_with("--base=")
            || arg.starts_with("--base-sha=")
            || arg.starts_with("--head-sha=")
            || arg.starts_with("--diff=")
    })
}

fn parse_candidate(args: Vec<String>) -> Result<CandidateCommand, String> {
    let mut rest = args.into_iter();
    let Some(subcommand) = rest.next() else {
        return Err("missing candidate subcommand".to_string());
    };
    let rest = rest.collect::<Vec<_>>();
    match subcommand.as_str() {
        "new" => parse_candidate_new(rest).map(CandidateCommand::New),
        "import" => parse_candidate_import(rest).map(CandidateCommand::Import),
        "lint" => parse_candidate_lint(rest).map(CandidateCommand::Lint),
        "list" => parse_candidate_list(rest).map(CandidateCommand::List),
        "witness-plan" => parse_candidate_witness_plan(rest).map(CandidateCommand::WitnessPlan),
        other => Err(format!("unknown candidate subcommand `{other}`")),
    }
}

fn parse_candidate_new(args: Vec<String>) -> Result<CandidateNewOptions, String> {
    let mut class: Option<String> = None;
    let mut id = DEFAULT_CANDIDATE_SKELETON_ID.to_string();
    let mut out = None;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--class" => {
                idx += 1;
                class = Some(value(&args, idx, "--class")?.to_string());
            }
            arg if arg.starts_with("--class=") => {
                class = Some(inline_value(arg, "--class")?.to_string());
            }
            "--id" => {
                idx += 1;
                id = value(&args, idx, "--id")?.to_string();
            }
            arg if arg.starts_with("--id=") => {
                id = inline_value(arg, "--id")?.to_string();
            }
            "--out" => {
                idx += 1;
                out = Some(parse_path_value(&args, idx, "--out")?);
            }
            arg if arg.starts_with("--out=") => {
                out = Some(parse_inline_path_value(arg, "--out")?);
            }
            other => return Err(format!("unknown candidate new argument `{other}`")),
        }
        idx += 1;
    }
    let class = class.ok_or_else(|| {
        format!(
            "missing --class; valid stable-byte classes: {}",
            MANUAL_CANDIDATE_STABLE_BYTE_CLASSES.join(", ")
        )
    })?;
    if !MANUAL_CANDIDATE_STABLE_BYTE_CLASSES.contains(&class.as_str()) {
        return Err(format!(
            "unknown stable-byte class `{class}`; valid classes: {}",
            MANUAL_CANDIDATE_STABLE_BYTE_CLASSES.join(", ")
        ));
    }
    Ok(CandidateNewOptions { class, id, out })
}

fn parse_candidate_lint(args: Vec<String>) -> Result<CandidateLintOptions, String> {
    let mut input: Option<PathBuf> = None;
    for arg in &args {
        match arg.as_str() {
            value if value.starts_with('-') => {
                return Err(format!("unknown candidate lint argument `{value}`"));
            }
            value => {
                set_single_path(&mut input, value, "manual candidate input")?;
            }
        }
    }
    Ok(CandidateLintOptions {
        input: input.ok_or_else(|| "missing manual candidate input".to_string())?,
    })
}

fn parse_candidate_import(args: Vec<String>) -> Result<CandidateImportOptions, String> {
    let mut input: Option<PathBuf> = None;
    let mut out = None;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--out" => {
                idx += 1;
                out = Some(parse_path_value(&args, idx, "--out")?);
            }
            arg if arg.starts_with("--out=") => {
                out = Some(parse_inline_path_value(arg, "--out")?);
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown candidate import argument `{value}`"));
            }
            value => {
                set_single_path(&mut input, value, "manual candidate input")?;
            }
        }
        idx += 1;
    }
    Ok(CandidateImportOptions {
        input: input.ok_or_else(|| "missing manual candidate input".to_string())?,
        out,
    })
}

fn parse_candidate_list(args: Vec<String>) -> Result<CandidateListOptions, String> {
    let mut root = PathBuf::from(".");
    let mut format = Format::Markdown;
    let mut out = None;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                root = parse_inline_path_value(arg, "--root")?;
            }
            "--format" => {
                idx += 1;
                format = json_or_markdown_format(
                    parse_format(value(&args, idx, "--format")?)?,
                    "candidate list",
                )?;
            }
            arg if arg.starts_with("--format=") => {
                format = json_or_markdown_format(
                    parse_format(inline_value(arg, "--format")?)?,
                    "candidate list",
                )?;
            }
            "--out" => {
                idx += 1;
                out = Some(parse_path_value(&args, idx, "--out")?);
            }
            arg if arg.starts_with("--out=") => {
                out = Some(parse_inline_path_value(arg, "--out")?);
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown candidate list argument `{value}`"));
            }
            value => return Err(format!("unexpected candidate list argument `{value}`")),
        }
        idx += 1;
    }
    Ok(CandidateListOptions { root, format, out })
}

fn parse_candidate_witness_plan(args: Vec<String>) -> Result<CandidateWitnessPlanOptions, String> {
    let mut root = PathBuf::from(".");
    let mut id: Option<String> = None;
    let mut out = None;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                root = parse_inline_path_value(arg, "--root")?;
            }
            "--out" => {
                idx += 1;
                out = Some(parse_path_value(&args, idx, "--out")?);
            }
            arg if arg.starts_with("--out=") => {
                out = Some(parse_inline_path_value(arg, "--out")?);
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown candidate witness-plan argument `{value}`"));
            }
            value => set_card_id(&mut id, value)?,
        }
        idx += 1;
    }
    Ok(CandidateWitnessPlanOptions {
        root,
        id: id.ok_or_else(|| "missing manual candidate id".to_string())?,
        out,
    })
}

fn parse_baseline(args: Vec<String>) -> Result<BaselineCommand, String> {
    let mut rest = args.into_iter();
    let Some(subcommand) = rest.next() else {
        return Ok(BaselineCommand::Help);
    };
    let rest = rest.collect::<Vec<_>>();
    match subcommand.as_str() {
        "init" => parse_baseline_init(rest).map(BaselineCommand::Init),
        "add" => parse_baseline_add(rest).map(BaselineCommand::Add),
        "status" => parse_baseline_status(rest).map(BaselineCommand::Status),
        "refresh" => parse_baseline_refresh(rest).map(BaselineCommand::Refresh),
        other => Err(format!("unknown baseline subcommand `{other}`")),
    }
}

fn parse_init(args: Vec<String>) -> Result<InitOptions, String> {
    let mut options = InitOptions::default();
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                options.root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                options.root = parse_inline_path_value(arg, "--root")?;
            }
            "--out" => {
                idx += 1;
                options.out = Some(parse_path_value(&args, idx, "--out")?);
            }
            arg if arg.starts_with("--out=") => {
                options.out = Some(parse_inline_path_value(arg, "--out")?);
            }
            "--json" => options.format = Format::Json,
            "--format" => {
                idx += 1;
                options.format =
                    human_or_json_format(parse_format(value(&args, idx, "--format")?)?, "init")?;
            }
            arg if arg.starts_with("--format=") => {
                options.format =
                    human_or_json_format(parse_format(inline_value(arg, "--format")?)?, "init")?;
            }
            other => return Err(format!("unknown init argument `{other}`")),
        }
        idx += 1;
    }
    Ok(options)
}

fn parse_baseline_status(args: Vec<String>) -> Result<BaselineStatusOptions, String> {
    let mut options = BaselineStatusOptions::default();
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                options.root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                options.root = parse_inline_path_value(arg, "--root")?;
            }
            "--format" => {
                idx += 1;
                options.format = human_or_json_format(
                    parse_format(value(&args, idx, "--format")?)?,
                    "baseline status",
                )?;
            }
            arg if arg.starts_with("--format=") => {
                options.format = human_or_json_format(
                    parse_format(inline_value(arg, "--format")?)?,
                    "baseline status",
                )?;
            }
            "--json" => options.format = Format::Json,
            other => return Err(format!("unknown baseline status argument `{other}`")),
        }
        idx += 1;
    }
    Ok(options)
}

fn parse_baseline_refresh(args: Vec<String>) -> Result<BaselineRefreshOptions, String> {
    let mut options = BaselineRefreshOptions::default();
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                options.root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                options.root = parse_inline_path_value(arg, "--root")?;
            }
            "--dry-run" => options.dry_run = true,
            "--out" => {
                idx += 1;
                options.out = Some(parse_path_value(&args, idx, "--out")?);
            }
            arg if arg.starts_with("--out=") => {
                options.out = Some(parse_inline_path_value(arg, "--out")?);
            }
            other => return Err(format!("unknown baseline refresh argument `{other}`")),
        }
        idx += 1;
    }
    if !options.dry_run {
        return Err(
            "baseline refresh requires --dry-run; there is no apply mode (SPEC-0030 non-goal)"
                .to_string(),
        );
    }
    Ok(options)
}

fn human_or_json_format(format: Format, command_name: &str) -> Result<Format, String> {
    match format {
        Format::Human => Ok(Format::Human),
        Format::Json => Ok(Format::Json),
        other => Err(format!(
            "{command_name} only supports human or json output, got `{}`",
            format_name(&other)
        )),
    }
}

fn parse_baseline_init(args: Vec<String>) -> Result<BaselineInitOptions, String> {
    let mut options = BaselineInitOptions::default();
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                options.root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                options.root = parse_inline_path_value(arg, "--root")?;
            }
            "--out" => {
                idx += 1;
                options.out = Some(parse_path_value(&args, idx, "--out")?);
            }
            arg if arg.starts_with("--out=") => {
                options.out = Some(parse_inline_path_value(arg, "--out")?);
            }
            "--review-after" => {
                idx += 1;
                options.review_after = Some(parse_iso_date_value(&args, idx, "--review-after")?);
            }
            arg if arg.starts_with("--review-after=") => {
                options.review_after = Some(parse_inline_iso_date_value(arg, "--review-after")?);
            }
            "--dry-run" => options.dry_run = true,
            "--json" => options.format = Format::Json,
            "--format" => {
                idx += 1;
                options.format = human_or_json_format(
                    parse_format(value(&args, idx, "--format")?)?,
                    "baseline init",
                )?;
            }
            arg if arg.starts_with("--format=") => {
                options.format = human_or_json_format(
                    parse_format(inline_value(arg, "--format")?)?,
                    "baseline init",
                )?;
            }
            other => return Err(format!("unknown baseline init argument `{other}`")),
        }
        idx += 1;
    }
    Ok(options)
}

fn parse_baseline_add(args: Vec<String>) -> Result<BaselineAddOptions, String> {
    let mut root = PathBuf::from(".");
    let mut card_id: Option<String> = None;
    let mut owner: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut evidence: Option<String> = None;
    let mut review_after: Option<String> = None;
    let mut out: Option<PathBuf> = None;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                root = parse_inline_path_value(arg, "--root")?;
            }
            "--card-id" => {
                idx += 1;
                card_id = Some(value(&args, idx, "--card-id")?.to_string());
            }
            arg if arg.starts_with("--card-id=") => {
                card_id = Some(inline_value(arg, "--card-id")?.to_string());
            }
            "--owner" => {
                idx += 1;
                owner = Some(value(&args, idx, "--owner")?.to_string());
            }
            arg if arg.starts_with("--owner=") => {
                owner = Some(inline_value(arg, "--owner")?.to_string());
            }
            "--reason" => {
                idx += 1;
                reason = Some(value(&args, idx, "--reason")?.to_string());
            }
            arg if arg.starts_with("--reason=") => {
                reason = Some(inline_value(arg, "--reason")?.to_string());
            }
            "--evidence" => {
                idx += 1;
                evidence = Some(value(&args, idx, "--evidence")?.to_string());
            }
            arg if arg.starts_with("--evidence=") => {
                evidence = Some(inline_value(arg, "--evidence")?.to_string());
            }
            "--review-after" => {
                idx += 1;
                review_after = Some(parse_iso_date_value(&args, idx, "--review-after")?);
            }
            arg if arg.starts_with("--review-after=") => {
                review_after = Some(parse_inline_iso_date_value(arg, "--review-after")?);
            }
            "--out" => {
                idx += 1;
                out = Some(parse_path_value(&args, idx, "--out")?);
            }
            arg if arg.starts_with("--out=") => {
                out = Some(parse_inline_path_value(arg, "--out")?);
            }
            other => return Err(format!("unknown baseline add argument `{other}`")),
        }
        idx += 1;
    }
    Ok(BaselineAddOptions {
        root,
        card_id: card_id.ok_or("missing --card-id")?,
        owner: owner.ok_or("missing --owner")?,
        reason: reason.ok_or("missing --reason")?,
        evidence: evidence.ok_or("missing --evidence")?,
        review_after,
        out,
    })
}

fn parse_iso_date_value(args: &[String], idx: usize, flag: &str) -> Result<String, String> {
    let raw = value(args, idx, flag)?;
    validate_iso_date(raw, flag)?;
    Ok(raw.to_string())
}

fn parse_inline_iso_date_value(arg: &str, flag: &str) -> Result<String, String> {
    let raw = inline_value(arg, flag)?;
    validate_iso_date(raw, flag)?;
    Ok(raw.to_string())
}

fn validate_iso_date(raw: &str, flag: &str) -> Result<(), String> {
    let bytes = raw.as_bytes();
    if bytes.len() == 10
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        Ok(())
    } else {
        Err(format!("{flag} must be a YYYY-MM-DD date, got `{raw}`"))
    }
}

fn subcommand_help_for(command: &str) -> Command {
    let target = match command {
        "check" => SubcommandHelpTarget::Check,
        "first-pr" | "review" | "pr" => SubcommandHelpTarget::FirstPr,
        "pilot" => SubcommandHelpTarget::Pilot,
        "explain" => SubcommandHelpTarget::Explain,
        "context" => SubcommandHelpTarget::Context,
        "confirm" => SubcommandHelpTarget::Confirm,
        "receipt" | "receipt-template" => SubcommandHelpTarget::Receipt,
        "outcome" => SubcommandHelpTarget::Outcome,
        "policy" => SubcommandHelpTarget::Policy,
        "init" => SubcommandHelpTarget::Init,
        "pr-setup" => SubcommandHelpTarget::PrSetup,
        "doctor" => SubcommandHelpTarget::Doctor,
        "scope" => SubcommandHelpTarget::Scope,
        "work" => SubcommandHelpTarget::Work,
        "agent" => SubcommandHelpTarget::Agent,
        "environment" => SubcommandHelpTarget::Environment,
        "badges" => SubcommandHelpTarget::Badges,
        "lsp" => SubcommandHelpTarget::Lsp,
        "support" => SubcommandHelpTarget::Support,
        _ => return Command::Help,
    };
    Command::SubcommandHelp(target)
}

fn parse_pr_setup(args: Vec<String>) -> Result<ExternalPrSetupOptions, String> {
    let mut repo = None;
    let mut number = None;
    let mut root = PathBuf::from(".");
    let mut saw_root = false;
    let mut base_ref = None;
    let mut base_sha = None;
    let mut head_sha = None;
    let mut out_dir = PathBuf::from("target/unsafe-review");
    let mut saw_out_dir = false;
    let mut diff_out = PathBuf::from("target/unsafe-review/external-pr.diff");
    let mut saw_diff_out = false;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--repo" => {
                idx += 1;
                set_once(
                    &mut repo,
                    "--repo",
                    parse_github_repo(value(&args, idx, "--repo")?)?,
                )?;
            }
            arg if arg.starts_with("--repo=") => {
                set_once(
                    &mut repo,
                    "--repo",
                    parse_github_repo(inline_value(arg, "--repo")?)?,
                )?;
            }
            "--number" => {
                idx += 1;
                set_once(
                    &mut number,
                    "--number",
                    parse_pr_number(value(&args, idx, "--number")?)?,
                )?;
            }
            arg if arg.starts_with("--number=") => {
                set_once(
                    &mut number,
                    "--number",
                    parse_pr_number(inline_value(arg, "--number")?)?,
                )?;
            }
            "--root" => {
                idx += 1;
                set_path_once(
                    &mut root,
                    &mut saw_root,
                    "--root",
                    parse_path_value(&args, idx, "--root")?,
                )?;
            }
            arg if arg.starts_with("--root=") => {
                set_path_once(
                    &mut root,
                    &mut saw_root,
                    "--root",
                    parse_inline_path_value(arg, "--root")?,
                )?;
            }
            "--base-ref" => {
                idx += 1;
                set_once(
                    &mut base_ref,
                    "--base-ref",
                    parse_git_ref_token(value(&args, idx, "--base-ref")?)?,
                )?;
            }
            arg if arg.starts_with("--base-ref=") => {
                set_once(
                    &mut base_ref,
                    "--base-ref",
                    parse_git_ref_token(inline_value_allow_empty(arg, "--base-ref")?)?,
                )?;
            }
            "--base-sha" => {
                idx += 1;
                set_once(
                    &mut base_sha,
                    "--base-sha",
                    parse_commit_sha(value(&args, idx, "--base-sha")?, "--base-sha")?,
                )?;
            }
            arg if arg.starts_with("--base-sha=") => {
                set_once(
                    &mut base_sha,
                    "--base-sha",
                    parse_commit_sha(inline_value(arg, "--base-sha")?, "--base-sha")?,
                )?;
            }
            "--head-sha" => {
                idx += 1;
                set_once(
                    &mut head_sha,
                    "--head-sha",
                    parse_commit_sha(value(&args, idx, "--head-sha")?, "--head-sha")?,
                )?;
            }
            arg if arg.starts_with("--head-sha=") => {
                set_once(
                    &mut head_sha,
                    "--head-sha",
                    parse_commit_sha(inline_value(arg, "--head-sha")?, "--head-sha")?,
                )?;
            }
            "--out-dir" => {
                idx += 1;
                set_path_once(
                    &mut out_dir,
                    &mut saw_out_dir,
                    "--out-dir",
                    parse_path_value(&args, idx, "--out-dir")?,
                )?;
            }
            arg if arg.starts_with("--out-dir=") => {
                set_path_once(
                    &mut out_dir,
                    &mut saw_out_dir,
                    "--out-dir",
                    parse_inline_path_value(arg, "--out-dir")?,
                )?;
            }
            "--diff-out" => {
                idx += 1;
                set_path_once(
                    &mut diff_out,
                    &mut saw_diff_out,
                    "--diff-out",
                    parse_path_value(&args, idx, "--diff-out")?,
                )?;
            }
            arg if arg.starts_with("--diff-out=") => {
                set_path_once(
                    &mut diff_out,
                    &mut saw_diff_out,
                    "--diff-out",
                    parse_inline_path_value(arg, "--diff-out")?,
                )?;
            }
            other => return Err(format!("unknown pr-setup argument `{other}`")),
        }
        idx += 1;
    }
    let mut options = ExternalPrSetupOptions {
        repo: repo.ok_or_else(|| "missing --repo".to_string())?,
        number: number.ok_or_else(|| "missing --number".to_string())?,
        root,
        base_ref: base_ref.ok_or_else(|| "missing --base-ref".to_string())?,
        base_sha: base_sha.ok_or_else(|| "missing --base-sha".to_string())?,
        head_sha: head_sha.ok_or_else(|| "missing --head-sha".to_string())?,
        out_dir,
        diff_out,
    };
    reject_control_path(&options.root, "--root")?;
    options.out_dir = absolute_pr_setup_path(&options.out_dir, "--out-dir")?;
    reject_control_path(&options.out_dir, "--out-dir")?;
    options.diff_out = absolute_pr_setup_path(&options.diff_out, "--diff-out")?;
    reject_control_path(&options.diff_out, "--diff-out")?;
    Ok(options)
}

fn set_once<T>(slot: &mut Option<T>, flag: &str, value: T) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("duplicate {flag}"));
    }
    *slot = Some(value);
    Ok(())
}

fn set_path_once(
    slot: &mut PathBuf,
    seen: &mut bool,
    flag: &str,
    value: PathBuf,
) -> Result<(), String> {
    if *seen {
        return Err(format!("duplicate {flag}"));
    }
    *slot = value;
    *seen = true;
    Ok(())
}

fn absolute_pr_setup_path(path: &Path, flag: &str) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    let cwd = env::current_dir()
        .map_err(|err| format!("failed to resolve current directory for {flag}: {err}"))?;
    Ok(cwd.join(path))
}

fn parse_github_repo(raw: &str) -> Result<String, String> {
    let Some((owner, name)) = raw.split_once('/') else {
        return Err("invalid --repo; expected <owner>/<repo>".to_string());
    };
    if owner.is_empty() || name.is_empty() || name.contains('/') {
        return Err("invalid --repo; expected <owner>/<repo>".to_string());
    }
    for part in [owner, name] {
        if !part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        {
            return Err(
                "invalid --repo; use only ASCII letters, digits, `-`, `_`, and `.`".to_string(),
            );
        }
    }
    Ok(raw.to_string())
}

fn parse_pr_number(raw: &str) -> Result<String, String> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("invalid --number; expected a positive integer".to_string());
    }
    let value = raw
        .parse::<u64>()
        .map_err(|_err| "invalid --number; expected a positive integer".to_string())?;
    if value == 0 {
        return Err("invalid --number; expected a positive integer".to_string());
    }
    Ok(raw.to_string())
}

fn parse_git_ref_token(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("invalid --base-ref; value must not be empty".to_string());
    }
    if raw.starts_with('-') {
        return Err("invalid --base-ref; value must not start with `-`".to_string());
    }
    if raw.starts_with('+') {
        return Err("invalid --base-ref; value must not start with `+`".to_string());
    }
    if raw.starts_with('@') {
        return Err("invalid --base-ref; value must not start with `@`".to_string());
    }
    if raw.contains("..") {
        return Err("invalid --base-ref; value must not contain `..`".to_string());
    }
    if !raw.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-' | b'+' | b'@')
    }) {
        return Err(
            "invalid --base-ref; use only ASCII letters, digits, `/`, `.`, `_`, `-`, `+`, or `@`"
                .to_string(),
        );
    }
    Ok(raw.to_string())
}

fn has_help_flag(args: &[String]) -> bool {
    args.iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
}

fn is_exact_help_word(args: &[String]) -> bool {
    matches!(args, [arg] if arg == "help")
}

fn is_candidate_help_word(args: &[String]) -> bool {
    matches!(args, [arg] if arg == "help") || matches!(args, [_subcommand, arg] if arg == "help")
}

fn parse_support(args: Vec<String>) -> Result<Command, String> {
    if let Some(other) = args.first() {
        return Err(format!("unknown support argument `{other}`"));
    }
    Ok(Command::Support)
}

fn parse_doctor(args: Vec<String>) -> Result<Command, String> {
    let mut root = PathBuf::from(".");
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                root = parse_inline_path_value(arg, "--root")?;
            }
            other => return Err(format!("unknown doctor argument `{other}`")),
        }
        idx += 1;
    }
    Ok(Command::Doctor { root })
}

fn parse_scope_format(raw: &str) -> Result<Format, String> {
    match parse_format(raw)? {
        Format::Human => Ok(Format::Human),
        Format::Json => Ok(Format::Json),
        other => Err(format!(
            "unsupported scope format `{}`; scope projects `human` and `json` only",
            format_name(&other)
        )),
    }
}

fn parse_scope(args: Vec<String>) -> Result<ScopeOptions, String> {
    let mut options = ScopeOptions::default();
    let mut scope_flags = 0u8;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                options.root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                options.root = parse_inline_path_value(arg, "--root")?;
            }
            "--staged" => {
                options.scope = ScopeSelect::Staged;
                scope_flags += 1;
            }
            "--unstaged" => {
                options.scope = ScopeSelect::Unstaged;
                scope_flags += 1;
            }
            "--worktree" => {
                options.scope = ScopeSelect::Worktree;
                scope_flags += 1;
            }
            "--base" => {
                idx += 1;
                options.base = Some(value(&args, idx, "--base")?.to_string());
            }
            arg if arg.starts_with("--base=") => {
                options.base = Some(inline_value(arg, "--base")?.to_string());
            }
            "--head" => {
                idx += 1;
                options.head = Some(value(&args, idx, "--head")?.to_string());
            }
            arg if arg.starts_with("--head=") => {
                options.head = Some(inline_value(arg, "--head")?.to_string());
            }
            "--format" => {
                idx += 1;
                options.format = parse_scope_format(value(&args, idx, "--format")?)?;
            }
            arg if arg.starts_with("--format=") => {
                options.format = parse_scope_format(inline_value(arg, "--format")?)?;
            }
            other => return Err(format!("unknown scope argument `{other}`")),
        }
        idx += 1;
    }
    if scope_flags > 1 {
        return Err("only one of --staged, --unstaged, --worktree may be given".to_string());
    }
    if options.base.is_some() {
        if scope_flags > 0 {
            return Err("--base selects a commit range and cannot be combined with --staged, --unstaged, or --worktree".to_string());
        }
        options.scope = ScopeSelect::CommitRange;
    }
    if options.head.is_some() && options.base.is_none() {
        return Err("--head needs --base: a range head without a base is not a scope".to_string());
    }
    Ok(options)
}

fn parse_agent(args: Vec<String>) -> Result<AgentCommand, String> {
    let mut rest = args.as_slice();
    if rest.first().is_some_and(|word| *word == "help") {
        return Ok(AgentCommand::Help);
    }
    let Some((subcommand, tail)) = rest.split_first() else {
        return Ok(AgentCommand::Help);
    };
    rest = tail;
    if subcommand != "tasks" {
        return Err(format!(
            "unknown agent subcommand `{subcommand}`; expected `tasks` (run `unsafe-review agent --help`)"
        ));
    }
    let mut options = AgentTasksOptions::default();
    let mut scope_flags = 0u8;
    let mut idx = 0usize;
    while idx < rest.len() {
        match rest[idx].as_str() {
            "--root" => {
                idx += 1;
                options.root = parse_path_value(rest, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                options.root = parse_inline_path_value(arg, "--root")?;
            }
            "--staged" => {
                options.scope = ScopeSelect::Staged;
                scope_flags += 1;
            }
            "--unstaged" => {
                options.scope = ScopeSelect::Unstaged;
                scope_flags += 1;
            }
            "--worktree" => {
                options.scope = ScopeSelect::Worktree;
                scope_flags += 1;
            }
            "--scope" => {
                idx += 1;
                options.scope = match value(rest, idx, "--scope")? {
                    "staged" => ScopeSelect::Staged,
                    "unstaged" => ScopeSelect::Unstaged,
                    "worktree" => ScopeSelect::Worktree,
                    other => {
                        return Err(format!(
                            "unknown --scope `{other}`; expected staged, unstaged, or worktree"
                        ));
                    }
                };
                scope_flags += 1;
            }
            "--role" => {
                idx += 1;
                let raw = value(rest, idx, "--role")?.to_string();
                unsafe_review_core::TaskRole::parse(&raw)?;
                options.role = Some(raw);
            }
            "--readiness" => {
                idx += 1;
                let raw = value(rest, idx, "--readiness")?.to_string();
                unsafe_review_core::TaskReadiness::parse(&raw)?;
                options.readiness = Some(raw);
            }
            "--human-only" => {
                options.human_only = true;
            }
            "--changed-only" => {
                options.changed_only = true;
            }
            "--max-tasks" => {
                idx += 1;
                options.max_tasks = parse_max_tasks(value(rest, idx, "--max-tasks")?)?;
            }
            "--format" => {
                idx += 1;
                options.format = parse_agent_format(value(rest, idx, "--format")?)?;
            }
            arg if arg.starts_with("--format=") => {
                options.format = parse_agent_format(inline_value(arg, "--format")?)?;
            }
            "--json" => {
                options.format = Format::Json;
            }
            "--help" | "-h" => {
                return Ok(AgentCommand::Help);
            }
            other => return Err(format!("unknown agent tasks argument `{other}`")),
        }
        idx += 1;
    }
    if scope_flags > 1 {
        return Err(
            "only one scope selection may be given (--staged, --unstaged, --worktree, --scope)"
                .to_string(),
        );
    }
    Ok(AgentCommand::Tasks(options))
}

fn parse_agent_format(raw: &str) -> Result<Format, String> {
    match parse_format(raw)? {
        Format::Human => Ok(Format::Human),
        Format::Json => Ok(Format::Json),
        other => Err(format!(
            "unsupported agent format `{}`; agent tasks projects `human` and `json` only",
            format_name(&other)
        )),
    }
}

fn parse_work_format(raw: &str) -> Result<Format, String> {
    match parse_format(raw)? {
        Format::Human => Ok(Format::Human),
        Format::Json => Ok(Format::Json),
        other => Err(format!(
            "unsupported work format `{}`; work projects `human` and `json` only",
            format_name(&other)
        )),
    }
}

fn parse_work(args: Vec<String>) -> Result<WorkOptions, String> {
    let mut options = WorkOptions::default();
    let mut scope_flags = 0u8;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                options.root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                options.root = parse_inline_path_value(arg, "--root")?;
            }
            "--staged" => {
                options.scope = ScopeSelect::Staged;
                scope_flags += 1;
            }
            "--unstaged" => {
                options.scope = ScopeSelect::Unstaged;
                scope_flags += 1;
            }
            "--worktree" => {
                options.scope = ScopeSelect::Worktree;
                scope_flags += 1;
            }
            "--short" => {
                options.short = true;
            }
            "--format" => {
                idx += 1;
                options.format = parse_work_format(value(&args, idx, "--format")?)?;
            }
            arg if arg.starts_with("--format=") => {
                options.format = parse_work_format(inline_value(arg, "--format")?)?;
            }
            "--json" => {
                options.format = Format::Json;
            }
            "--max-cards" => {
                idx += 1;
                options.max_cards = Some(parse_max_cards(value(&args, idx, "--max-cards")?)?);
            }
            arg if arg.starts_with("--max-cards=") => {
                options.max_cards = Some(parse_max_cards(inline_value(arg, "--max-cards")?)?);
            }
            other => return Err(format!("unknown work argument `{other}`")),
        }
        idx += 1;
    }
    if scope_flags > 1 {
        return Err("only one of --staged, --unstaged, --worktree may be given".to_string());
    }
    Ok(options)
}

fn parse_environment_format(raw: &str) -> Result<Format, String> {
    match parse_format(raw)? {
        Format::Human => Ok(Format::Human),
        Format::Json => Ok(Format::Json),
        other => Err(format!(
            "unsupported environment format `{}`; environment projects `human` and `json` only",
            format_name(&other)
        )),
    }
}

fn parse_environment(args: Vec<String>) -> Result<EnvOptions, String> {
    let mut options = EnvOptions::default();
    let mut feature_flags = 0u8;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                options.root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                options.root = parse_inline_path_value(arg, "--root")?;
            }
            "--features" => {
                idx += 1;
                let raw = value(&args, idx, "--features")?;
                options.features =
                    EnvFeatureSelect::Explicit(parse_feature_list(raw, "--features")?);
                feature_flags += 1;
            }
            arg if arg.starts_with("--features=") => {
                let raw = inline_value(arg, "--features")?;
                options.features =
                    EnvFeatureSelect::Explicit(parse_feature_list(raw, "--features")?);
                feature_flags += 1;
            }
            "--all-features" => {
                options.features = EnvFeatureSelect::All;
                feature_flags += 1;
            }
            "--no-default-features" => {
                options.features = EnvFeatureSelect::NoDefault;
                feature_flags += 1;
            }
            "--no-toolchain-probe" => {
                options.probe_toolchain = false;
            }
            "--no-member-expand" => {
                options.expand_members = false;
            }
            "--format" => {
                idx += 1;
                options.format = parse_environment_format(value(&args, idx, "--format")?)?;
            }
            arg if arg.starts_with("--format=") => {
                options.format = parse_environment_format(inline_value(arg, "--format")?)?;
            }
            other => return Err(format!("unknown environment argument `{other}`")),
        }
        idx += 1;
    }
    if feature_flags > 1 {
        return Err(
            "only one of --features, --all-features, --no-default-features may be given"
                .to_string(),
        );
    }
    Ok(options)
}

/// Split a `--features` value into names. A leading `=` is a typo for the
/// inline form (`--features =fast` instead of `--features=fast`); accepting
/// it would record a feature Cargo never recognizes, so it fails closed.
fn parse_feature_list(raw: &str, flag: &str) -> Result<Vec<String>, String> {
    if raw.starts_with('=') {
        return Err(format!(
            "missing value for {flag} (got `{raw}`; expected `{flag} <a,b>` or `{flag}=<a,b>`)"
        ));
    }
    Ok(raw
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect())
}

fn parse_first_pr(args: Vec<String>) -> Result<FirstPrOptions, String> {
    let mut options = FirstPrOptions::default();
    let mut saw_base_ref = false;
    let mut saw_base_sha = false;
    let mut saw_head_sha = false;
    let mut idx = 0usize;
    while idx < args.len() {
        // `--out` belongs to `check`/`repo`; `first-pr` uses `--out-dir`.
        // Intercept before try_apply_check_arg silently consumes it.
        let arg = args[idx].as_str();
        if arg == "--base" || arg.starts_with("--base=") {
            saw_base_ref = true;
        }
        if arg == "--out" || arg.starts_with("--out=") {
            return Err(format!(
                "unknown first-pr argument `{arg}`; did you mean `--out-dir`?"
            ));
        }
        // `--format`, `--policy`, `--json`, `--markdown`, `--short` belong to
        // `check`/`repo`. `first-pr` always writes a full advisory artifact
        // bundle to `--out-dir` and is advisory-only; none of these flags are
        // honored. Intercept before try_apply_check_arg silently consumes them.
        // The envelope-selection flags are `check`-only for the same reason:
        // the configuration section projects human/json output, which
        // `first-pr` never renders.
        if arg == "--format"
            || arg.starts_with("--format=")
            || arg == "--policy"
            || arg.starts_with("--policy=")
            || arg == "--json"
            || arg == "--markdown"
            || arg == "--short"
            || arg == "--features"
            || arg.starts_with("--features=")
            || arg == "--all-features"
            || arg == "--no-default-features"
            || arg == "--target"
            || arg.starts_with("--target=")
            || arg == "--aperture"
            || arg == "--impact"
            || arg == "--stages"
        {
            return Err(format!(
                "unknown first-pr argument `{arg}`; `--format`, `--policy`, `--short`, `--features`, `--target`, `--aperture`, `--impact`, and `--stages` belong to the \
                 `check` subcommand — `first-pr` always writes a full advisory artifact \
                 bundle to `--out-dir`"
            ));
        }
        match arg {
            "--base-sha" => {
                idx += 1;
                if saw_base_sha {
                    return Err("duplicate --base-sha".to_string());
                }
                if options.check.base.is_some() {
                    return Err("choose only one of --base or --base-sha".to_string());
                }
                options.check.base = Some(parse_commit_sha(
                    value(&args, idx, "--base-sha")?,
                    "--base-sha",
                )?);
                saw_base_sha = true;
                idx += 1;
                continue;
            }
            value if value.starts_with("--base-sha=") => {
                if saw_base_sha {
                    return Err("duplicate --base-sha".to_string());
                }
                if options.check.base.is_some() {
                    return Err("choose only one of --base or --base-sha".to_string());
                }
                options.check.base = Some(parse_commit_sha(
                    inline_value(value, "--base-sha")?,
                    "--base-sha",
                )?);
                saw_base_sha = true;
                idx += 1;
                continue;
            }
            "--head-sha" => {
                idx += 1;
                if saw_head_sha {
                    return Err("duplicate --head-sha".to_string());
                }
                options.expected_head_sha = Some(parse_commit_sha(
                    value(&args, idx, "--head-sha")?,
                    "--head-sha",
                )?);
                saw_head_sha = true;
                idx += 1;
                continue;
            }
            value if value.starts_with("--head-sha=") => {
                if saw_head_sha {
                    return Err("duplicate --head-sha".to_string());
                }
                options.expected_head_sha = Some(parse_commit_sha(
                    inline_value(value, "--head-sha")?,
                    "--head-sha",
                )?);
                saw_head_sha = true;
                idx += 1;
                continue;
            }
            _ => {}
        }
        if let Some(consumed) = check_parse::try_apply_check_arg(&args, idx, &mut options.check)? {
            idx += consumed;
            continue;
        }
        match args[idx].as_str() {
            "--out-dir" => {
                idx += 1;
                options.out_dir = PathBuf::from(value(&args, idx, "--out-dir")?);
            }
            arg if arg.starts_with("--out-dir=") => {
                options.out_dir = PathBuf::from(inline_value(arg, "--out-dir")?);
            }
            other => return Err(format!("unknown first-pr argument `{other}`")),
        }
        idx += 1;
    }
    if options.check.base.is_none() && options.check.diff.is_none() {
        options.check.base = Some("origin/main".to_string());
    }
    validate_first_pr_exact_sha_options(&options, saw_base_ref, saw_base_sha)?;
    validate_check_options(&options.check)?;
    if let Some(latency_out) = &options.check.latency_out {
        let mut protected: Vec<(&str, std::path::PathBuf)> = Vec::new();
        protected.push(("--out-dir", options.out_dir.clone()));
        for name in crate::execute::first_pr_artifact_names() {
            protected.push(("bundle artifact", options.out_dir.join(name)));
        }
        // movement.json rides the same bundle write path but is deliberately
        // NOT part of FIRST_PR_ARTIFACTS (the 18-file manifest/byte-identical
        // guarantee): keep that list untouched and protect the additive file
        // here only. The name must match MOVEMENT_JSON_ARTIFACT in execute.rs;
        // the latency receipt is written after the bundle, so without this it
        // would silently clobber movement.json.
        protected.push(("bundle artifact", options.out_dir.join("movement.json")));
        let borrowed: Vec<(&str, &std::path::Path)> = protected
            .iter()
            .map(|(flag, path)| (*flag, path.as_path()))
            .collect();
        crate::latency::reject_latency_collision(latency_out, &borrowed)?;
    }
    Ok(options)
}

fn parse_check(args: Vec<String>) -> Result<CheckOptions, String> {
    let mut options = CheckOptions::default();
    let mut idx = 0usize;
    while idx < args.len() {
        idx += check_parse::apply_check_arg(&args, idx, &mut options)?;
    }
    validate_check_options(&options)?;
    Ok(options)
}

fn parse_repo(args: Vec<String>) -> Result<RepoOptions, String> {
    let mut options = RepoOptions::default();
    let mut idx = 0usize;
    while idx < args.len() {
        // The envelope-selection flags and `--aperture` are `check`-only:
        // those sections project single-run human/json output, which `repo`
        // never renders through that path.
        let arg = args[idx].as_str();
        if arg == "--features"
            || arg.starts_with("--features=")
            || arg == "--all-features"
            || arg == "--no-default-features"
            || arg == "--target"
            || arg.starts_with("--target=")
            || arg == "--aperture"
            || arg == "--impact"
            || arg == "--stages"
        {
            return Err(format!(
                "unknown repo argument `{arg}`; `--features`, `--target`, `--aperture`, `--impact`, and `--stages` belong to the `check` subcommand"
            ));
        }
        if let Some(consumed) = check_parse::try_apply_check_arg(&args, idx, &mut options.check)? {
            idx += consumed;
            continue;
        }
        match args[idx].as_str() {
            "--include" => {
                idx += 1;
                options
                    .discovery
                    .include
                    .push(value(&args, idx, "--include")?.to_string());
            }
            arg if arg.starts_with("--include=") => {
                options
                    .discovery
                    .include
                    .push(inline_value(arg, "--include")?.to_string());
            }
            "--exclude" => {
                idx += 1;
                options
                    .discovery
                    .exclude
                    .push(value(&args, idx, "--exclude")?.to_string());
            }
            arg if arg.starts_with("--exclude=") => {
                options
                    .discovery
                    .exclude
                    .push(inline_value(arg, "--exclude")?.to_string());
            }
            "--list-files" | "--dry-run" => {
                options.list_files = true;
            }
            "--progress" => {
                options.progress = true;
            }
            "--timeout-seconds" => {
                idx += 1;
                options.timeout_seconds = Some(parse_timeout_seconds(value(
                    &args,
                    idx,
                    "--timeout-seconds",
                )?)?);
            }
            arg if arg.starts_with("--timeout-seconds=") => {
                options.timeout_seconds = Some(parse_timeout_seconds(inline_value(
                    arg,
                    "--timeout-seconds",
                )?)?);
            }
            "--respect-gitignore" => {
                options.discovery.respect_gitignore = true;
            }
            "--no-respect-gitignore" | "--no-gitignore" => {
                options.discovery.respect_gitignore = false;
            }
            "--large-repo-ignores" => {
                options.discovery.large_repo_ignores = true;
            }
            "--no-large-repo-ignores" => {
                options.discovery.large_repo_ignores = false;
            }
            "--max-files" => {
                idx += 1;
                options.discovery.max_files =
                    Some(parse_max_files(value(&args, idx, "--max-files")?)?);
            }
            arg if arg.starts_with("--max-files=") => {
                options.discovery.max_files =
                    Some(parse_max_files(inline_value(arg, "--max-files")?)?);
            }
            other => return Err(format!("unknown repo argument `{other}`")),
        }
        idx += 1;
    }
    validate_check_options(&options.check)?;
    if options.list_files && options.check.latency_out.is_some() {
        return Err(
            "--latency-out has no analysis to measure under --list-files/--dry-run; drop one of the flags"
                .to_string(),
        );
    }
    if let (Some(latency_out), Some(report)) = (&options.check.latency_out, &options.check.out) {
        let protected = crate::execute::repo_protected_outputs(report);
        let borrowed: Vec<(&str, &std::path::Path)> = protected
            .iter()
            .map(|(flag, path)| (*flag, path.as_path()))
            .collect();
        crate::latency::reject_latency_collision(latency_out, &borrowed)?;
    }
    Ok(options)
}

fn parse_badges(args: Vec<String>) -> Result<Command, String> {
    let mut root = PathBuf::from(".");
    let mut out = PathBuf::from("badges");
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--root" => {
                idx += 1;
                root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                root = parse_inline_path_value(arg, "--root")?;
            }
            "--out" => {
                idx += 1;
                out = parse_path_value(&args, idx, "--out")?;
            }
            arg if arg.starts_with("--out=") => {
                out = parse_inline_path_value(arg, "--out")?;
            }
            other => return Err(format!("unknown badges argument `{other}`")),
        }
        idx += 1;
    }
    Ok(Command::Badges { root, out })
}

#[derive(Default)]
struct LocalCardQuery {
    scope: Option<ScopeSelect>,
    digest: Option<String>,
}

impl LocalCardQuery {
    fn select(&mut self, arg: &str) -> Result<(), String> {
        if self.scope.is_some() {
            return Err("choose one of --staged, --unstaged or --worktree".into());
        }
        self.scope = Some(match arg {
            "--staged" => ScopeSelect::Staged,
            "--unstaged" => ScopeSelect::Unstaged,
            "--worktree" => ScopeSelect::Worktree,
            _ => return Err("unsupported local scope".into()),
        });
        Ok(())
    }

    fn bind(&mut self, value: &str) -> Result<(), String> {
        if self.digest.is_some()
            || !value
                .strip_prefix("changeset-sha256:")
                .is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err("expected one --changeset changeset-sha256:<64 hex digits>".into());
        }
        self.digest = Some(value.to_string());
        Ok(())
    }

    fn finish(
        self,
        root: PathBuf,
        id: String,
        format: Format,
        context: bool,
    ) -> Result<Command, String> {
        if let Some(scope) = self.scope {
            return Ok(Command::LocalCard {
                root,
                id,
                scope,
                expected: self.digest,
                format,
            });
        }
        if self.digest.is_some() {
            return Err("--changeset requires a local scope".into());
        }
        if context {
            Ok(Command::Context {
                root,
                query: ContextQuery::CardId(id),
            })
        } else {
            Ok(Command::Explain { root, id, format })
        }
    }
}

fn parse_explain(args: Vec<String>) -> Result<Command, String> {
    let mut local = LocalCardQuery::default();
    let mut root = PathBuf::from(".");
    let mut format = Format::Markdown;
    let mut id: Option<String> = None;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            arg @ ("--staged" | "--unstaged" | "--worktree") => local.select(arg)?,
            "--changeset" => {
                idx += 1;
                local.bind(value(&args, idx, "--changeset")?)?;
            }
            arg if arg.starts_with("--changeset=") => {
                local.bind(inline_value(arg, "--changeset")?)?
            }
            "--root" => {
                idx += 1;
                root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                root = parse_inline_path_value(arg, "--root")?;
            }
            "--format" => {
                idx += 1;
                format = parse_format(value(&args, idx, "--format")?)?;
            }
            arg if arg.starts_with("--format=") => {
                format = parse_format(inline_value(arg, "--format")?)?;
            }
            "--json" => format = Format::Json,
            "--markdown" => format = Format::Markdown,
            value if value.starts_with('-') => {
                return Err(format!("unknown explain argument `{value}`"));
            }
            value => set_card_id(&mut id, value)?,
        }
        idx += 1;
    }
    local.finish(
        root,
        id.ok_or_else(|| "missing card id".to_string())?,
        format,
        false,
    )
}

fn parse_context(args: Vec<String>) -> Result<Command, String> {
    let mut local = LocalCardQuery::default();
    let mut root = PathBuf::from(".");
    let mut card_id: Option<String> = None;
    let mut file: Option<PathBuf> = None;
    let mut line_start: Option<u32> = None;
    let mut line_end: Option<u32> = None;
    let mut changed_only = false;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            arg @ ("--staged" | "--unstaged" | "--worktree") => local.select(arg)?,
            "--changeset" => {
                idx += 1;
                local.bind(value(&args, idx, "--changeset")?)?;
            }
            arg if arg.starts_with("--changeset=") => {
                local.bind(inline_value(arg, "--changeset")?)?
            }
            "--root" => {
                idx += 1;
                root = parse_path_value(&args, idx, "--root")?;
            }
            arg if arg.starts_with("--root=") => {
                root = parse_inline_path_value(arg, "--root")?;
            }
            "--file" => {
                idx += 1;
                let raw = value(&args, idx, "--file")?;
                file = Some(PathBuf::from(raw));
            }
            arg if arg.starts_with("--file=") => {
                file = Some(PathBuf::from(inline_value(arg, "--file")?));
            }
            "--lines" => {
                idx += 1;
                let raw = value(&args, idx, "--lines")?;
                let (s, e) = parse_line_range(raw)?;
                line_start = Some(s);
                line_end = Some(e);
            }
            arg if arg.starts_with("--lines=") => {
                let raw = inline_value(arg, "--lines")?;
                let (s, e) = parse_line_range(raw)?;
                line_start = Some(s);
                line_end = Some(e);
            }
            "--changed-only" => {
                changed_only = true;
            }
            "--json" => {}
            "--format" => {
                idx += 1;
                let raw = value(&args, idx, "--format")?;
                if parse_format(raw)? != Format::Json {
                    return Err("context only supports json output".to_string());
                }
            }
            arg if arg.starts_with("--format=") => {
                if parse_format(inline_value(arg, "--format")?)? != Format::Json {
                    return Err("context only supports json output".to_string());
                }
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown context argument `{value}`"));
            }
            value => set_card_id(&mut card_id, value)?,
        }
        idx += 1;
    }

    // Determine the query mode: file-range or card-id.
    let has_file = file.is_some();
    let has_lines = line_start.is_some();
    let has_id = card_id.is_some();

    if has_file && (local.scope.is_some() || local.digest.is_some()) {
        return Err("local context requires a card id".into());
    }
    if has_file && has_id {
        return Err("context: use either a card-id or --file/--lines, not both".to_string());
    }
    if has_lines && !has_file {
        return Err("context: --lines requires --file".to_string());
    }
    if has_file && !has_lines {
        return Err("context: --file requires --lines Y-Z".to_string());
    }
    if changed_only && !has_file {
        return Err("context: --changed-only requires --file and --lines".to_string());
    }

    if let (Some(f), Some(s), Some(e)) = (file, line_start, line_end) {
        return Ok(Command::Context {
            root,
            query: ContextQuery::FileRange {
                file: f,
                line_start: s,
                line_end: e,
                changed_only,
            },
        });
    }

    match card_id {
        Some(id) => local.finish(root, id, Format::Json, true),
        None => Err(
            "missing card id (or use --file <path> --lines Y-Z for a file-range scan)".to_string(),
        ),
    }
}

fn parse_line_range(raw: &str) -> Result<(u32, u32), String> {
    let Some((left, right)) = raw.split_once('-') else {
        return Err(format!(
            "invalid --lines value `{raw}`: expected format Y-Z (e.g. 10-20)"
        ));
    };
    let start = left.parse::<u32>().map_err(|_parse_err| {
        format!("invalid --lines value `{raw}`: start `{left}` is not a positive integer")
    })?;
    let end = right.parse::<u32>().map_err(|_parse_err| {
        format!("invalid --lines value `{raw}`: end `{right}` is not a positive integer")
    })?;
    if start == 0 || end == 0 {
        return Err(format!(
            "invalid --lines value `{raw}`: line numbers must be >= 1"
        ));
    }
    if start > end {
        return Err(format!(
            "invalid --lines value `{raw}`: start {start} is after end {end}"
        ));
    }
    Ok((start, end))
}

fn parse_outcome(args: Vec<String>) -> Result<OutcomeOptions, String> {
    let mut before: Option<PathBuf> = None;
    let mut after: Option<PathBuf> = None;
    let mut format = Format::Json;
    let mut out: Option<PathBuf> = None;
    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--before" => {
                idx += 1;
                before = Some(PathBuf::from(value(&args, idx, "--before")?));
            }
            arg if arg.starts_with("--before=") => {
                before = Some(PathBuf::from(inline_value(arg, "--before")?));
            }
            "--after" => {
                idx += 1;
                after = Some(PathBuf::from(value(&args, idx, "--after")?));
            }
            arg if arg.starts_with("--after=") => {
                after = Some(PathBuf::from(inline_value(arg, "--after")?));
            }
            "--format" => {
                idx += 1;
                format = parse_outcome_format(value(&args, idx, "--format")?)?;
            }
            arg if arg.starts_with("--format=") => {
                format = parse_outcome_format(inline_value(arg, "--format")?)?;
            }
            "--json" => format = Format::Json,
            "--markdown" => format = Format::Markdown,
            "--out" => {
                idx += 1;
                out = Some(PathBuf::from(value(&args, idx, "--out")?));
            }
            arg if arg.starts_with("--out=") => {
                out = Some(PathBuf::from(inline_value(arg, "--out")?));
            }
            other => return Err(format!("unknown outcome argument `{other}`")),
        }
        idx += 1;
    }
    Ok(OutcomeOptions {
        before: before.ok_or_else(|| "missing value for --before".to_string())?,
        after: after.ok_or_else(|| "missing value for --after".to_string())?,
        format,
        out,
    })
}

fn normalize_report_format(
    format: Format,
    validate: impl FnOnce(Format) -> Result<Format, String>,
) -> Result<Format, String> {
    if matches!(format, Format::Human) {
        return Ok(Format::Json);
    }
    validate(format)
}

fn require_advisory_policy(options: &CheckOptions, message: &str) -> Result<(), String> {
    if options.policy == PolicyMode::Advisory {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

fn parse_outcome_format(raw: &str) -> Result<Format, String> {
    json_or_markdown_format(parse_format(raw)?, "outcome")
}

fn parse_path_value(args: &[String], idx: usize, flag: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::from(value(args, idx, flag)?))
}

fn parse_inline_path_value(arg: &str, flag: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::from(inline_value(arg, flag)?))
}

fn reject_control_path(path: &Path, flag: &str) -> Result<(), String> {
    let raw = path.to_string_lossy();
    if raw.is_empty()
        || raw
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '"' | '`' | '$'))
    {
        return Err(format!(
            "invalid {flag}; paths printed in pr-setup commands must not be empty or contain control characters, quotes, backticks, or `$`"
        ));
    }
    Ok(())
}

fn json_or_markdown_format(format: Format, command_name: &str) -> Result<Format, String> {
    match format {
        Format::Json => Ok(Format::Json),
        Format::Markdown => Ok(Format::Markdown),
        other => Err(format!(
            "{command_name} only supports json or markdown output, got `{}`",
            format_name(&other)
        )),
    }
}

fn parse_diff_input(raw: &str) -> DiffInput {
    if raw == "-" {
        DiffInput::Stdin
    } else {
        DiffInput::File(PathBuf::from(raw))
    }
}

fn validate_check_options(options: &CheckOptions) -> Result<(), String> {
    if options.base.is_some() && options.diff.is_some() {
        return Err("choose only one of --base or --diff".to_string());
    }
    if let (Some(latency_out), Some(out)) = (&options.latency_out, &options.out) {
        crate::latency::reject_latency_collision(latency_out, &[("--out", out)])?;
    }
    if options.short && options.format != Format::Human {
        return Err(
            "--short applies to human output only; drop --format or use the default human format"
                .to_string(),
        );
    }
    if options.has_env_selection()
        && options.format != Format::Human
        && options.format != Format::Json
    {
        return Err(
            "the configuration section projects `human` and `json` only; drop --format or use one of those"
                .to_string(),
        );
    }
    if options.aperture && options.format != Format::Human && options.format != Format::Json {
        return Err(
            "the aperture section projects `human` and `json` only; drop --format or use one of those"
                .to_string(),
        );
    }
    if options.impact && options.format != Format::Human && options.format != Format::Json {
        return Err(
            "the impact section projects `human` and `json` only; drop --format or use one of those"
                .to_string(),
        );
    }
    if options.stages && options.format != Format::Human && options.format != Format::Json {
        return Err(
            "the stages section projects `human` and `json` only; drop --format or use one of those"
                .to_string(),
        );
    }
    Ok(())
}

fn validate_first_pr_exact_sha_options(
    options: &FirstPrOptions,
    saw_base_ref: bool,
    saw_base_sha: bool,
) -> Result<(), String> {
    if saw_base_ref && saw_base_sha {
        return Err("choose only one of --base or --base-sha".to_string());
    }
    if saw_base_sha && options.check.diff.is_some() {
        return Err("choose only one of --base-sha or --diff".to_string());
    }
    if options.expected_head_sha.is_some() && options.check.diff.is_some() {
        return Err("choose only one of --head-sha or --diff".to_string());
    }
    if options.expected_head_sha.is_some() && !saw_base_sha {
        return Err(
            "--head-sha requires --base-sha so exact external PR inputs stay paired".to_string(),
        );
    }
    Ok(())
}

fn parse_commit_sha(raw: &str, flag: &str) -> Result<String, String> {
    if raw.len() == 40 && raw.chars().all(|ch| ch.is_ascii_hexdigit()) {
        Ok(raw.to_ascii_lowercase())
    } else {
        Err(format!(
            "invalid {flag} `{raw}`: expected a 40-character hex commit SHA"
        ))
    }
}

fn validate_required_cli_value(value: &str, flag: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("missing value for {flag}"))
    } else {
        Ok(())
    }
}

pub(super) fn parse_receipt_audit_format(format: Format) -> Result<Format, String> {
    json_or_markdown_format(format, "receipt audit")
}

pub(super) fn has_explicit_format_arg(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg == "--format" || arg.starts_with("--format="))
}

fn set_card_id(id: &mut Option<String>, value: &str) -> Result<(), String> {
    if id.replace(value.to_string()).is_some() {
        return Err("expected exactly one card id".to_string());
    }
    Ok(())
}

fn set_single_path(path: &mut Option<PathBuf>, value: &str, name: &str) -> Result<(), String> {
    if path.replace(PathBuf::from(value)).is_some() {
        return Err(format!("expected exactly one {name}"));
    }
    Ok(())
}

fn parse_max_cards(raw: &str) -> Result<usize, String> {
    raw.parse::<usize>()
        .map_err(|err| format!("invalid --max-cards `{raw}`: {err}"))
}

fn parse_max_files(raw: &str) -> Result<usize, String> {
    raw.parse::<usize>()
        .map_err(|err| format!("invalid --max-files `{raw}`: {err}"))
}

fn parse_max_tasks(raw: &str) -> Result<usize, String> {
    raw.parse::<usize>()
        .map_err(|err| format!("invalid --max-tasks `{raw}`: {err}"))
}

fn parse_timeout_seconds(raw: &str) -> Result<u64, String> {
    let seconds = raw
        .parse::<u64>()
        .map_err(|err| format!("invalid --timeout-seconds `{raw}`: {err}"))?;
    if seconds == 0 {
        return Err("invalid --timeout-seconds `0`: value must be greater than 0".to_string());
    }
    Ok(seconds)
}

fn parse_format(raw: &str) -> Result<Format, String> {
    match raw {
        "human" => Ok(Format::Human),
        "json" | "repo-json" => Ok(Format::Json),
        "markdown" | "md" => Ok(Format::Markdown),
        "pr-summary" => Ok(Format::PrSummary),
        "github-summary" | "github-markdown" => Ok(Format::GithubSummary),
        "sarif" => Ok(Format::Sarif),
        "comment-plan" | "comments" => Ok(Format::CommentPlan),
        "lsp" | "lsp-json" | "editor-json" => Ok(Format::Lsp),
        "witness-plan" | "witness" | "route-plan" => Ok(Format::WitnessPlan),
        other => Err(format!(
            "unknown format `{other}`; valid values: \
             `human`, `json`, `markdown`, `pr-summary`, `github-summary`, \
             `sarif`, `comment-plan`, `lsp`, `witness-plan`"
        )),
    }
}

fn parse_policy(raw: &str) -> Result<PolicyMode, String> {
    match raw {
        "advisory" => Ok(PolicyMode::Advisory),
        "no-new-debt" | "no_new_debt" => Ok(PolicyMode::NoNewDebt),
        "blocking" => Err("blocking policy is not implemented".to_string()),
        other => Err(format!(
            "unknown policy `{other}`; valid values: `advisory`, `no-new-debt`"
        )),
    }
}

fn value<'a>(args: &'a [String], idx: usize, flag: &str) -> Result<&'a str, String> {
    let Some(value) = args.get(idx).map(|value| value.as_str()) else {
        return Err(format!("missing value for {flag}"));
    };
    if value != "-" && value.starts_with('-') {
        return Err(format!("missing value for {flag}"));
    }
    Ok(value)
}

fn inline_value<'a>(arg: &'a str, flag: &str) -> Result<&'a str, String> {
    let Some(value) = arg
        .strip_prefix(flag)
        .and_then(|rest| rest.strip_prefix('='))
    else {
        return Err(format!("missing value for {flag}"));
    };
    if value.is_empty() {
        return Err(format!("missing value for {flag}"));
    }
    Ok(value)
}

fn inline_value_allow_empty<'a>(arg: &'a str, flag: &str) -> Result<&'a str, String> {
    arg.strip_prefix(flag)
        .and_then(|rest| rest.strip_prefix('='))
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn format_name(format: &Format) -> &'static str {
    match format {
        Format::Human => "human",
        Format::Json => "json",
        Format::Markdown => "markdown",
        Format::PrSummary => "pr-summary",
        Format::GithubSummary => "github-summary",
        Format::Sarif => "sarif",
        Format::CommentPlan => "comment-plan",
        Format::Lsp => "lsp",
        Format::WitnessPlan => "witness-plan",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_non_vec_iterators() {
        let args = ["unsafe-review", "--version"]
            .into_iter()
            .map(str::to_string);
        let command = parse(args);
        assert_eq!(command, Ok(Command::Version));
    }

    #[test]
    fn parses_pr_summary_format_for_check() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "check", "--format", "pr-summary"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert_eq!(options.format, Format::PrSummary);
        Ok(())
    }

    #[test]
    fn parses_envelope_selection_for_check() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "check",
            "--features",
            "fast, checked",
            "--target",
            "x86_64-unknown-linux-gnu",
        ]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert_eq!(
            options.env_features,
            EnvFeatureSelect::Explicit(vec!["fast".to_string(), "checked".to_string()])
        );
        assert_eq!(options.target, Some("x86_64-unknown-linux-gnu".to_string()));
        assert!(options.has_env_selection());

        let command = parse(args(["unsafe-review", "check"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert!(!options.has_env_selection());
        Ok(())
    }

    #[test]
    fn rejects_envelope_selection_conflicts_and_format() {
        let both = parse(args([
            "unsafe-review",
            "check",
            "--all-features",
            "--no-default-features",
        ]));
        assert_eq!(
            both,
            Err(
                "only one of --features, --all-features, --no-default-features may be given (got --no-default-features too)"
                    .to_string()
            )
        );
        let bad_format = parse(args([
            "unsafe-review",
            "check",
            "--features",
            "fast",
            "--format",
            "sarif",
        ]));
        assert_eq!(
            bad_format,
            Err(
                "the configuration section projects `human` and `json` only; drop --format or use one of those"
                    .to_string()
            )
        );
        let repeated = parse(args([
            "unsafe-review",
            "check",
            "--features",
            "a",
            "--features",
            "b",
        ]));
        assert_eq!(
            repeated,
            Err(
                "only one of --features, --all-features, --no-default-features may be given (got --features too)"
                    .to_string()
            )
        );
        let repeated_target = parse(args([
            "unsafe-review",
            "check",
            "--target",
            "x86_64-unknown-linux-gnu",
            "--target",
            "aarch64-apple-darwin",
        ]));
        assert_eq!(
            repeated_target,
            Err("--target may be given only once (got --target again)".to_string())
        );
        let empty_target = parse(args(["unsafe-review", "check", "--target", " "]));
        assert_eq!(
            empty_target,
            Err("--target needs a triple (for example `x86_64-unknown-linux-gnu`)".to_string())
        );
        assert_eq!(
            parse(args(["unsafe-review", "first-pr", "--features", "fast"])),
            Err(
                "unknown first-pr argument `--features`; `--format`, `--policy`, `--short`, `--features`, `--target`, `--aperture`, `--impact`, and `--stages` belong to the \
                 `check` subcommand — `first-pr` always writes a full advisory artifact \
                 bundle to `--out-dir`"
                    .to_string()
            )
        );
        assert_eq!(
            parse(args(["unsafe-review", "first-pr", "--aperture"])),
            Err(
                "unknown first-pr argument `--aperture`; `--format`, `--policy`, `--short`, `--features`, `--target`, `--aperture`, `--impact`, and `--stages` belong to the \
                 `check` subcommand — `first-pr` always writes a full advisory artifact \
                 bundle to `--out-dir`"
                    .to_string()
            )
        );
        assert_eq!(
            parse(args(["unsafe-review", "repo", "--target", "x"])),
            Err(
                "unknown repo argument `--target`; `--features`, `--target`, `--aperture`, `--impact`, and `--stages` belong to the `check` subcommand"
                    .to_string()
            )
        );
        assert_eq!(
            parse(args(["unsafe-review", "repo", "--aperture"])),
            Err(
                "unknown repo argument `--aperture`; `--features`, `--target`, `--aperture`, `--impact`, and `--stages` belong to the `check` subcommand"
                    .to_string()
            )
        );
        assert_eq!(
            parse(args(["unsafe-review", "first-pr", "--impact"])),
            Err(
                "unknown first-pr argument `--impact`; `--format`, `--policy`, `--short`, `--features`, `--target`, `--aperture`, `--impact`, and `--stages` belong to the \
                 `check` subcommand — `first-pr` always writes a full advisory artifact \
                 bundle to `--out-dir`"
                    .to_string()
            )
        );
        assert_eq!(
            parse(args(["unsafe-review", "repo", "--impact"])),
            Err(
                "unknown repo argument `--impact`; `--features`, `--target`, `--aperture`, `--impact`, and `--stages` belong to the `check` subcommand"
                    .to_string()
            )
        );
        assert_eq!(
            parse(args([
                "unsafe-review",
                "check",
                "--impact",
                "--format",
                "sarif",
            ])),
            Err(
                "the impact section projects `human` and `json` only; drop --format or use one of those"
                    .to_string()
            )
        );
        assert_eq!(
            parse(args([
                "unsafe-review",
                "check",
                "--aperture",
                "--format",
                "sarif",
            ])),
            Err(
                "the aperture section projects `human` and `json` only; drop --format or use one of those"
                    .to_string()
            )
        );
    }

    #[test]
    fn parses_work_scope_flags() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "work"]))?;
        let Command::Work(options) = command else {
            return Err("expected work command".to_string());
        };
        if options.scope != ScopeSelect::Worktree {
            return Err("work must default to the worktree scope".to_string());
        }
        let command = parse(args(["unsafe-review", "work", "--staged", "--short"]))?;
        let Command::Work(options) = command else {
            return Err("expected work command".to_string());
        };
        if options.scope != ScopeSelect::Staged || !options.short {
            return Err("work must honor --staged --short".to_string());
        }
        assert!(
            parse(args(["unsafe-review", "work", "--staged", "--unstaged"])).is_err(),
            "work must reject two scope flags"
        );
        assert!(
            parse(args(["unsafe-review", "work", "--format", "sarif"])).is_err(),
            "work must reject non-human/json formats"
        );
        assert!(
            parse(args(["unsafe-review", "work", "--base", "main"])).is_err(),
            "work is local-only and must reject --base"
        );
        Ok(())
    }

    #[test]
    fn parses_agent_tasks_filters() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "agent", "tasks"]))?;
        let Command::Agent(AgentCommand::Tasks(options)) = command else {
            return Err("expected agent tasks command".to_string());
        };
        if options.scope != ScopeSelect::Worktree {
            return Err("agent tasks must default to the worktree scope".to_string());
        }
        let command = parse(args([
            "unsafe-review",
            "agent",
            "tasks",
            "--scope",
            "staged",
            "--role",
            "production",
            "--readiness",
            "ready",
            "--human-only",
            "--changed-only",
            "--max-tasks",
            "5",
        ]))?;
        let Command::Agent(AgentCommand::Tasks(options)) = command else {
            return Err("expected agent tasks command".to_string());
        };
        if options.scope != ScopeSelect::Staged
            || options.role.as_deref() != Some("production")
            || options.readiness.as_deref() != Some("ready")
            || !options.human_only
            || !options.changed_only
            || options.max_tasks != 5
        {
            return Err("agent tasks must honor scope and filters".to_string());
        }
        assert!(
            parse(args(["unsafe-review", "agent", "tasks", "--role", "prod"])).is_err(),
            "agent tasks must reject unknown roles"
        );
        assert!(
            parse(args([
                "unsafe-review",
                "agent",
                "tasks",
                "--readiness",
                "soon"
            ]))
            .is_err(),
            "agent tasks must reject unknown readiness"
        );
        assert!(
            parse(args([
                "unsafe-review",
                "agent",
                "tasks",
                "--staged",
                "--unstaged"
            ]))
            .is_err(),
            "agent tasks must reject two scope flags"
        );
        assert!(
            parse(args(["unsafe-review", "agent", "packets"])).is_err(),
            "agent must reject unknown subcommands"
        );
        assert!(
            parse(args([
                "unsafe-review",
                "agent",
                "tasks",
                "--format",
                "sarif"
            ]))
            .is_err(),
            "agent tasks must reject non-human/json formats"
        );
        let error = match parse(args([
            "unsafe-review",
            "agent",
            "tasks",
            "--max-tasks",
            "many",
        ])) {
            Ok(_) => return Err("non-numeric --max-tasks should fail".to_string()),
            Err(error) => error,
        };
        assert!(
            error.contains("invalid --max-tasks"),
            "error must name the flag the user typed"
        );
        Ok(())
    }

    #[test]
    fn parses_stages_for_check_only() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "check", "--stages"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert!(options.stages);
        assert!(
            parse(args(["unsafe-review", "first-pr", "--stages"])).is_err(),
            "first-pr must reject --stages"
        );
        assert!(
            parse(args(["unsafe-review", "repo", "--stages"])).is_err(),
            "repo must reject --stages"
        );
        let error = match parse(args([
            "unsafe-review",
            "check",
            "--stages",
            "--format",
            "sarif",
        ])) {
            Ok(_) => return Err("stages with sarif format should fail".to_string()),
            Err(error) => error,
        };
        assert!(
            error.contains("stages section"),
            "error should name the stages section; got: `{error}`"
        );
        Ok(())
    }

    #[test]
    fn parses_short_for_check_and_repo() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "check", "--short"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert!(options.short);

        let command = parse(args(["unsafe-review", "repo", "--short"]))?;
        let Command::Repo(options) = command else {
            return Err("expected repo command".to_string());
        };
        assert!(options.check.short);
        Ok(())
    }

    #[test]
    fn rejects_short_with_non_human_format() -> Result<(), String> {
        let error = match parse(args([
            "unsafe-review",
            "check",
            "--format",
            "json",
            "--short",
        ])) {
            Ok(_) => return Err("short with json format should fail".to_string()),
            Err(error) => error,
        };
        assert!(
            error.contains("--short"),
            "error should name --short; got: `{error}`"
        );
        Ok(())
    }

    #[test]
    fn rejects_short_for_policy_report_with_and_without_format() -> Result<(), String> {
        // Follow-up review on #2245: `policy report` normalizes the shared
        // parser's human default into a report format with no short
        // rendering, so the flag must be rejected at that entry point.
        for argv in [
            ["unsafe-review", "policy", "report", "--short", "", ""],
            [
                "unsafe-review",
                "policy",
                "report",
                "--short",
                "--format",
                "json",
            ],
            [
                "unsafe-review",
                "policy",
                "report",
                "--short",
                "--format",
                "markdown",
            ],
        ] {
            let argv: Vec<String> = argv
                .into_iter()
                .filter(|arg| !arg.is_empty())
                .map(str::to_string)
                .collect();
            let error = match parse(argv) {
                Ok(_) => {
                    return Err("policy report --short should fail".to_string());
                }
                Err(error) => error,
            };
            assert!(
                error.contains("--short"),
                "error should name --short; got: `{error}`"
            );
        }
        Ok(())
    }

    #[test]
    fn pilot_keeps_shared_short_support() -> Result<(), String> {
        // `pilot` deliberately aliases the check renderer, so `--short`
        // works there; pin the intentional alias instead of rejecting it.
        let command = parse(args(["unsafe-review", "pilot", "--short"]))?;
        let Command::Pilot(options) = command else {
            return Err("expected pilot command".to_string());
        };
        assert!(options.short);
        Ok(())
    }

    #[test]
    fn rejects_short_for_first_pr() -> Result<(), String> {
        let error = match parse(args(["unsafe-review", "first-pr", "--short"])) {
            Ok(_) => return Err("short for first-pr should fail".to_string()),
            Err(error) => error,
        };
        assert!(
            error.contains("--short"),
            "error should name --short; got: `{error}`"
        );
        Ok(())
    }

    #[test]
    fn parses_help_flag_after_subcommand_as_subcommand_help() -> Result<(), String> {
        assert_eq!(
            parse(args(["unsafe-review", "check", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Check)
        );
        assert_eq!(
            parse(args(["unsafe-review", "check", "-h"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Check)
        );
        assert_eq!(
            parse(args(["unsafe-review", "first-pr", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::FirstPr)
        );
        assert_eq!(
            parse(args(["unsafe-review", "review", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::FirstPr)
        );
        assert_eq!(
            parse(args(["unsafe-review", "pilot", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Pilot)
        );
        assert_eq!(
            parse(args(["unsafe-review", "explain", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Explain)
        );
        assert_eq!(
            parse(args(["unsafe-review", "context", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Context)
        );
        assert_eq!(
            parse(args(["unsafe-review", "confirm", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Confirm)
        );
        assert_eq!(
            parse(args(["unsafe-review", "receipt", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Receipt)
        );
        assert_eq!(
            parse(args(["unsafe-review", "receipt", "audit", "-h"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Receipt)
        );
        assert_eq!(
            parse(args(["unsafe-review", "outcome", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Outcome)
        );
        assert_eq!(
            parse(args(["unsafe-review", "policy", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Policy)
        );
        assert_eq!(
            parse(args(["unsafe-review", "pr-setup", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::PrSetup)
        );
        assert_eq!(
            parse(args(["unsafe-review", "doctor", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Doctor)
        );
        assert_eq!(
            parse(args(["unsafe-review", "badges", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Badges)
        );
        assert_eq!(
            parse(args(["unsafe-review", "lsp", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Lsp)
        );
        assert_eq!(
            parse(args(["unsafe-review", "support", "--help"]))?,
            Command::SubcommandHelp(SubcommandHelpTarget::Support)
        );
        Ok(())
    }

    #[test]
    fn parses_repo_help_as_repo_specific_help() -> Result<(), String> {
        assert_eq!(
            parse(args(["unsafe-review", "repo", "--help"]))?,
            Command::RepoHelp
        );
        assert_eq!(
            parse(args(["unsafe-review", "repo", "-h"]))?,
            Command::RepoHelp
        );
        assert_eq!(
            parse(args(["unsafe-review", "repo", "help"]))?,
            Command::RepoHelp
        );
        Ok(())
    }

    #[test]
    fn parses_candidate_help_as_candidate_specific_help() -> Result<(), String> {
        assert_eq!(
            parse(args(["unsafe-review", "candidate"]))?,
            Command::CandidateHelp
        );
        assert_eq!(
            parse(args(["unsafe-review", "candidate", "--help"]))?,
            Command::CandidateHelp
        );
        assert_eq!(
            parse(args(["unsafe-review", "candidate", "-h"]))?,
            Command::CandidateHelp
        );
        assert_eq!(
            parse(args(["unsafe-review", "candidate", "help"]))?,
            Command::CandidateHelp
        );
        assert_eq!(
            parse(args(["unsafe-review", "candidate", "import", "--help"]))?,
            Command::CandidateHelp
        );
        assert_eq!(
            parse(args(["unsafe-review", "candidate", "witness-plan", "help"]))?,
            Command::CandidateHelp
        );
        assert_eq!(
            parse(args([
                "unsafe-review",
                "candidate",
                "import",
                "candidate.json",
                "--out",
                "help"
            ]))?,
            Command::Candidate(CandidateCommand::Import(CandidateImportOptions {
                input: PathBuf::from("candidate.json"),
                out: Some(PathBuf::from("help")),
            }))
        );
        Ok(())
    }

    #[test]
    fn parses_support_command() -> Result<(), String> {
        assert_eq!(parse(args(["unsafe-review", "support"]))?, Command::Support);
        assert_eq!(
            parse(args(["unsafe-review", "support", "--root", "."])),
            Err("unknown support argument `--root`".to_string())
        );
        Ok(())
    }

    #[test]
    fn parses_github_summary_alias_for_check() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "check",
            "--format",
            "github-summary",
        ]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert_eq!(options.format, Format::GithubSummary);
        Ok(())
    }

    #[test]
    fn parses_candidate_new_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "candidate",
            "new",
            "--class",
            "stable-byte-source-getter-reentry",
            "--id=R4R2-S010",
            "--out",
            "target/draft-candidate.json",
        ]))?;

        let Command::Candidate(CandidateCommand::New(options)) = command else {
            return Err("expected candidate new command".to_string());
        };
        assert_eq!(options.class, "stable-byte-source-getter-reentry");
        assert_eq!(options.id, "R4R2-S010");
        assert_eq!(
            options.out,
            Some(PathBuf::from("target/draft-candidate.json"))
        );
        Ok(())
    }

    #[test]
    fn candidate_new_defaults_skeleton_id() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "candidate",
            "new",
            "--class=stable-byte-source-sab-race",
        ]))?;

        let Command::Candidate(CandidateCommand::New(options)) = command else {
            return Err("expected candidate new command".to_string());
        };
        assert_eq!(options.class, "stable-byte-source-sab-race");
        assert_eq!(options.id, "R4R2-S000-TODO");
        assert_eq!(options.out, None);
        Ok(())
    }

    #[test]
    fn candidate_new_rejects_unknown_class_listing_valid_classes() {
        let command = parse(args([
            "unsafe-review",
            "candidate",
            "new",
            "--class",
            "stable-byte-source-unknown",
        ]));

        let err = command.err().unwrap_or_default();
        assert!(
            err.contains("unknown stable-byte class `stable-byte-source-unknown`"),
            "{err}"
        );
        for class in MANUAL_CANDIDATE_STABLE_BYTE_CLASSES {
            assert!(err.contains(class), "{err} missing {class}");
        }
    }

    #[test]
    fn candidate_new_requires_class() {
        let command = parse(args(["unsafe-review", "candidate", "new"]));

        let err = command.err().unwrap_or_default();
        assert!(err.contains("missing --class"), "{err}");
        assert!(err.contains("stable-byte-source-getter-reentry"), "{err}");
    }

    #[test]
    fn candidate_new_rejects_unknown_arguments() {
        let command = parse(args([
            "unsafe-review",
            "candidate",
            "new",
            "--class=stable-byte-source-sab-race",
            "--format=json",
        ]));

        assert_eq!(
            command,
            Err("unknown candidate new argument `--format=json`".to_string())
        );
    }

    #[test]
    fn parses_candidate_lint_command() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "candidate", "lint", "draft.json"]))?;

        assert_eq!(
            command,
            Command::Candidate(CandidateCommand::Lint(CandidateLintOptions {
                input: PathBuf::from("draft.json"),
            }))
        );
        Ok(())
    }

    #[test]
    fn candidate_lint_requires_input_file() {
        let command = parse(args(["unsafe-review", "candidate", "lint"]));

        assert_eq!(command, Err("missing manual candidate input".to_string()));
    }

    #[test]
    fn candidate_lint_rejects_extra_inputs_and_flags() {
        let extra = parse(args([
            "unsafe-review",
            "candidate",
            "lint",
            "draft.json",
            "other.json",
        ]));
        let flag = parse(args([
            "unsafe-review",
            "candidate",
            "lint",
            "--out",
            "draft.json",
        ]));

        assert_eq!(
            extra,
            Err("expected exactly one manual candidate input".to_string())
        );
        assert_eq!(
            flag,
            Err("unknown candidate lint argument `--out`".to_string())
        );
    }

    #[test]
    fn parses_candidate_import_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "candidate",
            "import",
            "candidate.json",
            "--out",
            ".unsafe-review/candidates/R4R2-S001.json",
        ]))?;

        let Command::Candidate(CandidateCommand::Import(options)) = command else {
            return Err("expected candidate import command".to_string());
        };
        assert_eq!(options.input, PathBuf::from("candidate.json"));
        assert_eq!(
            options.out,
            Some(PathBuf::from(".unsafe-review/candidates/R4R2-S001.json"))
        );
        Ok(())
    }

    #[test]
    fn parses_candidate_list_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "candidate",
            "list",
            "--root",
            ".",
            "--format=json",
            "--out",
            "target/manual-candidates.json",
        ]))?;

        let Command::Candidate(CandidateCommand::List(options)) = command else {
            return Err("expected candidate list command".to_string());
        };
        assert_eq!(options.root, PathBuf::from("."));
        assert_eq!(options.format, Format::Json);
        assert_eq!(
            options.out,
            Some(PathBuf::from("target/manual-candidates.json"))
        );
        Ok(())
    }

    #[test]
    fn parses_candidate_witness_plan_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "candidate",
            "witness-plan",
            "--root",
            ".",
            "R4R2-S001",
            "--out=target/manual-witness-plan.md",
        ]))?;

        let Command::Candidate(CandidateCommand::WitnessPlan(options)) = command else {
            return Err("expected candidate witness-plan command".to_string());
        };
        assert_eq!(options.root, PathBuf::from("."));
        assert_eq!(options.id, "R4R2-S001");
        assert_eq!(
            options.out,
            Some(PathBuf::from("target/manual-witness-plan.md"))
        );
        Ok(())
    }

    #[test]
    fn parses_repo_file_selection_options() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "repo",
            "--root=.",
            "--include",
            "src/**/*.rs",
            "--include=packages/**/*.rs",
            "--exclude",
            "vendor/**",
            "--exclude=**/generated/**",
            "--list-files",
            "--max-files=25",
            "--timeout-seconds",
            "30",
            "--no-respect-gitignore",
        ]))?;

        let Command::Repo(options) = command else {
            return Err("expected repo command".to_string());
        };
        assert_eq!(options.check.root, PathBuf::from("."));
        assert_eq!(
            options.discovery.include,
            vec!["src/**/*.rs".to_string(), "packages/**/*.rs".to_string()]
        );
        assert_eq!(
            options.discovery.exclude,
            vec!["vendor/**".to_string(), "**/generated/**".to_string()]
        );
        assert_eq!(options.discovery.max_files, Some(25));
        assert_eq!(options.timeout_seconds, Some(30));
        assert!(!options.discovery.respect_gitignore);
        assert!(options.list_files);
        assert!(!options.progress);
        Ok(())
    }

    #[test]
    fn parses_repo_progress_option() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "repo", "--progress"]))?;

        let Command::Repo(options) = command else {
            return Err("expected repo command".to_string());
        };
        assert!(options.progress);
        Ok(())
    }

    #[test]
    fn repo_dry_run_is_alias_for_list_files() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "repo", "--dry-run"]))?;

        let Command::Repo(options) = command else {
            return Err("expected repo command".to_string());
        };
        assert!(options.list_files);
        Ok(())
    }

    #[test]
    fn repo_dry_run_combined_with_other_flags() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "repo",
            "--dry-run",
            "--include=src/**/*.rs",
            "--max-files=100",
        ]))?;

        let Command::Repo(options) = command else {
            return Err("expected repo command".to_string());
        };
        assert!(options.list_files);
        assert_eq!(options.discovery.include, vec!["src/**/*.rs".to_string()]);
        assert_eq!(options.discovery.max_files, Some(100));
        Ok(())
    }

    #[test]
    fn repo_large_repo_ignores_flag() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "repo", "--large-repo-ignores"]))?;

        let Command::Repo(options) = command else {
            return Err("expected repo command".to_string());
        };
        assert!(options.discovery.large_repo_ignores);
        Ok(())
    }

    #[test]
    fn repo_no_large_repo_ignores_flag() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "repo", "--no-large-repo-ignores"]))?;

        let Command::Repo(options) = command else {
            return Err("expected repo command".to_string());
        };
        assert!(!options.discovery.large_repo_ignores);
        Ok(())
    }

    #[test]
    fn repo_large_repo_ignores_default_is_true() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "repo"]))?;

        let Command::Repo(options) = command else {
            return Err("expected repo command".to_string());
        };
        assert!(
            options.discovery.large_repo_ignores,
            "large_repo_ignores must default to true to preserve existing behavior"
        );
        Ok(())
    }

    #[test]
    fn repo_rejects_zero_timeout() {
        let command = parse(args(["unsafe-review", "repo", "--timeout-seconds=0"]));

        assert_eq!(
            command,
            Err("invalid --timeout-seconds `0`: value must be greater than 0".to_string())
        );
    }

    #[test]
    fn check_rejects_repo_only_file_selection_options() {
        let command = parse(args(["unsafe-review", "check", "--include", "src/**/*.rs"]));

        assert_eq!(command, Err("unknown argument `--include`".to_string()));
    }

    #[test]
    fn check_rejects_repo_only_progress_option() {
        let command = parse(args(["unsafe-review", "check", "--progress"]));

        assert_eq!(command, Err("unknown argument `--progress`".to_string()));
    }

    #[test]
    fn check_rejects_repo_only_timeout_option() {
        let command = parse(args(["unsafe-review", "check", "--timeout-seconds=10"]));

        assert_eq!(
            command,
            Err("unknown argument `--timeout-seconds=10`".to_string())
        );
    }

    #[test]
    fn parses_sarif_format_for_check() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "check", "--format", "sarif"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert_eq!(options.format, Format::Sarif);
        Ok(())
    }

    #[test]
    fn parses_latency_out_for_check() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "check",
            "--latency-out",
            "target/latency.json",
        ]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert_eq!(
            options.latency_out,
            Some(PathBuf::from("target/latency.json"))
        );
        let inline = parse(args([
            "unsafe-review",
            "check",
            "--latency-out=target/inline.json",
        ]))?;
        let Command::Check(inline_options) = inline else {
            return Err("expected check command".to_string());
        };
        assert_eq!(
            inline_options.latency_out,
            Some(PathBuf::from("target/inline.json"))
        );
        Ok(())
    }

    #[test]
    fn latency_out_colliding_with_report_is_rejected() -> Result<(), String> {
        let collided = parse(args([
            "unsafe-review",
            "check",
            "--out",
            "target/report.json",
            "--latency-out",
            "target/report.json",
        ]));
        assert!(
            collided.is_err(),
            "a receipt must not overwrite the rendered report"
        );
        Ok(())
    }

    #[test]
    fn latency_out_with_list_files_is_rejected() -> Result<(), String> {
        let listed = parse(args([
            "unsafe-review",
            "repo",
            "--list-files",
            "--latency-out",
            "target/latency.json",
        ]));
        assert!(
            listed.is_err(),
            "list-files performs no analysis for a receipt to measure"
        );
        Ok(())
    }

    #[test]
    fn latency_out_over_repo_sidecars_is_rejected() -> Result<(), String> {
        for sidecar in [
            "target/report.json.status.json",
            "target/report.json.partial",
            "target/unsafe-review-gate.json",
        ] {
            let collided = parse(args([
                "unsafe-review",
                "repo",
                "--out",
                "target/report.json",
                "--latency-out",
                sidecar,
            ]));
            assert!(
                collided.is_err(),
                "a receipt must not overwrite the repo-owned {sidecar}"
            );
        }
        Ok(())
    }

    #[test]
    fn latency_out_inside_bundle_dir_is_rejected() -> Result<(), String> {
        for artifact in ["target/review/cards.json", "target/review/movement.json"] {
            let latency = format!("--latency-out={artifact}");
            let bundled = parse(args([
                "unsafe-review",
                "first-pr",
                "--out-dir=target/review",
                latency.as_str(),
            ]));
            assert!(
                bundled.is_err(),
                "a receipt must not overwrite a bundle artifact ({artifact})"
            );
        }
        Ok(())
    }

    #[test]
    fn parses_first_pr_bundle_defaults_to_origin_main() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "first-pr",
            "--out-dir=target/review",
        ]))?;
        let Command::FirstPr(options) = command else {
            return Err("expected first-pr command".to_string());
        };
        assert_eq!(options.check.root, PathBuf::from("."));
        assert_eq!(options.check.base, Some("origin/main".to_string()));
        assert_eq!(options.check.diff, None);
        assert_eq!(options.check.policy, PolicyMode::Advisory);
        assert_eq!(options.out_dir, PathBuf::from("target/review"));
        Ok(())
    }

    #[test]
    fn parses_review_bundle_alias_with_diff() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "review",
            "--root=fixtures/raw_pointer_alignment",
            "--diff=change.diff",
            "--max-cards=3",
        ]))?;
        let Command::FirstPr(options) = command else {
            return Err("expected first-pr command".to_string());
        };
        assert_eq!(
            options.check.root,
            PathBuf::from("fixtures/raw_pointer_alignment")
        );
        assert_eq!(
            options.check.diff,
            Some(DiffInput::File(PathBuf::from("change.diff")))
        );
        assert_eq!(options.check.base, None);
        assert_eq!(options.check.max_cards, Some(3));
        assert_eq!(options.out_dir, PathBuf::from("target/unsafe-review"));
        Ok(())
    }

    #[test]
    fn parse_pr_alias_maps_to_first_pr() -> Result<(), String> {
        // `pr` maps to Command::FirstPr with the same defaults as `first-pr`.
        let command = parse(args(["unsafe-review", "pr"]))?;
        let Command::FirstPr(options) = command else {
            return Err("expected first-pr command from `pr` alias".to_string());
        };
        assert_eq!(options.check.root, PathBuf::from("."));
        assert_eq!(
            options.check.base,
            Some("origin/main".to_string()),
            "`pr` with no args must default base to origin/main"
        );
        assert_eq!(options.check.diff, None);
        assert_eq!(options.out_dir, PathBuf::from("target/unsafe-review"));
        // With no explicit args, auto-detection is requested at execute time.
        assert!(
            options.auto_detect,
            "`pr` with no args must set auto_detect = true"
        );
        Ok(())
    }

    #[test]
    fn parse_pr_alias_explicit_default_inputs_disable_auto_detect() -> Result<(), String> {
        let cases = [
            (
                args(["unsafe-review", "pr", "--root", "."]),
                "explicit --root .",
            ),
            (
                args(["unsafe-review", "pr", "--root=."]),
                "explicit --root=.",
            ),
            (
                args(["unsafe-review", "pr", "--base", "origin/main"]),
                "explicit --base origin/main",
            ),
            (
                args(["unsafe-review", "pr", "--base=origin/main"]),
                "explicit --base=origin/main",
            ),
        ];

        for (argv, label) in cases {
            let command = parse(argv)?;
            let Command::FirstPr(options) = command else {
                return Err(format!("expected first-pr command from {label}"));
            };
            assert!(
                !options.auto_detect,
                "`pr` with {label} must not set auto_detect"
            );
        }
        Ok(())
    }

    #[test]
    fn parse_pr_alias_accepts_all_first_pr_flags() -> Result<(), String> {
        // `pr` accepts the same flags as `first-pr`; with explicit flags,
        // auto_detect is false (user supplied explicit args).
        let command = parse(args([
            "unsafe-review",
            "pr",
            "--root=fixtures/raw_pointer_alignment",
            "--diff=change.diff",
            "--out-dir=target/pr-review",
        ]))?;
        let Command::FirstPr(options) = command else {
            return Err("expected first-pr command from `pr` alias".to_string());
        };
        assert_eq!(
            options.check.root,
            PathBuf::from("fixtures/raw_pointer_alignment")
        );
        assert_eq!(
            options.check.diff,
            Some(DiffInput::File(PathBuf::from("change.diff")))
        );
        assert_eq!(options.out_dir, PathBuf::from("target/pr-review"));
        // Explicit flags disable auto-detection.
        assert!(
            !options.auto_detect,
            "`pr` with explicit --diff must not set auto_detect"
        );
        Ok(())
    }

    #[test]
    fn parse_pr_alias_accepts_exact_external_pr_shas() -> Result<(), String> {
        let base = "245adff079eb0cb1a706d35bab5f68b2d51919f6";
        let head = "2f6852ec5295160bc4f1e687ea19847f9cd4e665";
        let command = parse(args([
            "unsafe-review",
            "pr",
            "--root=fixtures/raw_pointer_alignment",
            "--base-sha",
            base,
            "--head-sha",
            head,
        ]))?;
        let Command::FirstPr(options) = command else {
            return Err("expected first-pr command from `pr` alias".to_string());
        };
        assert_eq!(
            options.check.root,
            PathBuf::from("fixtures/raw_pointer_alignment")
        );
        assert_eq!(options.check.base, Some(base.to_string()));
        assert_eq!(options.expected_head_sha, Some(head.to_string()));
        assert!(
            !options.auto_detect,
            "`pr` with explicit external PR SHAs must not auto-detect"
        );
        Ok(())
    }

    #[test]
    fn parse_pr_setup_accepts_exact_external_pr_inputs() -> Result<(), String> {
        let expected_diff_out = env::current_dir()
            .map_err(|err| err.to_string())?
            .join("target/external-pilots/bytes-pr827.diff");
        let expected_out_dir = env::current_dir()
            .map_err(|err| err.to_string())?
            .join("target/external-pilots/bytes-pr827/first-pr");
        let command = parse(args([
            "unsafe-review",
            "pr-setup",
            "--repo",
            "tokio-rs/bytes",
            "--number",
            "827",
            "--base-ref",
            "main",
            "--base-sha",
            "245adff079eb0cb1a706d35bab5f68b2d51919f6",
            "--head-sha",
            "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
            "--root",
            "/tmp/bytes checkout",
            "--out-dir",
            "target/external-pilots/bytes-pr827/first-pr",
            "--diff-out",
            "target/external-pilots/bytes-pr827.diff",
        ]))?;
        let Command::PrSetup(options) = command else {
            return Err("expected pr-setup command".to_string());
        };
        assert_eq!(options.repo, "tokio-rs/bytes");
        assert_eq!(options.number, "827");
        assert_eq!(options.base_ref, "main");
        assert_eq!(options.base_sha, "245adff079eb0cb1a706d35bab5f68b2d51919f6");
        assert_eq!(options.head_sha, "2f6852ec5295160bc4f1e687ea19847f9cd4e665");
        assert_eq!(options.root, PathBuf::from("/tmp/bytes checkout"));
        assert_eq!(options.out_dir, expected_out_dir);
        assert_eq!(options.diff_out, expected_diff_out);
        Ok(())
    }

    #[test]
    fn pr_setup_accepts_common_github_base_ref_tokens() -> Result<(), String> {
        for base_ref in ["release+1", "feat@bar"] {
            let command = parse(args([
                "unsafe-review",
                "pr-setup",
                "--repo",
                "tokio-rs/bytes",
                "--number",
                "827",
                "--base-ref",
                base_ref,
                "--base-sha",
                "245adff079eb0cb1a706d35bab5f68b2d51919f6",
                "--head-sha",
                "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
            ]))?;
            let Command::PrSetup(options) = command else {
                return Err("expected pr-setup command".to_string());
            };
            assert_eq!(options.base_ref, base_ref);
        }
        Ok(())
    }

    #[test]
    fn pr_setup_base_ref_errors_identify_rejected_rule() {
        for (base_ref, expected) in [
            ("", "invalid --base-ref; value must not be empty"),
            ("-main", "invalid --base-ref; value must not start with `-`"),
            ("+main", "invalid --base-ref; value must not start with `+`"),
            ("@main", "invalid --base-ref; value must not start with `@`"),
            (
                "main..next",
                "invalid --base-ref; value must not contain `..`",
            ),
            (
                "main;echo",
                "invalid --base-ref; use only ASCII letters, digits, `/`, `.`, `_`, `-`, `+`, or `@`",
            ),
        ] {
            let mut argv = args([
                "unsafe-review",
                "pr-setup",
                "--repo",
                "tokio-rs/bytes",
                "--number",
                "827",
            ]);
            argv.push(format!("--base-ref={base_ref}"));
            argv.extend(args([
                "--base-sha",
                "245adff079eb0cb1a706d35bab5f68b2d51919f6",
                "--head-sha",
                "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
            ]));

            let err = parse(argv).err().unwrap_or_default();

            assert_eq!(err, expected);
        }
    }

    #[test]
    fn pr_setup_rejects_duplicate_flags() {
        for (flag, first, second) in [
            ("--repo", "tokio-rs/bytes", "tokio-rs/tokio"),
            ("--number", "827", "828"),
            ("--root", "/tmp/bytes", "/tmp/tokio"),
            ("--base-ref", "main", "release+1"),
            (
                "--base-sha",
                "245adff079eb0cb1a706d35bab5f68b2d51919f6",
                "1111111111111111111111111111111111111111",
            ),
            (
                "--head-sha",
                "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
                "2222222222222222222222222222222222222222",
            ),
            (
                "--out-dir",
                "target/external-pilots/bytes-pr827/first-pr",
                "target/external-pilots/bytes-pr828/first-pr",
            ),
            (
                "--diff-out",
                "target/external-pilots/bytes-pr827.diff",
                "target/external-pilots/bytes-pr828.diff",
            ),
        ] {
            let mut argv = args([
                "unsafe-review",
                "pr-setup",
                "--repo",
                "tokio-rs/bytes",
                "--number",
                "827",
                "--base-ref",
                "main",
                "--base-sha",
                "245adff079eb0cb1a706d35bab5f68b2d51919f6",
                "--head-sha",
                "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
            ]);
            argv.push(flag.to_string());
            argv.push(first.to_string());
            argv.push(flag.to_string());
            argv.push(second.to_string());

            let err = parse(argv).err().unwrap_or_default();
            assert_eq!(err, format!("duplicate {flag}"));
        }
    }

    #[test]
    fn pr_setup_rejects_command_injection_tokens() {
        for argv in [
            args([
                "unsafe-review",
                "pr-setup",
                "--repo",
                "tokio-rs/bytes;rm",
                "--number",
                "827",
                "--base-ref",
                "main",
                "--base-sha",
                "245adff079eb0cb1a706d35bab5f68b2d51919f6",
                "--head-sha",
                "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
            ]),
            args([
                "unsafe-review",
                "pr-setup",
                "--repo",
                "tokio-rs/bytes",
                "--number",
                "827",
                "--base-ref",
                "main;echo",
                "--base-sha",
                "245adff079eb0cb1a706d35bab5f68b2d51919f6",
                "--head-sha",
                "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
            ]),
            args([
                "unsafe-review",
                "pr-setup",
                "--repo",
                "tokio-rs/bytes",
                "--number",
                "827",
                "--base-ref",
                "main",
                "--base-sha",
                "245adff079eb0cb1a706d35bab5f68b2d51919f6",
                "--head-sha",
                "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
                "--out-dir",
                "target/`cmd`",
            ]),
            args([
                "unsafe-review",
                "pr-setup",
                "--repo",
                "tokio-rs/bytes",
                "--number",
                "827",
                "--base-ref",
                "main",
                "--base-sha",
                "245adff079eb0cb1a706d35bab5f68b2d51919f6",
                "--head-sha",
                "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
                "--diff-out",
                "target/evil`cmd`.diff",
            ]),
            args([
                "unsafe-review",
                "pr-setup",
                "--repo",
                "tokio-rs/bytes",
                "--number",
                "827",
                "--base-ref",
                "main",
                "--base-sha",
                "245adff079eb0cb1a706d35bab5f68b2d51919f6",
                "--head-sha",
                "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
                "--diff-out",
                "target/$(whoami).diff",
            ]),
        ] {
            let err = parse(argv).err().unwrap_or_default();
            assert!(
                err.contains("invalid --repo")
                    || err.contains("invalid --base-ref")
                    || err.contains("invalid --out-dir")
                    || err.contains("invalid --diff-out"),
                "unexpected error: {err}"
            );
        }
    }

    #[test]
    fn first_pr_rejects_head_sha_without_base_sha() {
        let err = parse(args([
            "unsafe-review",
            "first-pr",
            "--head-sha",
            "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
        ]))
        .err()
        .unwrap_or_default();

        assert!(
            err.contains("--head-sha requires --base-sha"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn first_pr_rejects_head_sha_with_diff() {
        let err = parse(args([
            "unsafe-review",
            "first-pr",
            "--head-sha",
            "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
            "--diff=change.diff",
        ]))
        .err()
        .unwrap_or_default();

        assert_eq!(err, "choose only one of --head-sha or --diff");
    }

    #[test]
    fn first_pr_rejects_base_sha_with_diff() {
        let err = parse(args([
            "unsafe-review",
            "first-pr",
            "--base-sha",
            "245adff079eb0cb1a706d35bab5f68b2d51919f6",
            "--diff=change.diff",
        ]))
        .err()
        .unwrap_or_default();

        assert_eq!(err, "choose only one of --base-sha or --diff");
    }

    #[test]
    fn first_pr_rejects_invalid_exact_sha() {
        let err = parse(args([
            "unsafe-review",
            "first-pr",
            "--base-sha",
            "origin/main",
        ]))
        .err()
        .unwrap_or_default();

        assert!(
            err.contains("invalid --base-sha `origin/main`"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn first_pr_rejects_duplicate_head_sha() {
        let err = parse(args([
            "unsafe-review",
            "first-pr",
            "--base-sha",
            "245adff079eb0cb1a706d35bab5f68b2d51919f6",
            "--head-sha",
            "2f6852ec5295160bc4f1e687ea19847f9cd4e665",
            "--head-sha=3f6852ec5295160bc4f1e687ea19847f9cd4e665",
        ]))
        .err()
        .unwrap_or_default();

        assert_eq!(err, "duplicate --head-sha");
    }

    #[test]
    fn first_pr_rejects_duplicate_base_sha() {
        let err = parse(args([
            "unsafe-review",
            "first-pr",
            "--base-sha",
            "245adff079eb0cb1a706d35bab5f68b2d51919f6",
            "--base-sha=2f6852ec5295160bc4f1e687ea19847f9cd4e665",
        ]))
        .err()
        .unwrap_or_default();

        assert_eq!(err, "duplicate --base-sha");
    }

    #[test]
    fn parse_pr_alias_help_routes_to_first_pr_help() {
        // `pr --help` must show the first-pr subcommand help, not the generic help.
        let result = parse(args(["unsafe-review", "pr", "--help"]));
        assert_eq!(
            result,
            Ok(Command::SubcommandHelp(SubcommandHelpTarget::FirstPr))
        );
    }

    #[test]
    fn first_pr_rejects_out_and_suggests_out_dir() {
        // Regression test for EffortlessMetrics/unsafe-review#531: `--out` is
        // a `check`/`repo` flag; `first-pr` uses `--out-dir`. The parser must
        // reject `--out` with a suggestion rather than silently consuming it.
        let space_form = parse(args([
            "unsafe-review",
            "first-pr",
            "--diff=change.diff",
            "--out",
            "/tmp/sensor-dir",
        ]));
        let equals_form = parse(args([
            "unsafe-review",
            "first-pr",
            "--diff=change.diff",
            "--out=/tmp/sensor-dir",
        ]));

        for result in [space_form, equals_form] {
            let err = result.err().unwrap_or_default();
            assert!(
                err.contains("--out"),
                "error must name the unknown flag: {err}"
            );
            assert!(
                err.contains("--out-dir"),
                "error must suggest --out-dir: {err}"
            );
        }
    }

    #[test]
    fn first_pr_rejects_format_flag() {
        // Generalizes #531: `--format` belongs to `check`/`repo`; `first-pr`
        // always writes a full advisory artifact bundle and never honors it.
        let space_form = parse(args([
            "unsafe-review",
            "first-pr",
            "--diff=change.diff",
            "--format",
            "json",
        ]));
        let equals_form = parse(args([
            "unsafe-review",
            "first-pr",
            "--diff=change.diff",
            "--format=json",
        ]));
        let json_shorthand = parse(args([
            "unsafe-review",
            "first-pr",
            "--diff=change.diff",
            "--json",
        ]));
        let markdown_shorthand = parse(args([
            "unsafe-review",
            "first-pr",
            "--diff=change.diff",
            "--markdown",
        ]));

        for result in [space_form, equals_form, json_shorthand, markdown_shorthand] {
            let err = result.err().unwrap_or_default();
            assert!(
                !err.is_empty(),
                "first-pr must reject --format/--json/--markdown"
            );
            assert!(
                err.contains("check") || err.contains("repo"),
                "error must mention `check`/`repo` subcommands: {err}"
            );
        }
    }

    #[test]
    fn first_pr_rejects_policy_flag() {
        // Generalizes #531: `--policy` belongs to `check`/`repo`; `first-pr`
        // is always advisory-only and never honors the --policy flag.
        let space_form = parse(args([
            "unsafe-review",
            "first-pr",
            "--diff=change.diff",
            "--policy",
            "no-new-debt",
        ]));
        let equals_form = parse(args([
            "unsafe-review",
            "first-pr",
            "--diff=change.diff",
            "--policy=no-new-debt",
        ]));

        for result in [space_form, equals_form] {
            let err = result.err().unwrap_or_default();
            assert!(!err.is_empty(), "first-pr must reject --policy");
            assert!(
                err.contains("check") || err.contains("repo"),
                "error must mention `check`/`repo` subcommands: {err}"
            );
        }
    }

    #[test]
    fn parses_comment_plan_format_for_check() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "check", "--format", "comment-plan"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert_eq!(options.format, Format::CommentPlan);
        Ok(())
    }

    #[test]
    fn parses_lsp_command() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "lsp"]))?;
        assert_eq!(command, Command::Lsp);
        Ok(())
    }

    #[test]
    fn parses_lsp_format_for_check() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "check", "--format", "lsp"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert_eq!(options.format, Format::Lsp);
        Ok(())
    }

    #[test]
    fn parses_witness_plan_format_for_check() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "check", "--format", "witness-plan"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert_eq!(options.format, Format::WitnessPlan);
        Ok(())
    }

    #[test]
    fn parses_no_new_debt_policy_for_check() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "check", "--policy", "no-new-debt"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };
        assert_eq!(options.policy, PolicyMode::NoNewDebt);
        Ok(())
    }

    #[test]
    fn rejects_unimplemented_blocking_policy() {
        let command = parse(args(["unsafe-review", "check", "--policy=blocking"]));

        assert_eq!(
            command,
            Err("blocking policy is not implemented".to_string())
        );
    }

    #[test]
    fn parses_equals_style_artifact_flags_for_check() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "check",
            "--root=fixtures/raw_pointer_deref",
            "--diff=-",
            "--format=sarif",
            "--out=target/unsafe-review/cards.sarif",
            "--max-cards=7",
        ]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };

        assert_eq!(options.root, PathBuf::from("fixtures/raw_pointer_deref"));
        assert_eq!(options.diff, Some(DiffInput::Stdin));
        assert_eq!(options.format, Format::Sarif);
        assert_eq!(
            options.out,
            Some(PathBuf::from("target/unsafe-review/cards.sarif"))
        );
        assert_eq!(options.max_cards, Some(7));
        Ok(())
    }

    #[test]
    fn parses_stdin_diff_for_check() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "check", "--diff", "-", "--json"]))?;
        let Command::Check(options) = command else {
            return Err("expected check command".to_string());
        };

        assert_eq!(options.diff, Some(DiffInput::Stdin));
        assert_eq!(options.format, Format::Json);
        Ok(())
    }

    #[test]
    fn rejects_conflicting_diff_sources_for_check() {
        let command = parse(args([
            "unsafe-review",
            "check",
            "--base",
            "origin/main",
            "--diff",
            "change.diff",
        ]));

        assert_eq!(
            command,
            Err("choose only one of --base or --diff".to_string())
        );
    }

    #[test]
    fn rejects_missing_values_when_next_argument_is_a_flag() {
        let diff = parse(args(["unsafe-review", "check", "--diff", "--json"]));
        let format = parse(args(["unsafe-review", "check", "--format", "--out"]));

        assert_eq!(diff, Err("missing value for --diff".to_string()));
        assert_eq!(format, Err("missing value for --format".to_string()));
    }

    #[test]
    fn parses_context_json_alias() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "context", "--json", "UR-card"]))?;

        assert_eq!(
            command,
            Command::Context {
                root: PathBuf::from("."),
                query: ContextQuery::CardId("UR-card".to_string()),
            }
        );
        Ok(())
    }

    #[test]
    fn parses_scope_defaults_to_worktree_human() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "scope"]))?;
        let Command::Scope(options) = command else {
            return Err("expected scope command".to_string());
        };
        assert_eq!(options.scope, ScopeSelect::Worktree);
        assert_eq!(options.format, Format::Human);
        assert_eq!(options.root, PathBuf::from("."));
        Ok(())
    }

    #[test]
    fn parses_scope_staged_json() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "scope",
            "--staged",
            "--format",
            "json",
        ]))?;
        let Command::Scope(options) = command else {
            return Err("expected scope command".to_string());
        };
        assert_eq!(options.scope, ScopeSelect::Staged);
        assert_eq!(options.format, Format::Json);
        Ok(())
    }

    #[test]
    fn parses_scope_base_as_commit_range() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "scope",
            "--base",
            "origin/main",
            "--head",
            "HEAD",
        ]))?;
        let Command::Scope(options) = command else {
            return Err("expected scope command".to_string());
        };
        assert_eq!(options.scope, ScopeSelect::CommitRange);
        assert_eq!(options.base, Some("origin/main".to_string()));
        assert_eq!(options.head, Some("HEAD".to_string()));
        Ok(())
    }

    #[test]
    fn rejects_scope_flag_conflicts() {
        let both_scopes = parse(args(["unsafe-review", "scope", "--staged", "--unstaged"]));
        assert_eq!(
            both_scopes,
            Err("only one of --staged, --unstaged, --worktree may be given".to_string())
        );
        let base_with_scope = parse(args([
            "unsafe-review",
            "scope",
            "--staged",
            "--base",
            "main",
        ]));
        assert_eq!(
            base_with_scope,
            Err("--base selects a commit range and cannot be combined with --staged, --unstaged, or --worktree".to_string())
        );
        let head_without_base = parse(args(["unsafe-review", "scope", "--head", "HEAD"]));
        assert_eq!(
            head_without_base,
            Err("--head needs --base: a range head without a base is not a scope".to_string())
        );
        let bad_format = parse(args(["unsafe-review", "scope", "--format", "sarif"]));
        assert_eq!(
            bad_format,
            Err(
                "unsupported scope format `sarif`; scope projects `human` and `json` only"
                    .to_string()
            )
        );
    }

    #[test]
    fn parses_environment_defaults() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "environment"]))?;
        let Command::Environment(options) = command else {
            return Err("expected environment command".to_string());
        };
        assert_eq!(options.root, PathBuf::from("."));
        assert_eq!(options.features, EnvFeatureSelect::Default);
        assert!(options.probe_toolchain);
        assert!(options.expand_members);
        assert_eq!(options.format, Format::Human);
        Ok(())
    }

    #[test]
    fn parses_environment_explicit_features_json() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "environment",
            "--features",
            "fast, checked",
            "--format",
            "json",
        ]))?;
        let Command::Environment(options) = command else {
            return Err("expected environment command".to_string());
        };
        assert_eq!(
            options.features,
            EnvFeatureSelect::Explicit(vec!["fast".to_string(), "checked".to_string()])
        );
        assert_eq!(options.format, Format::Json);
        Ok(())
    }

    #[test]
    fn rejects_environment_feature_conflicts() {
        let both = parse(args([
            "unsafe-review",
            "environment",
            "--features",
            "fast",
            "--all-features",
        ]));
        assert_eq!(
            both,
            Err(
                "only one of --features, --all-features, --no-default-features may be given"
                    .to_string()
            )
        );
        let bad_format = parse(args(["unsafe-review", "environment", "--format", "sarif"]));
        assert_eq!(
            bad_format,
            Err(
                "unsupported environment format `sarif`; environment projects `human` and `json` only"
                    .to_string()
            )
        );
        let unknown = parse(args(["unsafe-review", "environment", "--target", "x"]));
        assert_eq!(
            unknown,
            Err("unknown environment argument `--target`".to_string())
        );
        let leading_eq = parse(args([
            "unsafe-review",
            "environment",
            "--features",
            "=fast",
        ]));
        assert_eq!(
            leading_eq,
            Err(
                "missing value for --features (got `=fast`; expected `--features <a,b>` or `--features=<a,b>`)"
                    .to_string()
            )
        );
    }

    #[test]
    fn parses_outcome_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "outcome",
            "--before",
            "target/before.json",
            "--after=target/after.json",
            "--format",
            "markdown",
            "--out",
            "target/outcome.md",
        ]))?;

        let Command::Outcome(options) = command else {
            return Err("expected outcome command".to_string());
        };
        assert_eq!(options.before, PathBuf::from("target/before.json"));
        assert_eq!(options.after, PathBuf::from("target/after.json"));
        assert_eq!(options.format, Format::Markdown);
        assert_eq!(options.out, Some(PathBuf::from("target/outcome.md")));
        Ok(())
    }

    #[test]
    fn outcome_rejects_non_outcome_format() {
        let command = parse(args([
            "unsafe-review",
            "outcome",
            "--before",
            "target/before.json",
            "--after",
            "target/after.json",
            "--format",
            "sarif",
        ]));

        assert_eq!(
            command,
            Err("outcome only supports json or markdown output, got `sarif`".to_string())
        );
    }

    #[test]
    fn outcome_requires_before_and_after() {
        let command = parse(args([
            "unsafe-review",
            "outcome",
            "--before",
            "before.json",
        ]));

        assert_eq!(command, Err("missing value for --after".to_string()));
    }

    #[test]
    fn explain_defaults_to_markdown_format() -> Result<(), String> {
        let explain = parse(args(["unsafe-review", "explain", "UR-card"]))?;
        assert_eq!(
            explain,
            Command::Explain {
                root: PathBuf::from("."),
                id: "UR-card".to_string(),
                format: Format::Markdown,
            }
        );
        Ok(())
    }

    #[test]
    fn parses_equals_style_explain_and_context_flags() -> Result<(), String> {
        let explain = parse(args([
            "unsafe-review",
            "explain",
            "--root=fixtures/raw_pointer_deref",
            "--format=json",
            "UR-card",
        ]))?;
        assert_eq!(
            explain,
            Command::Explain {
                root: PathBuf::from("fixtures/raw_pointer_deref"),
                id: "UR-card".to_string(),
                format: Format::Json,
            }
        );

        let context = parse(args([
            "unsafe-review",
            "context",
            "--root=fixtures/raw_pointer_deref",
            "--format=json",
            "UR-card",
        ]))?;
        assert_eq!(
            context,
            Command::Context {
                root: PathBuf::from("fixtures/raw_pointer_deref"),
                query: ContextQuery::CardId("UR-card".to_string()),
            }
        );
        Ok(())
    }

    #[test]
    fn parses_equals_style_doctor_and_badges_flags() -> Result<(), String> {
        let doctor = parse(args(["unsafe-review", "doctor", "--root=fixtures"]))?;
        assert_eq!(
            doctor,
            Command::Doctor {
                root: PathBuf::from("fixtures"),
            }
        );

        let badges = parse(args([
            "unsafe-review",
            "badges",
            "--root=fixtures",
            "--out=target/badges",
        ]))?;
        assert_eq!(
            badges,
            Command::Badges {
                root: PathBuf::from("fixtures"),
                out: PathBuf::from("target/badges"),
            }
        );
        Ok(())
    }

    #[test]
    fn rejects_non_json_context_format() {
        let command = parse(args([
            "unsafe-review",
            "context",
            "--format",
            "markdown",
            "UR-card",
        ]));

        assert_eq!(
            command,
            Err("context only supports json output".to_string())
        );
    }

    #[test]
    fn rejects_duplicate_card_ids() {
        let explain = parse(args(["unsafe-review", "explain", "UR-one", "UR-two"]));
        let context = parse(args(["unsafe-review", "context", "UR-one", "UR-two"]));

        assert_eq!(explain, Err("expected exactly one card id".to_string()));
        assert_eq!(context, Err("expected exactly one card id".to_string()));
    }

    #[test]
    fn parses_context_file_range() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "context",
            "--file",
            "src/lib.rs",
            "--lines",
            "10-20",
            "--json",
        ]))?;
        assert_eq!(
            command,
            Command::Context {
                root: PathBuf::from("."),
                query: ContextQuery::FileRange {
                    file: PathBuf::from("src/lib.rs"),
                    line_start: 10,
                    line_end: 20,
                    changed_only: false,
                },
            }
        );
        Ok(())
    }

    #[test]
    fn parses_context_file_range_changed_only() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "context",
            "--root",
            "fixtures/raw_pointer_alignment",
            "--file=src/lib.rs",
            "--lines=5-15",
            "--changed-only",
            "--json",
        ]))?;
        assert_eq!(
            command,
            Command::Context {
                root: PathBuf::from("fixtures/raw_pointer_alignment"),
                query: ContextQuery::FileRange {
                    file: PathBuf::from("src/lib.rs"),
                    line_start: 5,
                    line_end: 15,
                    changed_only: true,
                },
            }
        );
        Ok(())
    }

    #[test]
    fn rejects_context_file_without_lines() {
        let command = parse(args(["unsafe-review", "context", "--file", "src/lib.rs"]));
        assert_eq!(
            command,
            Err("context: --file requires --lines Y-Z".to_string())
        );
    }

    #[test]
    fn rejects_context_lines_without_file() {
        let command = parse(args(["unsafe-review", "context", "--lines", "10-20"]));
        assert_eq!(command, Err("context: --lines requires --file".to_string()));
    }

    #[test]
    fn rejects_context_file_and_card_id_together() {
        let command = parse(args([
            "unsafe-review",
            "context",
            "--file",
            "src/lib.rs",
            "--lines",
            "10-20",
            "UR-card",
        ]));
        assert_eq!(
            command,
            Err("context: use either a card-id or --file/--lines, not both".to_string())
        );
    }

    #[test]
    fn rejects_context_changed_only_without_file() {
        let command = parse(args([
            "unsafe-review",
            "context",
            "--changed-only",
            "UR-card",
        ]));
        assert_eq!(
            command,
            Err("context: --changed-only requires --file and --lines".to_string())
        );
    }

    #[test]
    fn rejects_invalid_line_range_formats() {
        let bad_range = parse(args([
            "unsafe-review",
            "context",
            "--file",
            "src/lib.rs",
            "--lines",
            "abc-20",
        ]));
        assert!(
            bad_range
                .err()
                .unwrap_or_default()
                .contains("not a positive integer"),
            "expected parse error for non-numeric start"
        );

        let reversed = parse(args([
            "unsafe-review",
            "context",
            "--file",
            "src/lib.rs",
            "--lines",
            "20-10",
        ]));
        assert_eq!(
            reversed,
            Err("invalid --lines value `20-10`: start 20 is after end 10".to_string())
        );
    }

    #[test]
    fn parses_confirm_command_with_allow_heavy_opt_in() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "confirm",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--allow-heavy",
            "--root=fixtures/raw_pointer_alignment",
            "--author",
            "core/fixtures",
            "--expires-at=2026-09-18",
            "--timeout-seconds=120",
            "--command",
            "cargo +nightly miri test read_header",
            "--out",
            "target/confirm-receipt.json",
        ]))?;

        let Command::Confirm(options) = command else {
            return Err("expected confirm command".to_string());
        };
        assert_eq!(
            options.card_id,
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1"
        );
        assert_eq!(
            options.root,
            PathBuf::from("fixtures/raw_pointer_alignment")
        );
        assert_eq!(options.author, "core/fixtures");
        assert_eq!(options.expires_at.as_deref(), Some("2026-09-18"));
        assert_eq!(options.timeout_seconds, 120);
        assert_eq!(
            options.command.as_deref(),
            Some("cargo +nightly miri test read_header")
        );
        assert_eq!(
            options.out,
            Some(PathBuf::from("target/confirm-receipt.json"))
        );
        Ok(())
    }

    #[test]
    fn confirm_defaults_timeout_to_600_seconds() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "confirm",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--allow-heavy",
            "--author=core/fixtures",
        ]))?;

        let Command::Confirm(options) = command else {
            return Err("expected confirm command".to_string());
        };
        assert_eq!(options.timeout_seconds, 600);
        assert_eq!(options.expires_at, None);
        assert_eq!(options.command, None);
        assert_eq!(options.out, None);
        Ok(())
    }

    #[test]
    fn confirm_refuses_without_allow_heavy_opt_in() {
        let command = parse(args([
            "unsafe-review",
            "confirm",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--author",
            "core/fixtures",
        ]));

        let err = command.err().unwrap_or_default();
        assert!(err.contains("only with the explicit --allow-heavy opt-in"));
        assert!(err.contains("unsafe-review never executes witnesses by default"));
        assert!(err.contains("--dry-run to preview"));
    }

    #[test]
    fn confirm_dry_run_needs_neither_allow_heavy_nor_author() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "confirm",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--dry-run",
            "--root=fixtures/raw_pointer_alignment",
        ]))?;

        let Command::Confirm(options) = command else {
            return Err("expected confirm command".to_string());
        };
        assert!(options.dry_run);
        assert_eq!(options.author, "");
        assert_eq!(options.timeout_seconds, 600);
        Ok(())
    }

    #[test]
    fn confirm_rejects_dry_run_combined_with_allow_heavy() {
        let command = parse(args([
            "unsafe-review",
            "confirm",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--dry-run",
            "--allow-heavy",
            "--author=core/fixtures",
        ]));

        let err = command.err().unwrap_or_default();
        assert!(err.contains("choose only one of --dry-run or --allow-heavy"));
    }

    #[test]
    fn confirm_requires_author_for_accountability() {
        let command = parse(args([
            "unsafe-review",
            "confirm",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--allow-heavy",
        ]));

        let err = command.err().unwrap_or_default();
        assert!(err.contains("confirm requires --author"));
        assert!(err.contains("accountability"));
    }

    #[test]
    fn confirm_rejects_conflicting_diff_sources() {
        let command = parse(args([
            "unsafe-review",
            "confirm",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--allow-heavy",
            "--author=core/fixtures",
            "--base",
            "origin/main",
            "--diff",
            "change.diff",
        ]));

        assert_eq!(
            command,
            Err("choose only one of --base or --diff".to_string())
        );
    }

    #[test]
    fn parses_receipt_template_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "template",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--tool=miri",
            "--strength=ran",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at=2026-08-18",
            "--summary",
            "focused witness passed",
            "--command",
            "cargo +nightly miri test read_header",
            "--limitation",
            "fixture only",
            "--out",
            "target/receipt.json",
        ]))?;

        let Command::ReceiptTemplate(options) = command else {
            return Err("expected receipt template command".to_string());
        };
        assert_eq!(options.tool, "miri");
        assert_eq!(options.strength, "ran");
        assert_eq!(options.author, "core/fixtures");
        assert_eq!(options.recorded_at, "2026-05-18T00:00:00Z");
        assert_eq!(options.expires_at, "2026-08-18");
        assert_eq!(options.summary.as_deref(), Some("focused witness passed"));
        assert_eq!(
            options.command.as_deref(),
            Some("cargo +nightly miri test read_header")
        );
        assert_eq!(options.limitations, vec!["fixture only".to_string()]);
        assert_eq!(options.out, Some(PathBuf::from("target/receipt.json")));
        Ok(())
    }

    #[test]
    fn parses_receipt_import_miri_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-miri",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--log",
            "fixtures/raw_pointer_alignment_receipted/miri.success.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
            "--command",
            "cargo +nightly miri test read_header",
            "--limitation",
            "fixture only",
            "--out",
            "target/miri.json",
        ]))?;

        let Command::ReceiptImportMiri(options) = command else {
            return Err("expected receipt import-miri command".to_string());
        };
        assert_eq!(
            options.card_id,
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1"
        );
        assert_eq!(
            options.log,
            PathBuf::from("fixtures/raw_pointer_alignment_receipted/miri.success.log")
        );
        assert_eq!(options.author, "core/fixtures");
        assert_eq!(options.command, "cargo +nightly miri test read_header");
        assert_eq!(options.limitations, vec!["fixture only".to_string()]);
        Ok(())
    }

    #[test]
    fn parses_receipt_import_careful_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-careful",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--log",
            "fixtures/raw_pointer_alignment_receipted/careful.success.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
            "--command",
            "cargo +nightly careful test read_header",
            "--limitation",
            "fixture only",
            "--out",
            "target/careful.json",
        ]))?;

        let Command::ReceiptImportCareful(options) = command else {
            return Err("expected receipt import-careful command".to_string());
        };
        assert_eq!(
            options.card_id,
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1"
        );
        assert_eq!(
            options.log,
            PathBuf::from("fixtures/raw_pointer_alignment_receipted/careful.success.log")
        );
        assert_eq!(options.author, "core/fixtures");
        assert_eq!(options.command, "cargo +nightly careful test read_header");
        assert_eq!(options.limitations, vec!["fixture only".to_string()]);
        Ok(())
    }

    #[test]
    fn parses_receipt_import_cargo_careful_alias() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-cargo-careful",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--log=fixtures/raw_pointer_alignment_receipted/careful.success.log",
            "--author=core/fixtures",
            "--recorded-at=2026-05-18T00:00:00Z",
            "--expires-at=2026-08-18",
            "--command=cargo +nightly careful test read_header",
        ]))?;

        let Command::ReceiptImportCareful(options) = command else {
            return Err("expected receipt import-careful command".to_string());
        };
        assert_eq!(options.author, "core/fixtures");
        assert_eq!(options.command, "cargo +nightly careful test read_header");
        Ok(())
    }

    #[test]
    fn parses_receipt_import_sanitizer_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-sanitizer",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--tool",
            "asan",
            "--log",
            "fixtures/raw_pointer_alignment_receipted/asan.success.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
            "--command",
            "RUSTFLAGS='-Z sanitizer=address' cargo +nightly test read_header",
            "--limitation",
            "fixture only",
            "--out",
            "target/asan.json",
        ]))?;

        let Command::ReceiptImportSanitizer(options) = command else {
            return Err("expected receipt import-sanitizer command".to_string());
        };
        assert_eq!(
            options.card_id,
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1"
        );
        assert_eq!(options.tool.as_deref(), Some("asan"));
        assert_eq!(
            options.log,
            PathBuf::from("fixtures/raw_pointer_alignment_receipted/asan.success.log")
        );
        assert_eq!(options.author, "core/fixtures");
        assert_eq!(
            options.command,
            "RUSTFLAGS='-Z sanitizer=address' cargo +nightly test read_header"
        );
        assert_eq!(options.limitations, vec!["fixture only".to_string()]);
        Ok(())
    }

    #[test]
    fn parses_receipt_import_concurrency_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-concurrency",
            "UR-unsafe-impl-send-src-lib-rs-sharedcell-unsafe_impl_send-unsafe_impl_send_sync-unsafe-impl-send-sync-e915d3491163-send_sync_invariant-c1",
            "--tool",
            "loom",
            "--log",
            "fixtures/unsafe_impl_send/loom.success.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
            "--command",
            "cargo test shared_cell_loom -- --nocapture",
            "--limitation",
            "fixture only",
            "--out",
            "target/loom.json",
        ]))?;

        let Command::ReceiptImportConcurrency(options) = command else {
            return Err("expected receipt import-concurrency command".to_string());
        };
        assert_eq!(
            options.card_id,
            "UR-unsafe-impl-send-src-lib-rs-sharedcell-unsafe_impl_send-unsafe_impl_send_sync-unsafe-impl-send-sync-e915d3491163-send_sync_invariant-c1"
        );
        assert_eq!(options.tool.as_deref(), Some("loom"));
        assert_eq!(
            options.log,
            PathBuf::from("fixtures/unsafe_impl_send/loom.success.log")
        );
        assert_eq!(options.author, "core/fixtures");
        assert_eq!(
            options.command,
            "cargo test shared_cell_loom -- --nocapture"
        );
        assert_eq!(options.limitations, vec!["fixture only".to_string()]);
        Ok(())
    }

    #[test]
    fn parses_receipt_import_proof_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-proof",
            "UR-transmute-invalid-value-src-lib-rs-byte-to-bool-operation-transmute-u8-bool-bdefdb7b6120-invalid_value-c1",
            "--tool",
            "kani",
            "--log",
            "fixtures/transmute_invalid_value/kani.success.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
            "--command",
            "cargo kani --harness byte_to_bool_harness",
            "--limitation",
            "fixture only",
            "--out",
            "target/kani.json",
        ]))?;

        let Command::ReceiptImportProof(options) = command else {
            return Err("expected receipt import-proof command".to_string());
        };
        assert_eq!(
            options.card_id,
            "UR-transmute-invalid-value-src-lib-rs-byte-to-bool-operation-transmute-u8-bool-bdefdb7b6120-invalid_value-c1"
        );
        assert_eq!(options.tool.as_deref(), Some("kani"));
        assert_eq!(
            options.log,
            PathBuf::from("fixtures/transmute_invalid_value/kani.success.log")
        );
        assert_eq!(options.author, "core/fixtures");
        assert_eq!(options.command, "cargo kani --harness byte_to_bool_harness");
        assert_eq!(options.limitations, vec!["fixture only".to_string()]);
        Ok(())
    }

    #[test]
    fn receipt_import_miri_requires_command() {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-miri",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--log",
            "miri.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
        ]));

        assert_eq!(command, Err("missing value for --command".to_string()));
    }

    #[test]
    fn receipt_import_careful_requires_command() {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-careful",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--log",
            "careful.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
        ]));

        assert_eq!(command, Err("missing value for --command".to_string()));
    }

    #[test]
    fn receipt_import_sanitizer_requires_tool() {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-sanitizer",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--log",
            "asan.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
            "--command",
            "RUSTFLAGS='-Z sanitizer=address' cargo +nightly test read_header",
        ]));

        assert_eq!(command, Err("missing value for --tool".to_string()));
    }

    #[test]
    fn receipt_import_concurrency_requires_tool() {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-concurrency",
            "UR-unsafe-impl-send-src-lib-rs-sharedcell-unsafe_impl_send-unsafe_impl_send_sync-unsafe-impl-send-sync-e915d3491163-send_sync_invariant-c1",
            "--log",
            "loom.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
            "--command",
            "cargo test shared_cell_loom -- --nocapture",
        ]));

        assert_eq!(command, Err("missing value for --tool".to_string()));
    }

    #[test]
    fn receipt_import_proof_requires_tool() {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "import-proof",
            "UR-transmute-invalid-value-src-lib-rs-byte-to-bool-operation-transmute-u8-bool-bdefdb7b6120-invalid_value-c1",
            "--log",
            "kani.log",
            "--author",
            "core/fixtures",
            "--recorded-at",
            "2026-05-18T00:00:00Z",
            "--expires-at",
            "2026-08-18",
            "--command",
            "cargo kani --harness byte_to_bool_harness",
        ]));

        assert_eq!(command, Err("missing value for --tool".to_string()));
    }

    #[test]
    fn receipt_template_requires_metadata() {
        let command = parse(args([
            "unsafe-review",
            "receipt-template",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "--tool",
            "miri",
        ]));

        assert_eq!(command, Err("missing value for --strength".to_string()));
    }

    #[test]
    fn parses_receipt_validate_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "validate",
            "--root=fixtures/raw_pointer_alignment_receipted",
        ]))?;

        assert_eq!(
            command,
            Command::ReceiptValidate {
                root: PathBuf::from("fixtures/raw_pointer_alignment_receipted"),
            }
        );
        Ok(())
    }

    #[test]
    fn parses_receipt_audit_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "audit",
            "--root=fixtures/raw_pointer_alignment_receipted",
            "--diff=change.diff",
            "--format=markdown",
            "--out=target/receipt-audit.md",
            "--max-cards=5",
        ]))?;

        let Command::ReceiptAudit(options) = command else {
            return Err("expected receipt audit command".to_string());
        };
        assert_eq!(
            options.root,
            PathBuf::from("fixtures/raw_pointer_alignment_receipted")
        );
        assert_eq!(
            options.diff,
            Some(DiffInput::File(PathBuf::from("change.diff")))
        );
        assert_eq!(options.format, Format::Markdown);
        assert_eq!(options.out, Some(PathBuf::from("target/receipt-audit.md")));
        assert_eq!(options.max_cards, Some(5));
        Ok(())
    }

    #[test]
    fn receipt_audit_rejects_non_audit_format() {
        let command = parse(args([
            "unsafe-review",
            "receipt",
            "audit",
            "--format=sarif",
        ]));

        assert_eq!(
            command,
            Err("receipt audit only supports json or markdown output, got `sarif`".to_string())
        );
    }

    #[test]
    fn receipt_audit_rejects_explicit_human_format() {
        // Regression test: explicit `--format human` must error, not silently convert to json.
        // Matches the behaviour of `policy report`, which also rejects explicit human.
        let equals_form = parse(args([
            "unsafe-review",
            "receipt",
            "audit",
            "--format=human",
        ]));
        let space_form = parse(args([
            "unsafe-review",
            "receipt",
            "audit",
            "--format",
            "human",
        ]));

        for result in [equals_form, space_form] {
            let err = result.err().unwrap_or_default();
            assert!(
                err.contains("receipt audit only supports json or markdown output"),
                "error must name the command and supported formats: {err}"
            );
            assert!(
                err.contains("human"),
                "error must name the rejected value: {err}"
            );
        }
    }

    #[test]
    fn receipt_audit_defaults_to_json_without_explicit_format() -> Result<(), String> {
        // Default (no --format flag) must stay json, not error.
        let command = parse(args(["unsafe-review", "receipt", "audit"]))?;

        let Command::ReceiptAudit(options) = command else {
            return Err("expected receipt audit command".to_string());
        };
        assert_eq!(
            options.format,
            Format::Json,
            "default format must be json when --format is omitted"
        );
        Ok(())
    }

    #[test]
    fn receipt_audit_accepts_explicit_supported_formats() -> Result<(), String> {
        // Explicit --format json and --format markdown must both succeed.
        let json_form = parse(args(["unsafe-review", "receipt", "audit", "--format=json"]))?;
        let markdown_form = parse(args([
            "unsafe-review",
            "receipt",
            "audit",
            "--format=markdown",
        ]))?;

        let Command::ReceiptAudit(json_options) = json_form else {
            return Err("expected receipt audit command".to_string());
        };
        let Command::ReceiptAudit(md_options) = markdown_form else {
            return Err("expected receipt audit command".to_string());
        };
        assert_eq!(json_options.format, Format::Json);
        assert_eq!(md_options.format, Format::Markdown);
        Ok(())
    }

    #[test]
    fn parses_policy_report_command() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "policy",
            "report",
            "--root=fixtures/raw_pointer_alignment",
            "--diff=change.diff",
            "--format=markdown",
            "--out=target/policy-report.md",
            "--max-cards=5",
        ]))?;

        let Command::PolicyReport(options) = command else {
            return Err("expected policy report command".to_string());
        };
        assert_eq!(
            options.root,
            PathBuf::from("fixtures/raw_pointer_alignment")
        );
        assert_eq!(
            options.diff,
            Some(DiffInput::File(PathBuf::from("change.diff")))
        );
        assert_eq!(options.format, Format::Markdown);
        assert_eq!(options.out, Some(PathBuf::from("target/policy-report.md")));
        assert_eq!(options.max_cards, Some(5));
        Ok(())
    }

    #[test]
    fn policy_report_defaults_to_json_and_stays_advisory() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "policy", "report"]))?;

        let Command::PolicyReport(options) = command else {
            return Err("expected policy report command".to_string());
        };
        assert_eq!(options.format, Format::Json);
        assert_eq!(options.policy, PolicyMode::Advisory);
        Ok(())
    }

    #[test]
    fn policy_report_accepts_markdown_alias() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "policy", "report", "--format=md"]))?;

        let Command::PolicyReport(options) = command else {
            return Err("expected policy report command".to_string());
        };
        assert_eq!(options.format, Format::Markdown);
        Ok(())
    }

    #[test]
    fn policy_report_rejects_non_report_format() {
        let command = parse(args([
            "unsafe-review",
            "policy",
            "report",
            "--format=sarif",
        ]));

        assert_eq!(
            command,
            Err("policy report only supports json or markdown output, got `sarif`".to_string())
        );
    }

    #[test]
    fn policy_report_rejects_explicit_human_format() {
        let command = parse(args([
            "unsafe-review",
            "policy",
            "report",
            "--format=human",
        ]));

        assert_eq!(
            command,
            Err("policy report only supports json or markdown output, got `human`".to_string())
        );
    }

    #[test]
    fn policy_report_rejects_non_advisory_policy() {
        let command = parse(args([
            "unsafe-review",
            "policy",
            "report",
            "--policy=no-new-debt",
        ]));

        assert_eq!(command, Err("policy report is advisory-only".to_string()));
    }

    #[test]
    fn parse_format_unknown_value_lists_valid_values() {
        let err = parse_format("bogus").err().unwrap_or_default();
        assert!(err.contains("unknown format `bogus`"), "{err}");
        for value in &[
            "human",
            "json",
            "markdown",
            "pr-summary",
            "github-summary",
            "sarif",
            "comment-plan",
            "lsp",
            "witness-plan",
        ] {
            assert!(err.contains(value), "missing `{value}` in error: {err}");
        }
    }

    #[test]
    fn parse_policy_unknown_value_lists_valid_values() {
        let err = parse_policy("bogus").err().unwrap_or_default();
        assert!(err.contains("unknown policy `bogus`"), "{err}");
        for value in &["advisory", "no-new-debt"] {
            assert!(err.contains(value), "missing `{value}` in error: {err}");
        }
    }

    fn args<const N: usize>(values: [&str; N]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn parses_baseline_status_defaults_to_human_format() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "baseline", "status"]))?;
        let Command::Baseline(BaselineCommand::Status(options)) = command else {
            return Err("expected baseline status command".to_string());
        };
        assert_eq!(options.root, PathBuf::from("."));
        assert_eq!(options.format, Format::Human);
        Ok(())
    }

    #[test]
    fn parses_baseline_init_preview_and_json_format() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "baseline",
            "init",
            "--dry-run",
            "--format",
            "json",
        ]))?;
        let Command::Baseline(BaselineCommand::Init(options)) = command else {
            return Err("expected baseline init command".to_string());
        };
        assert!(options.dry_run);
        assert_eq!(options.format, Format::Json);
        Ok(())
    }

    #[test]
    fn baseline_init_rejects_non_human_json_format() {
        let err = parse(args([
            "unsafe-review",
            "baseline",
            "init",
            "--format",
            "sarif",
        ]))
        .err()
        .unwrap_or_default();
        assert!(
            err.contains("baseline init only supports human or json output"),
            "{err}"
        );
    }

    #[test]
    fn parses_baseline_status_root_and_json_format() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "baseline",
            "status",
            "--root",
            "fixtures/example",
            "--format",
            "json",
        ]))?;
        let Command::Baseline(BaselineCommand::Status(options)) = command else {
            return Err("expected baseline status command".to_string());
        };
        assert_eq!(options.root, PathBuf::from("fixtures/example"));
        assert_eq!(options.format, Format::Json);
        Ok(())
    }

    #[test]
    fn parses_baseline_status_json_flag_shorthand() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "baseline", "status", "--json"]))?;
        let Command::Baseline(BaselineCommand::Status(options)) = command else {
            return Err("expected baseline status command".to_string());
        };
        assert_eq!(options.format, Format::Json);
        Ok(())
    }

    #[test]
    fn baseline_status_rejects_non_human_json_format() {
        let err = parse(args([
            "unsafe-review",
            "baseline",
            "status",
            "--format",
            "sarif",
        ]))
        .err()
        .unwrap_or_default();
        assert!(
            err.contains("baseline status only supports human or json output"),
            "{err}"
        );
    }

    #[test]
    fn baseline_status_rejects_unknown_argument() {
        let err = parse(args(["unsafe-review", "baseline", "status", "--bogus"]))
            .err()
            .unwrap_or_default();
        assert!(
            err.contains("unknown baseline status argument `--bogus`"),
            "{err}"
        );
    }

    #[test]
    fn parses_baseline_refresh_requires_dry_run_flag() {
        let err = parse(args([
            "unsafe-review",
            "baseline",
            "refresh",
            "--root",
            ".",
        ]))
        .err()
        .unwrap_or_default();
        assert!(err.contains("baseline refresh requires --dry-run"), "{err}");
        assert!(err.contains("no apply mode"), "{err}");
    }

    #[test]
    fn parses_baseline_refresh_dry_run_with_root_and_out() -> Result<(), String> {
        let command = parse(args([
            "unsafe-review",
            "baseline",
            "refresh",
            "--root",
            "fixtures/example",
            "--dry-run",
            "--out",
            "target/baseline-refresh",
        ]))?;
        let Command::Baseline(BaselineCommand::Refresh(options)) = command else {
            return Err("expected baseline refresh command".to_string());
        };
        assert_eq!(options.root, PathBuf::from("fixtures/example"));
        assert!(options.dry_run);
        assert_eq!(options.out, Some(PathBuf::from("target/baseline-refresh")));
        Ok(())
    }

    #[test]
    fn parses_baseline_refresh_dry_run_without_out() -> Result<(), String> {
        let command = parse(args(["unsafe-review", "baseline", "refresh", "--dry-run"]))?;
        let Command::Baseline(BaselineCommand::Refresh(options)) = command else {
            return Err("expected baseline refresh command".to_string());
        };
        assert_eq!(options.root, PathBuf::from("."));
        assert!(options.dry_run);
        assert_eq!(options.out, None);
        Ok(())
    }

    #[test]
    fn baseline_refresh_rejects_unknown_argument() {
        let err = parse(args([
            "unsafe-review",
            "baseline",
            "refresh",
            "--dry-run",
            "--bogus",
        ]))
        .err()
        .unwrap_or_default();
        assert!(
            err.contains("unknown baseline refresh argument `--bogus`"),
            "{err}"
        );
    }

    #[test]
    fn parses_baseline_help_still_covers_status_and_refresh_subcommands() -> Result<(), String> {
        // `baseline` with no subcommand and `baseline help` remain the help path;
        // status/refresh are only reached via their explicit subcommand name.
        assert_eq!(
            parse(args(["unsafe-review", "baseline"]))?,
            Command::BaselineHelp
        );
        assert_eq!(
            parse(args(["unsafe-review", "baseline", "help"]))?,
            Command::BaselineHelp
        );
        Ok(())
    }
}
