//! Immutable local review inputs. Never substitute ambient files for
//! a missing index entry, commit blob, policy or test.

mod objects;
mod ranges;
mod sources;
mod worktree;

use super::changeset::{
    ChangeSet, FileChangeKind, OmissionReason, OmittedFile, ScopeCompleteness, ScopeLimitation,
    ScopeLimitationKind,
};
use super::changeset_local::discover_staged;
use super::changeset_spans::discover_commit_range;
use super::scope_git::{
    DiscoverOptions, discover_repo, is_rust_path, repo_location, verify_stable,
};
use objects::{Blobs, Entry};
use sources::{SourceText, is_source};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 50_000;

/// Select one pair of source states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalScope {
    /// HEAD (or the empty tree) to index.
    Staged,
    /// Index to tracked working files.
    Unstaged,
    /// HEAD (or the empty tree) to working files, including untracked Rust.
    Worktree,
    /// Named commit pair, independent of the current checkout.
    CommitRange { base: String, head: String },
}

/// A bounded, read-only analysis input. Use [Self::verify_current] again
/// after preparing any delayed output. Acquire a new snapshot to retry.
pub struct LocalSourceSnapshot {
    selected: LocalScope,
    head_at_start: Option<String>,
    set: ChangeSet,
    before: SourceText,
    current: SourceText,
}

impl LocalSourceSnapshot {
    /// Capture the selected state in memory, relative to the repository
    /// containing the supplied directory. No checkout or temporary tree.
    pub fn acquire(start: &Path, selected: LocalScope) -> Result<Self, String> {
        let mut current = SourceText::default();
        let (mut set, head_at_start) = if let LocalScope::CommitRange { base, head } = &selected {
            let (root, shallow) = repo_location(start)?;
            (discover_commit_range(&root, shallow, base, head)?, None)
        } else {
            let repo = discover_repo(start)?;
            let set = if selected == LocalScope::Staged {
                discover_staged(&repo.toplevel, &repo, &DiscoverOptions::default())?
            } else {
                worktree::capture(&repo, &selected, &mut |path, bytes| {
                    current.insert(path, bytes)
                })?
            };
            (set, repo.head_commit)
        };
        let root = &set.root;
        let mut reader = Blobs::open(root)?;
        if matches!(
            selected,
            LocalScope::CommitRange { .. } | LocalScope::Staged
        ) {
            let tree = if let Some(expected) = &set.identities.index_state {
                objects::index(root, expected, &[])?
            } else {
                objects::commit(root, set.identities.head_commit.as_deref(), &[])?
            };
            let mut links = BTreeSet::new();
            for (path, entry) in tree {
                match entry {
                    Entry::Blob(id) => reader.load(&mut current, &path, &id)?,
                    Entry::NonRegular => {
                        links.insert(path);
                    }
                }
            }
            for file in &set.included_files {
                if links.contains(&file.path) {
                    set.omitted_files.push(OmittedFile {
                        path: file.path.clone(),
                        reason: OmissionReason::NonRegularFile,
                    });
                }
            }
        }
        let mut before = SourceText::default();
        let old = previous_tree(&selected, &set)?;
        omit_deleted_links(&mut set, &old);
        reconcile_omissions(&mut set);
        if matches!(selected, LocalScope::Unstaged | LocalScope::Worktree) {
            worktree::complete(&set, &old, &mut current)?;
        }
        for file in &set.included_files {
            if !is_rust_path(&file.path) {
                continue;
            }
            let previous = match &file.kind {
                FileChangeKind::Added => None,
                FileChangeKind::Renamed { from } => old.get(from),
                _ => old.get(&file.path),
            };
            if let Some(Entry::Blob(id)) = previous {
                reader.load(&mut before, &file.path, id)?;
            }
            let present = current.files.contains_key(&file.path);
            if present == (file.kind == FileChangeKind::Deleted) {
                return Err(format!(
                    "stale snapshot: inconsistent presence of {}",
                    file.path.display()
                ));
            }
        }
        reader.finish()?;
        set.identities.source_digest = Some(current.digest());
        set.refresh_digest();
        let snapshot = Self {
            selected,
            head_at_start,
            set,
            before,
            current,
        };
        snapshot.verify_current()?;
        Ok(snapshot)
    }

