//! Local-scope change-set constructors: staged, unstaged, and worktree.
//!
//! Inclusion follows `git diff --cached` (staged) and `git diff` (worktree vs
//! index, unstaged) exactly, so unstaged edits never leak into a staged
//! result and already-staged hunks never reappear as new unstaged work. The
//! worktree scope unions both with per-file provenance instead of duplicate
//! entries.

use super::changeset::{
    ChangeScopeKind, ChangeSet, ChangedFile, FileChangeKind, FileProvenance, OmissionReason,
    OmittedFile, ScopeCompleteness, ScopeIdentities, ScopeLimitation, ScopeLimitationKind,
};
use super::scope_git::{
    Capture, DiscoverOptions, RepoFacts, apply_cap_note, diff_name_status, digest_worktree_state,
    discover_index_state, effective_path, is_rejected_path, is_rust_path, rejected_omissions,
    rename_mapping, unchanged_restorations, untracked_files, verify_stable,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Discover the staged scope: exactly what would be committed from the index.
///
/// Unstaged edits to a staged file do not leak in: inclusion follows
/// `git diff --cached`. Remaining unstaged changes and untracked files are
/// reported as limitations and omissions, not treated as part of the result.
pub fn discover_staged(
    toplevel: &Path,
    repo: &RepoFacts,
    options: &DiscoverOptions,
) -> Result<ChangeSet, String> {
    let index_state = discover_index_state(toplevel)?;
    let rows = diff_name_status(toplevel, true, &[])?;
    // Working bytes are not an input to staged analysis. The count is
    // advisory even if those files move between the two diff queries.
    let unstaged_rows = diff_name_status(toplevel, false, &[]);
    let untracked = untracked_files(toplevel)?;

    let mut included = Vec::new();
    let mut renames = Vec::new();
    for row in &rows {
        let (path, kind, rename) = rename_mapping(row);
        if is_rejected_path(&path) {
            continue;
        }
        if let Some(rename) = rename {
            renames.push(rename);
        }
        included.push(ChangedFile {
            path,
            kind,
            provenance: FileProvenance::StagedOnly,
        });
    }
    let (included, dropped) = apply_cap_note(included, options.file_cap);

    let mut omitted = rejected_omissions(&rows);
    for path in untracked.iter().filter(|path| is_rust_path(path)) {
        omitted.push(OmittedFile {
            path: path.clone(),
            reason: OmissionReason::UntrackedExcludedByScope,
        });
    }
    let dropped_count = dropped.len();
    for file in dropped {
        omitted.push(OmittedFile {
            path: file.path,
            reason: OmissionReason::CapTruncated,
        });
    }

    let mut limitations = Vec::new();
    match unstaged_rows {
        Ok(rows) if rows.is_empty() => {}
        Ok(rows) => limitations.push(ScopeLimitation {
            kind: ScopeLimitationKind::OtherLocalStatePresent,
            detail: format!(
                "{} file(s) have additional unstaged changes not part of this staged result",
                rows.len()
            ),
        }),
        Err(_) => limitations.push(ScopeLimitation {
            kind: ScopeLimitationKind::UnreadableInput,
            detail: "The unstaged file count could not be verified. This review uses the staged index only.".into(),
        }),
    }
    if repo.head_commit.is_none() {
        limitations.push(ScopeLimitation {
            kind: ScopeLimitationKind::UnbornHead,
            detail: "HEAD is unborn; the staged scope is pinned by index tree only".to_string(),
        });
    }
    if dropped_count > 0 {
        limitations.push(ScopeLimitation {
            kind: ScopeLimitationKind::CapReached,
            detail: format!(
                "file listing stopped at the configured cap ({dropped_count} file(s) omitted)"
            ),
        });
    }
    let completeness = if limitations.is_empty() {
        ScopeCompleteness::Complete
    } else {
        ScopeCompleteness::Partial { limitations }
    };

    let identities = ScopeIdentities {
        head_commit: repo.head_commit.clone(),
        index_state: Some(index_state.clone()),
        shallow: repo.shallow,
        ..ScopeIdentities::default()
    };
    // The repository must not have moved under the discovery: re-verify HEAD
    // and index state before publishing the identity.
    verify_stable(toplevel, repo.head_commit.as_deref(), &index_state)?;
    Ok(ChangeSet::finish(
        ChangeScopeKind::Staged,
        toplevel.to_path_buf(),
        identities,
        included,
        omitted,
        renames,
        completeness,
    ))
}

/// Discover the unstaged scope: worktree changes relative to the index.
///
/// Already-staged hunks are not new unstaged work: inclusion follows
/// `git diff` (worktree vs index), which excludes them by construction.
/// Staged changes and untracked files are reported, not included.
pub fn discover_unstaged(
    toplevel: &Path,
    repo: &RepoFacts,
    options: &DiscoverOptions,
) -> Result<ChangeSet, String> {
    capture_unstaged(toplevel, repo, options, &mut |_, _| Ok(()))
}

pub(crate) fn capture_unstaged(
    toplevel: &Path,
    repo: &RepoFacts,
    options: &DiscoverOptions,
    capture: &mut Capture<'_>,
) -> Result<ChangeSet, String> {
    let index_state = discover_index_state(toplevel)?;
    let rows = diff_name_status(toplevel, false, &[])?;
    let staged_rows = diff_name_status(toplevel, true, &[])?;
    let untracked = untracked_files(toplevel)?;

    let mut unreadable = Vec::new();
    let mut paths = BTreeSet::new();
    let mut included = Vec::new();
    let mut renames = Vec::new();
    for row in &rows {
        let (path, kind, rename) = rename_mapping(row);
        if is_rejected_path(&path) {
            continue;
        }
        if let Some(rename) = rename {
            renames.push(rename);
        }
        if row.status != 'D' {
            paths.insert(path.clone());
        }
        included.push(ChangedFile {
            path,
            kind,
            provenance: FileProvenance::UnstagedOnly,
        });
    }
    let (included, dropped) = apply_cap_note(included, options.file_cap);
    let dropped_count = dropped.len();
    let mut non_regular = Vec::new();
    let worktree_digest = digest_worktree_state(
        toplevel,
        &paths,
        &[],
        &mut unreadable,
        &mut non_regular,
        capture,
    )?;

    let mut omitted = rejected_omissions(&rows);
    for path in untracked.iter().filter(|path| is_rust_path(path)) {
        omitted.push(OmittedFile {
            path: path.clone(),
            reason: OmissionReason::UntrackedExcludedByScope,
        });
    }
    for path in unreadable {
        omitted.push(OmittedFile {
            path,
            reason: OmissionReason::Unreadable,
        });
    }
    for path in non_regular {
        omitted.push(OmittedFile {
            path,
            reason: OmissionReason::NonRegularFile,
        });
    }
    for file in dropped {
        omitted.push(OmittedFile {
            path: file.path,
            reason: OmissionReason::CapTruncated,
        });
    }

    let mut limitations = Vec::new();
    if !staged_rows.is_empty() {
        limitations.push(ScopeLimitation {
            kind: ScopeLimitationKind::OtherLocalStatePresent,
            detail: format!(
                "{} staged file(s) exist alongside this unstaged result and are not included",
                staged_rows.len()
            ),
        });
    }
    if dropped_count > 0 {
        limitations.push(ScopeLimitation {
            kind: ScopeLimitationKind::CapReached,
            detail: format!(
                "file listing stopped at the configured cap ({dropped_count} file(s) omitted)"
            ),
        });
    }
    let completeness = if limitations.is_empty() {
        ScopeCompleteness::Complete
    } else {
        ScopeCompleteness::Partial { limitations }
    };

    let identities = ScopeIdentities {
        index_state: Some(index_state.clone()),
        worktree_digest: Some(worktree_digest),
        shallow: repo.shallow,
        ..ScopeIdentities::default()
    };
    verify_stable(toplevel, repo.head_commit.as_deref(), &index_state)?;
    Ok(ChangeSet::finish(
        ChangeScopeKind::Unstaged,
        toplevel.to_path_buf(),
        identities,
        included,
        omitted,
        renames,
        completeness,
    ))
}

/// Discover the combined worktree scope: staged plus unstaged relative to HEAD.
///
/// Per-file provenance retains which state(s) each file was seen in, so one
/// final operation never becomes duplicate entries. Untracked Rust files are
/// included when `options.include_untracked` is set, otherwise listed as
/// omitted with an explicit reason.
pub fn discover_worktree(
    toplevel: &Path,
    repo: &RepoFacts,
    options: &DiscoverOptions,
) -> Result<ChangeSet, String> {
    capture_worktree(toplevel, repo, options, &mut |_, _| Ok(()))
}

pub(crate) fn capture_worktree(
    toplevel: &Path,
    repo: &RepoFacts,
    options: &DiscoverOptions,
    capture: &mut Capture<'_>,
) -> Result<ChangeSet, String> {
    let index_state = discover_index_state(toplevel)?;
    let staged_rows = diff_name_status(toplevel, true, &[])?;
    // With an empty base we need separate D and A rows for a staged
    // source moved to an intent-to-add destination. A rename row loses
    // both endpoints when constructing the initial file list below.
    let unstaged_rows = if repo.head_commit.is_none() {
        diff_name_status(toplevel, false, &["--no-renames"])?
    } else {
        diff_name_status(toplevel, false, &[])?
    };
    // Net change kinds come from a direct worktree-vs-HEAD comparison: a file
    // staged as modified and then deleted is finally deleted (not modified),
    // and a file staged as deleted and then recreated carries its recreated
    // content (not a silent deletion). Staged/unstaged membership only sets
    // provenance, never the kind.
    // With no commit, use the index as the file list for the initial
    // tree and remove entries deleted from disk. No synthetic Git objects.
    let net_rows = if let Some(head) = repo.head_commit.as_deref() {
        diff_name_status(toplevel, false, &[head])?
    } else {
        let deleted: BTreeSet<_> = unstaged_rows
            .iter()
            .filter(|row| row.status == 'D')
            .map(effective_path)
            .collect();
        staged_rows
            .iter()
            .filter(|row| !deleted.contains(effective_path(row)))
            // Intent-to-add entries have no staged blob, but their current
            // content belongs in the initial working tree.
            .chain(unstaged_rows.iter().filter(|row| row.status == 'A'))
            .cloned()
            .collect()
    };
    let untracked = untracked_files(toplevel)?;

    // Git pairs a staged move before it sees untracked files. If its
    // source is present again, the original path owns the preimage and
    // the destination is a copy, just as after staging the source again.
    let restored: BTreeSet<_> = untracked
        .iter()
        .filter(|path| options.include_untracked && is_rust_path(path))
        .collect();
    let unchanged =
        unchanged_restorations(toplevel, repo.head_commit.as_deref(), &net_rows, &restored)?;
    let staged_paths: BTreeSet<PathBuf> = staged_rows
        .iter()
        .map(|row| effective_path(row).clone())
        .filter(|path| !is_rejected_path(path))
        .collect();
    let unstaged_paths: BTreeSet<PathBuf> = unstaged_rows
        .iter()
        .map(|row| effective_path(row).clone())
        .filter(|path| !is_rejected_path(path))
        .collect();

    let mut combined: BTreeMap<PathBuf, (FileChangeKind, FileProvenance)> = BTreeMap::new();
    let mut renames = Vec::new();
    for row in &net_rows {
        if row.status == 'D' && unchanged.contains(&row.path) {
            continue;
        }
        let (path, mut kind, rename) = rename_mapping(row);
        if is_rejected_path(&path) {
            continue;
        }
        if let Some(rename) = rename {
            if restored.contains(&rename.from) {
                if !unchanged.contains(&rename.from) {
                    combined.insert(
                        rename.from,
                        (FileChangeKind::Modified, FileProvenance::StagedAndUnstaged),
                    );
                }
                kind = FileChangeKind::Added;
            } else {
                renames.push(rename);
            }
        }
        let provenance = match (staged_paths.contains(&path), unstaged_paths.contains(&path)) {
            (true, true) => FileProvenance::StagedAndUnstaged,
            (true, false) => FileProvenance::StagedOnly,
            (false, _) => FileProvenance::UnstagedOnly,
        };
        combined.insert(path, (kind, provenance));
    }

    let mut omitted: Vec<OmittedFile> = staged_rows
        .iter()
        .chain(unstaged_rows.iter())
        .chain(net_rows.iter())
        .filter(|row| is_rejected_path(effective_path(row)))
        .map(|row| OmittedFile {
            path: effective_path(row).clone(),
            reason: OmissionReason::PathRejected,
        })
        .collect();
    // Deduplicate: a hostile path can appear in several row sets.
    omitted.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(left.reason.as_str().cmp(right.reason.as_str()))
    });
    omitted.dedup_by(|next, current| next.path == current.path && next.reason == current.reason);
    let mut untracked_included: Vec<PathBuf> = Vec::new();
    for path in untracked.iter().filter(|path| is_rust_path(path)) {
        if options.include_untracked {
            if unchanged.contains(path) {
                continue;
            }
            // A path the net diff already covers must not become a duplicate
            // entry, with one exception: delete+recreate. The net diff
            // reports Deleted for a path deleted from the index even when the
            // worktree holds new bytes there (the bytes surface as untracked).
            // The bytes win: upgrade to Modified so the digest covers the
            // actual final state instead of a silent deletion.
            if let Some((kind, provenance)) = combined.get_mut(path) {
                if *kind == FileChangeKind::Deleted {
                    *kind = FileChangeKind::Modified;
                    *provenance = FileProvenance::StagedAndUnstaged;
                }
                continue;
            }
            untracked_included.push(path.clone());
            combined.insert(
                path.clone(),
                (FileChangeKind::Added, FileProvenance::UnstagedOnly),
            );
        } else {
            omitted.push(OmittedFile {
                path: path.clone(),
                reason: OmissionReason::UntrackedExcludedByScope,
            });
        }
    }
    let included = combined
        .into_iter()
        .map(|(path, (kind, provenance))| ChangedFile {
            path,
            kind,
            provenance,
        })
        .collect();
    let (included, dropped) = apply_cap_note(included, options.file_cap);
    let dropped_count = dropped.len();

    // Deleted files have no worktree bytes: filter them out instead of
    // reporting deletions as unreadable.
    let content_paths: BTreeSet<PathBuf> = included
        .iter()
        .filter(|file| file.kind != FileChangeKind::Deleted)
        .map(|file| file.path.clone())
        .collect();
    let mut unreadable = Vec::new();
    let mut non_regular = Vec::new();
    let worktree_digest = digest_worktree_state(
        toplevel,
        &content_paths,
        &untracked_included,
        &mut unreadable,
        &mut non_regular,
        capture,
    )?;
    for path in unreadable {
        omitted.push(OmittedFile {
            path,
            reason: OmissionReason::Unreadable,
        });
    }
    for path in non_regular {
        omitted.push(OmittedFile {
            path,
            reason: OmissionReason::NonRegularFile,
        });
    }
    for file in dropped {
        omitted.push(OmittedFile {
            path: file.path,
            reason: OmissionReason::CapTruncated,
        });
    }

    let mut limitations = Vec::new();
    if repo.head_commit.is_none() {
        limitations.push(ScopeLimitation {
            kind: ScopeLimitationKind::UnbornHead,
            detail:
                "HEAD is unborn; the worktree scope is pinned by index and worktree digests only"
                    .to_string(),
        });
    }
    if dropped_count > 0 {
        limitations.push(ScopeLimitation {
            kind: ScopeLimitationKind::CapReached,
            detail: format!(
                "file listing stopped at the configured cap ({dropped_count} file(s) omitted)"
            ),
        });
    }
    let completeness = if limitations.is_empty() {
        ScopeCompleteness::Complete
    } else {
        ScopeCompleteness::Partial { limitations }
    };

    let identities = ScopeIdentities {
        head_commit: repo.head_commit.clone(),
        index_state: Some(index_state.clone()),
        worktree_digest: Some(worktree_digest),
        shallow: repo.shallow,
        ..ScopeIdentities::default()
    };
    verify_stable(toplevel, repo.head_commit.as_deref(), &index_state)?;
    Ok(ChangeSet::finish(
        ChangeScopeKind::Worktree,
        toplevel.to_path_buf(),
        identities,
        included,
        omitted,
        renames,
        completeness,
    ))
}
