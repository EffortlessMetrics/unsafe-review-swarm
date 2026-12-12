use std::path::{Path, PathBuf};
use unsafe_review_core::{DEFAULT_MAX_TASKS, DiscoveryOptions, PolicyMode};

/// Query surface for `context` — either a single card by id or a file:line range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ContextQuery {
    /// Existing card-id lookup (bounded_repair_packet mode).
    CardId(String),
    /// File:line range scan (file_range_scan mode, SPEC-0033).
    FileRange {
        file: PathBuf,
        line_start: u32,
        line_end: u32,
        changed_only: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DiffInput {
    File(PathBuf),
    Stdin,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    Human,
    Json,
    Markdown,
    PrSummary,
    GithubSummary,
    Sarif,
    CommentPlan,
    Lsp,
    WitnessPlan,
}

/// Which local authoring state `scope` names. The default (`Worktree`)
/// covers all tracked local change relative to HEAD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScopeSelect {
    Staged,
    Unstaged,
    Worktree,
    CommitRange,
}

/// Options for the local authoring `work` command: review staged, unstaged,
/// or combined worktree changes without shell-created diff files (#2310).
/// The default scope is the full worktree (staged plus unstaged) against
/// HEAD; the chosen scope is always visible in the first output line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkOptions {
    pub root: PathBuf,
    pub scope: ScopeSelect,
    pub short: bool,
    pub format: Format,
    pub max_cards: Option<usize>,
}

impl Default for WorkOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            scope: ScopeSelect::Worktree,
            short: false,
            format: Format::Human,
            max_cards: None,
        }
    }
}

/// Options for `agent tasks`: the compact machine task index over a local
/// scope (#2311 PR1). Same scope vocabulary as `work`; filters never
/// reclassify, and the cap truncates visibly with an expansion path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentTasksOptions {
    pub root: PathBuf,
    pub scope: ScopeSelect,
    pub role: Option<String>,
    pub readiness: Option<String>,
    pub human_only: bool,
    pub changed_only: bool,
    pub max_tasks: usize,
    pub format: Format,
}

impl Default for AgentTasksOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            scope: ScopeSelect::Worktree,
            role: None,
            readiness: None,
            human_only: false,
            changed_only: false,
            max_tasks: DEFAULT_MAX_TASKS,
            format: Format::Json,
        }
    }
}

/// Agent subcommands. Only the task index ships in PR1; the selected packet
/// (PR2) and result/recheck envelope (PR3) reuse these identities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AgentCommand {
    Tasks(AgentTasksOptions),
    Help,
}

/// Options for the read-only `scope` command: name exactly which source
/// state a review would analyze, without running the analysis. The
/// configuration envelope belongs to the environment-identity slice (#2318).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScopeOptions {
    pub root: PathBuf,
    pub scope: ScopeSelect,
    /// Range base ref/commit. Selects `CommitRange` when present.
    pub base: Option<String>,
    /// Range head ref/commit. Only valid with `--base`; defaults to HEAD.
    pub head: Option<String>,
    pub format: Format,
}

/// Which feature posture the `environment` envelope selects. The default
/// (`Default`) is Cargo defaults; exactly one selection flag may be given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EnvFeatureSelect {
    Default,
    NoDefault,
    Explicit(Vec<String>),
    All,
}

/// Options for the read-only `environment` command: name the configuration
/// envelope a result would be computed under, without running the analysis.
/// New explicit inputs only; zero-argument defaults of other commands change
/// nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EnvOptions {
    pub root: PathBuf,
    pub features: EnvFeatureSelect,
    /// Run the read-only `rustc -vV` probe for host triple and version.
    pub probe_toolchain: bool,
    /// Expand workspace member patterns into member manifests.
    pub expand_members: bool,
    pub format: Format,
}

impl Default for EnvOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            features: EnvFeatureSelect::Default,
            probe_toolchain: true,
            expand_members: true,
            format: Format::Human,
        }
    }
}