    /// Run the canonical advisory analyzer and verify the source generation
    /// before returning. Imported checkout receipts are inapplicable here.
    pub fn analyze(&self, max_cards: Option<usize>) -> Result<crate::AnalyzeOutput, String> {
        let mut output = crate::analysis::pipeline::analyze_snapshot(self, max_cards)?;
        // Retain Scope::Diff as the detector mode. The analysis identity
        // carries the exact source selection for task and packet consumers.
        output.analysis_identity.scope = self.set.scope.as_str().to_string();
        output
            .analysis_identity
            .head_commit
            .clone_from(&self.set.identities.head_commit);
        output
            .analysis_identity
            .base_commit
            .clone_from(&self.set.identities.base_commit);
        self.verify_current()?;
        Ok(output)
    }

    /// Scope, pinned identities and explicit omissions for this acquisition.
    pub fn change_set(&self) -> &ChangeSet {
        &self.set
    }

    /// Current selected text, keyed by repository-relative path.
    pub fn current_text(&self, path: &Path) -> Option<&str> {
        self.current.files.get(path).map(String::as_str)
    }

    /// Previous text for a changed Rust path. A rename uses its destination
    /// as lookup key. Added files have no previous text.
    pub fn previous_text(&self, path: &Path) -> Option<&str> {
        self.before.files.get(path).map(String::as_str)
    }

    pub(crate) fn sources(&self) -> &BTreeMap<PathBuf, String> {
        &self.current.files
    }

    /// Reject a moved ref, index, or selected working file. Revalidation
    /// reads do not supply any bytes to the analyzer.
    pub fn verify_current(&self) -> Result<(), String> {
        let root = &self.set.root;
        match &self.selected {
            LocalScope::Staged => verify_stable(
                root,
                self.head_at_start.as_deref(),
                required_index(&self.set)?,
            ),
            LocalScope::CommitRange { base, head } => {
                let now = discover_commit_range(root, self.set.identities.shallow, base, head)?;
                let then = &self.set.identities;
                if now.identities.head_commit != then.head_commit
                    || now.identities.base_commit != then.base_commit
                {
                    return Err(format!(
                        "stale snapshot: commit pair changed from {:?}..{:?} to {:?}..{:?}",
                        then.base_commit,
                        then.head_commit,
                        now.identities.base_commit,
                        now.identities.head_commit
                    ));
                }
                Ok(())
            }
            LocalScope::Unstaged | LocalScope::Worktree => worktree::verify(self),
        }
    }
}

fn previous_tree(selected: &LocalScope, set: &ChangeSet) -> Result<objects::Tree, String> {
    let root = &set.root;
    match selected {
        LocalScope::Unstaged => objects::index(root, required_index(set)?, &set.renames),
        LocalScope::CommitRange { .. } => {
            objects::commit(root, set.identities.base_commit.as_deref(), &set.renames)
        }
        _ => objects::commit(root, set.identities.head_commit.as_deref(), &set.renames),
    }
}

// A deleted link has no current entry to supply its mode. Inspect the
// selected base only for deletions. A replacement can be ordinary source.
fn omit_deleted_links(set: &mut ChangeSet, old: &objects::Tree) {
    for file in &set.included_files {
        if file.kind == FileChangeKind::Deleted
            && matches!(old.get(&file.path), Some(Entry::NonRegular))
        {
            set.omitted_files.push(OmittedFile {
                path: file.path.clone(),
                reason: OmissionReason::NonRegularFile,
            });
        }
    }
}

fn required_index(set: &ChangeSet) -> Result<&str, String> {
    set.identities
        .index_state
        .as_deref()
        .ok_or_else(|| "missing index identity".to_string())
}

fn selected_omissions(files: &[OmittedFile]) -> impl Iterator<Item = &OmittedFile> {
    files
        .iter()
        .filter(|file| !matches!(file.reason, OmissionReason::UntrackedExcludedByScope))
}

fn reconcile_omissions(set: &mut ChangeSet) {
    let excluded: BTreeSet<_> = selected_omissions(&set.omitted_files)
        .map(|file| &file.path)
        .collect();
    if excluded.is_empty() {
        return;
    }
    set.included_files
        .retain(|file| !excluded.contains(&file.path));
    let mut limitations = match &mut set.completeness {
        ScopeCompleteness::Partial { limitations } => std::mem::take(limitations),
        ScopeCompleteness::Complete => Vec::new(),
    };
    limitations.push(ScopeLimitation {
        kind: ScopeLimitationKind::UnreadableInput,
        detail: format!(
            "{} path(s) were not regular readable inputs",
            excluded.len()
        ),
    });
    set.completeness = ScopeCompleteness::Partial { limitations };
}
