//! The pipeline owns analysis. This adapter supplies one consistent source
//! for candidate discovery, file text, static reach, package and policy.
use super::input_loading::{load_diff_index, package_from_manifest, package_name};
use crate::LocalSourceSnapshot;
use crate::analysis::{evidence::ReachSources, receipts, scanner};
use crate::api::{AnalyzeInput, DiscoveryOptions};
use crate::input::diff::DiffIndex;
use crate::input::scope_git::{discover_repo, is_rust_path, worktree_dirty};
use crate::input::workspace;
use crate::policy::PolicyState;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(super) enum ScanSource<'a> {
    Checkout { import_receipts: bool },
    Snapshot(&'a LocalSourceSnapshot),
}

pub(super) struct Inputs<'a> {
    pub files: Vec<PathBuf>,
    pub package: String,
    pub policy: PolicyState,
    pub local_source: Option<crate::LocalAnalysis>,
    pub receipts: receipts::ReceiptIndex,
    pub facts: receipts::CurrentTreeFacts,
    pub reach: ReachSources<'a>,
}

impl ScanSource<'_> {
    pub(super) fn diff(&self, input: &AnalyzeInput) -> Result<DiffIndex, String> {
        match self {
            Self::Snapshot(snapshot) => snapshot.diff_index(),
            Self::Checkout { .. } => load_diff_index(&input.diff),
        }
    }

    pub(super) fn inputs<'a>(
        &'a self,
        input: &'a AnalyzeInput,
        discovery: &DiscoveryOptions,
        progress: &mut dyn FnMut(usize, &Path) -> Result<(), String>,
    ) -> Result<Inputs<'a>, String> {
        let root = &input.root;
        match self {
            Self::Snapshot(snapshot) => {
                let set = snapshot.change_set();
                let (policy, selected) = PolicyState::from_snapshot(snapshot)?;
                // Existing receipts bind to a checkout, not an index or
                // selected blob set. Never borrow them for a local snapshot.
                Ok(Inputs {
                    files: snapshot
                        .sources()
                        .keys()
                        .filter(|path| is_rust_path(path))
                        .cloned()
                        .collect(),
                    package: package_from_manifest(
                        root,
                        snapshot.current_text(Path::new("Cargo.toml")),
                    ),
                    policy,
                    local_source: Some(crate::LocalAnalysis {
                        policy: selected,
                        context_command_prefix: crate::handoff::context_prefix(set),
                    }),
                    receipts: receipts::ReceiptIndex::default(),
                    facts: receipts::CurrentTreeFacts {
                        scope: set.scope.as_str().to_string(),
                        head_commit: set.identities.head_commit.clone(),
                        repo_dirty: None,
                    },
                    reach: ReachSources::from_snapshot(snapshot),
                })
            }
            Self::Checkout { import_receipts } => {
                let files =
                    workspace::discover_rust_files_with_progress(root, discovery, Some(progress))?;
                let policy = PolicyState::load(root)?;
                let receipts = if *import_receipts {
                    receipts::ReceiptIndex::load(root)?
                } else {
                    receipts::ReceiptIndex::default()
                };
                let repo = discover_repo(root).ok();
                let facts = receipts::CurrentTreeFacts {
                    scope: input.scope.as_str().to_string(),
                    repo_dirty: repo
                        .as_ref()
                        .and_then(|facts| worktree_dirty(&facts.toplevel)),
                    head_commit: repo.and_then(|facts| facts.head_commit),
                };
                Ok(Inputs {
                    files,
                    package: package_name(root),
                    policy,
                    local_source: None,
                    receipts,
                    facts,
                    reach: ReachSources::new(root),
                })
            }
        }
    }

    pub(super) fn scan(
        &self,
        root: &Path,
        path: &PathBuf,
        diff: &DiffIndex,
        repo: bool,
        ledger: &mut super::absence::ExternalLedger<'_>,
    ) -> Result<scanner::FileScanResult, String> {
        match self {
            Self::Checkout { .. } if !repo => ledger.scan(root, path, diff),
            Self::Checkout { .. } => scanner::scan_file(root, path, Some(diff), repo),
            Self::Snapshot(snapshot) => {
                let text = snapshot
                    .current_text(path)
                    .ok_or_else(|| format!("missing snapshot input {}", path.display()))?;
                Ok(scanner::scan_text(
                    text,
                    path,
                    Some(diff),
                    repo,
                    Instant::now(),
                ))
            }
        }
    }
}