impl Default for ScopeOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            scope: ScopeSelect::Worktree,
            base: None,
            head: None,
            format: Format::Human,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CheckOptions {
    pub root: PathBuf,
    pub base: Option<String>,
    pub diff: Option<DiffInput>,
    pub format: Format,
    pub policy: PolicyMode,
    pub out: Option<PathBuf>,
    pub max_cards: Option<usize>,
    /// One line per card, highest risk first. Human output only.
    pub short: bool,
    /// Write a machine-readable phase-latency receipt to this path when the
    /// run completes. Diagnostic only; never source contents.
    pub latency_out: Option<PathBuf>,
    /// Explicit envelope selection for the configuration projection
    /// (#2318 PR2). Default selects nothing: no section is rendered and
    /// default output stays byte-stable.
    pub env_features: EnvFeatureSelect,
    /// Explicitly selected target triple for configuration evaluation.
    pub target: Option<String>,
    /// Render the additive aperture manifest section (#2331 PR1).
    /// Default off so default output stays byte-stable.
    pub aperture: bool,
    /// Render the additive same-owner impact inventory (#2319 PR1).
    /// Default off so default output stays byte-stable.
    pub impact: bool,
    /// Render the additive stage/fact-requirement inventory (#2325 PR1).
    /// Default off so default output stays byte-stable.
    pub stages: bool,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            base: None,
            diff: None,
            format: Format::Human,
            policy: PolicyMode::Advisory,
            out: None,
            max_cards: None,
            short: false,
            latency_out: None,
            env_features: EnvFeatureSelect::Default,
            target: None,
            aperture: false,
            impact: false,
            stages: false,
        }
    }
}

impl CheckOptions {
    /// Whether the caller selected an explicit configuration envelope: any
    /// feature-selection flag or `--target`. Only then is the configuration
    /// section evaluated and rendered.
    pub(crate) fn has_env_selection(&self) -> bool {
        self.env_features != EnvFeatureSelect::Default || self.target.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FirstPrOptions {
    pub check: CheckOptions,
    pub out_dir: PathBuf,
    pub entrypoint: FirstPrEntrypoint,
    pub expected_head_sha: Option<String>,
    /// When `true`, execute auto-detects the git root and default base ref
    /// rather than using the parse-time defaults.  Set only when the user
    /// invokes `unsafe-review pr` without explicit `--root`/`--base`/`--diff`.
    pub auto_detect: bool,
}

impl Default for FirstPrOptions {
    fn default() -> Self {
        Self {
            check: CheckOptions::default(),
            out_dir: PathBuf::from("target/unsafe-review"),
            entrypoint: FirstPrEntrypoint::FirstPr,
            expected_head_sha: None,
            auto_detect: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExternalPrSetupOptions {
    pub repo: String,
    pub number: String,
    pub root: PathBuf,
    pub base_ref: String,
    pub base_sha: String,
    pub head_sha: String,
    pub out_dir: PathBuf,
    pub diff_out: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FirstPrEntrypoint {
    FirstPr,
    Pr,
}

impl FirstPrEntrypoint {
    pub(crate) const fn terminal_command(self) -> &'static str {
        match self {
            Self::FirstPr => "first-pr",
            Self::Pr => "pr",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoOptions {
    pub check: CheckOptions,
    pub discovery: DiscoveryOptions,
    pub list_files: bool,
    pub progress: bool,
    pub timeout_seconds: Option<u64>,
}

impl Default for RepoOptions {
    fn default() -> Self {
        Self {
            check: CheckOptions::default(),
            discovery: DiscoveryOptions::repo_defaults(),
            list_files: false,
            progress: false,
            timeout_seconds: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReceiptTemplateOptions {
    pub card_id: String,
    pub tool: String,
    pub strength: String,
    pub author: String,
    pub recorded_at: String,
    pub expires_at: String,
    pub summary: Option<String>,
    pub command: Option<String>,
    pub limitations: Vec<String>,
    pub out: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SavedOutputReceiptOptions {
    pub card_id: String,
    pub tool: Option<String>,
    pub log: PathBuf,
    pub author: String,
    pub recorded_at: String,
    pub expires_at: String,
    pub command: String,
    pub limitations: Vec<String>,
    pub out: Option<PathBuf>,
    /// When true, accept a runtime/program-level sanitizer log (no `test result: ok` required).
    pub allow_runtime: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmOptions {
    pub card_id: String,
    pub root: PathBuf,
    pub base: Option<String>,
    pub diff: Option<DiffInput>,
    pub dry_run: bool,
    pub author: String,
    pub expires_at: Option<String>,
    pub timeout_seconds: u64,
    pub command: Option<String>,
    pub out: Option<PathBuf>,
}

impl Default for ConfirmOptions {
    fn default() -> Self {
        Self {
            card_id: String::new(),
            root: PathBuf::from("."),
            base: None,
            diff: None,
            dry_run: false,
            author: String::new(),
            expires_at: None,
            timeout_seconds: 600,
            command: None,
            out: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutcomeOptions {
    pub before: PathBuf,
    pub after: PathBuf,
    pub format: Format,
    pub out: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CandidateCommand {
    New(CandidateNewOptions),
    Import(CandidateImportOptions),
    Lint(CandidateLintOptions),
    List(CandidateListOptions),
    WitnessPlan(CandidateWitnessPlanOptions),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CandidateNewOptions {
    pub class: String,
    pub id: String,
    pub out: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CandidateImportOptions {
    pub input: PathBuf,
    pub out: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CandidateLintOptions {
    pub input: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CandidateListOptions {
    pub root: PathBuf,
    pub format: Format,
    pub out: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CandidateWitnessPlanOptions {
    pub root: PathBuf,
    pub id: String,
    pub out: Option<PathBuf>,
}

/// Options for `baseline init` (SPEC-0030).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BaselineInitOptions {
    pub root: PathBuf,
    /// Override the default ledger output path (`policy/unsafe-review-baseline.toml`).
    pub out: Option<PathBuf>,
    /// Override the default `review_after` date (ISO 8601 YYYY-MM-DD).
    pub review_after: Option<String>,
    /// Preview the baseline plan without writing the ledger or snapshot.
    pub dry_run: bool,
    /// Output encoding for the baseline plan/result.
    pub format: Format,
}

impl Default for BaselineInitOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            out: None,
            review_after: None,
            dry_run: false,
            format: Format::Human,
        }
    }
}

/// Options for `baseline add` (SPEC-0030).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BaselineAddOptions {
    pub root: PathBuf,
    pub card_id: String,
    pub owner: String,
    pub reason: String,
    pub evidence: String,
    pub review_after: Option<String>,
    /// Override the default ledger output path.
    pub out: Option<PathBuf>,
}

/// Options for `baseline status` (SPEC-0030 baseline health surface, issue #1893).
/// Read-only: runs a full repo scan and reads policy files, writes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BaselineStatusOptions {
    pub root: PathBuf,
    /// `Format::Human` or `Format::Json` only.
    pub format: Format,
}

impl Default for BaselineStatusOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            format: Format::Human,
        }
    }
}

/// Options for `baseline refresh --dry-run` (issue #1893). `--dry-run` is required —
/// there is no apply mode. `--out`, if given, additionally writes the deterministic
/// JSON plan to `<out>/baseline-refresh-plan.json`; the scanned `--root` is never
/// written to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BaselineRefreshOptions {
    pub root: PathBuf,
    pub dry_run: bool,
    pub out: Option<PathBuf>,
}

/// Options for the preview-only repository adoption proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct InitOptions {
    pub root: PathBuf,
    pub format: Format,
    pub out: Option<PathBuf>,
}

impl Default for InitOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            format: Format::Human,
            out: None,
        }
    }
}

impl Default for BaselineRefreshOptions {
    fn default() -> Self {
        Self {
            root: PathBuf::from("."),
            dry_run: false,
            out: None,
        }
    }
}

/// Subcommand variants for `baseline`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BaselineCommand {
    Init(BaselineInitOptions),
    Add(BaselineAddOptions),
    Status(BaselineStatusOptions),
    Refresh(BaselineRefreshOptions),
    Help,
}

/// Target subcommand for per-subcommand help pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SubcommandHelpTarget {
    Check,
    FirstPr,
    Pilot,
    Explain,
    Scope,
    Work,
    Agent,
    Environment,
    Context,
    Confirm,
    Receipt,
    Outcome,
    Policy,
    Init,
    PrSetup,
    Doctor,
    Badges,
    Lsp,
    Support,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    RepoHelp,
    CandidateHelp,
    BaselineHelp,
    SubcommandHelp(SubcommandHelpTarget),
    Version,
    Support,
    Doctor {
        root: PathBuf,
    },
    Check(CheckOptions),
    Repo(RepoOptions),
    Scope(ScopeOptions),
    Work(WorkOptions),
    Agent(AgentCommand),
    Environment(EnvOptions),
    Pilot(CheckOptions),
    FirstPr(FirstPrOptions),
    PrSetup(ExternalPrSetupOptions),
    Badges {
        root: PathBuf,
        out: PathBuf,
    },
    LocalCard {
        root: PathBuf,
        id: String,
        scope: ScopeSelect,
        expected: Option<String>,
        format: Format,
    },
    Explain {
        root: PathBuf,
        id: String,
        format: Format,
    },
    Context {
        root: PathBuf,
        query: ContextQuery,
    },
    Candidate(CandidateCommand),
    Baseline(BaselineCommand),
    Init(InitOptions),
    Confirm(ConfirmOptions),
    ReceiptTemplate(ReceiptTemplateOptions),
    ReceiptValidate {
        root: PathBuf,
    },
    ReceiptAudit(CheckOptions),
    ReceiptImportMiri(SavedOutputReceiptOptions),
    ReceiptImportCareful(SavedOutputReceiptOptions),
    ReceiptImportSanitizer(SavedOutputReceiptOptions),
    ReceiptImportConcurrency(SavedOutputReceiptOptions),
    ReceiptImportProof(SavedOutputReceiptOptions),
    Outcome(OutcomeOptions),
    PolicyReport(CheckOptions),
    Lsp,
}

impl Command {
    /// The directory this command will scan, when it takes a `--root`.
    ///
    /// Used to validate the root once, before any scan starts. A missing or
    /// non-directory root would otherwise surface as a walker IO string or —
    /// worse, when `--root` names a file — as an empty scan that reads like a
    /// clean review.
    ///
    /// Commands that take no root, or whose root is a write target rather than
    /// a scan target, return `None`.
    pub(crate) fn review_root(&self) -> Option<&Path> {
        match self {
            Command::Doctor { root }
            | Command::Badges { root, .. }
            | Command::LocalCard { root, .. }
            | Command::Explain { root, .. }
            | Command::Context { root, .. }
            | Command::ReceiptValidate { root } => Some(root),
            Command::Check(options)
            | Command::Pilot(options)
            | Command::ReceiptAudit(options)
            | Command::PolicyReport(options) => Some(&options.root),
            Command::Repo(options) => Some(&options.check.root),
            Command::Scope(options) => Some(&options.root),
            Command::Work(options) => Some(&options.root),
            Command::Agent(command) => match command {
                AgentCommand::Tasks(options) => Some(&options.root),
                AgentCommand::Help => None,
            },
            Command::Environment(options) => Some(&options.root),
            Command::FirstPr(options) => Some(&options.check.root),
            Command::Confirm(options) => Some(&options.root),
            Command::Candidate(command) => match command {
                CandidateCommand::List(options) => Some(&options.root),
                CandidateCommand::WitnessPlan(options) => Some(&options.root),
                CandidateCommand::New(_)
                | CandidateCommand::Import(_)
                | CandidateCommand::Lint(_) => None,
            },
            Command::Baseline(command) => match command {
                BaselineCommand::Init(options) => Some(&options.root),
                BaselineCommand::Add(options) => Some(&options.root),
                BaselineCommand::Status(options) => Some(&options.root),
                BaselineCommand::Refresh(options) => Some(&options.root),
                BaselineCommand::Help => None,
            },
            Command::Init(options) => Some(&options.root),
            Command::Help
            | Command::RepoHelp
            | Command::CandidateHelp
            | Command::BaselineHelp
            | Command::SubcommandHelp(_)
            | Command::Version
            | Command::Support
            | Command::ReceiptTemplate(_)
            | Command::ReceiptImportMiri(_)
            | Command::ReceiptImportCareful(_)
            | Command::ReceiptImportSanitizer(_)
            | Command::ReceiptImportConcurrency(_)
            | Command::ReceiptImportProof(_)
            | Command::Outcome(_)
            // `pr-setup` only prints commands; its --root names where the
            // caller will check the external PR out, which need not exist yet.
            | Command::PrSetup(_)
            | Command::Lsp => None,
        }
    }
}
