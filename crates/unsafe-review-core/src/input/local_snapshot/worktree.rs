//! Working-file acquisition. The byte vector hashed for each changed file
//! is moved into the snapshot, never reopened as a scan input.

use super::{LocalScope, LocalSourceSnapshot, SourceText, objects};
use crate::input::changeset::{ChangeSet, FileChangeKind};
use crate::input::changeset_local::{capture_unstaged, capture_worktree};
use crate::input::scope_git::{
    Capture, DiscoverOptions, RepoFacts, git_command, git_listing, read_worktree_file,
};
use std::collections::BTreeSet;

// Git may report no diff for a modified tracked file under these flags.
// Never certify an empty working selection when Git has hidden source edits.
fn ensure_visible_sources(root: &std::path::Path) -> Result<(), String> {
    let files = git_listing(
        git_command(root).args(["ls-files", "-v", "-z"]),
        "read working file flags",
    )?;
    for record in files.split(|&byte| byte == 0).filter(|row| !row.is_empty()) {
        let [status, b' ', name @ ..] = record else {
            return Err("malformed Git file flags".into());
        };
        let flag = match status {
            b'S' | b's' => "--skip-worktree (possibly a sparse checkout)",
            b'h' => "--assume-unchanged",
            _ => continue,
        };
        let path = match std::str::from_utf8(name) {
            Ok(path) => path,
            Err(_) if !name.ends_with(b".rs") => continue,
            Err(err) => return Err(format!("tracked source path is not UTF-8: {err}")),
        };
        if super::is_source(std::path::Path::new(path)) {
            return Err(format!(
                "tracked input {path:?} has {flag}. Git may hide working edits. Use a full checkout or review --staged."
            ));
        }
    }
    Ok(())
}

pub(super) fn capture(
    repo: &RepoFacts,
    selection: &LocalScope,
    consume: &mut Capture<'_>,
) -> Result<ChangeSet, String> {
    ensure_visible_sources(&repo.toplevel)?;
    let discover = match selection {
        LocalScope::Unstaged => capture_unstaged,
        LocalScope::Worktree => capture_worktree,
        _ => return Err("invalid working-file scope".into()),
    };
    discover(&repo.toplevel, repo, &DiscoverOptions::default(), consume)
}

// The selected base determines the unchanged inventory. A file staged
// and then removed on disk has no place in HEAD -> worktree review.
pub(super) fn complete(
    set: &ChangeSet,
    base: &objects::Tree,
    current: &mut SourceText,
) -> Result<(), String> {
    let skipped: BTreeSet<_> = set
        .included_files
        .iter()
        .filter(|file| file.kind == FileChangeKind::Deleted)
        .map(|file| &file.path)
        .chain(set.omitted_files.iter().map(|file| &file.path))
        .chain(set.renames.iter().map(|rename| &rename.from))
        .collect();

    // Unchanged tracked tests and policy can affect cards. Capture them as
    // well, without bringing excluded untracked files into the analysis.
    for (path, entry) in base {
        if matches!(entry, objects::Entry::NonRegular)
            || !super::is_source(path)
            || skipped.contains(path)
            || current.files.contains_key(path)
        {
            continue;
        }
        match read_worktree_file(&set.root, path)? {
            Ok(bytes) => current.insert(path, bytes)?,
            Err(reason) => {
                return Err(format!(
                    "tracked source {} is {} (sparse or changing checkout); cannot capture the selected scope",
                    path.display(),
                    reason.as_str()
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn verify(snapshot: &LocalSourceSnapshot) -> Result<(), String> {
    let original = &snapshot.set;
    // Changed files are hashed as part of discovery. For unchanged
    // support files compare exact bytes, one at a time, without allocating
    // a second snapshot or repeating its full source hash.
    let changed = original
        .included_files
        .iter()
        .map(|file| &file.path)
        .collect::<BTreeSet<_>>();
    for (path, text) in snapshot.sources() {
        if changed.contains(path) {
            continue;
        }
        let observed = read_worktree_file(&original.root, path)?;
        if !observed.is_ok_and(|bytes| text.as_bytes() == bytes) {
            return Err(format!(
                "stale snapshot: supporting file {} changed. Re-run the command.",
                path.display()
            ));
        }
    }
    let repo = RepoFacts {
        toplevel: original.root.clone(),
        head_commit: snapshot.head_at_start.clone(),
        shallow: original.identities.shallow,
    };
    let mut observed = capture(&repo, &snapshot.selected, &mut |_, _| Ok(()))?;
    if !original.omitted_files.is_empty()
        && observed
            .included_files
            .iter()
            .any(|file| file.kind == FileChangeKind::Deleted)
    {
        let old = super::previous_tree(&snapshot.selected, &observed)?;
        super::omit_deleted_links(&mut observed, &old);
    }
    super::reconcile_omissions(&mut observed);
    // Untracked files outside the scope can change independently. Comparing
    // the selected paths also catches pure deletions with no current bytes.
    if observed.identities.index_state != original.identities.index_state
        || observed.identities.worktree_digest != original.identities.worktree_digest
        || super::selected_omissions(&observed.omitted_files)
            .ne(super::selected_omissions(&original.omitted_files))
        || observed.included_files != original.included_files
        || observed.renames != original.renames
    {
        // The observed set was sampled for verification only. Give both
        // sides the same identity fields for this diagnostic comparison.
        let mut previous = original.clone();
        previous.identities.source_digest = None;
        previous.refresh_digest();
        observed.refresh_digest();
        return Err(format!(
            "stale snapshot: selected source changed from {} to {}. Re-run the command.",
            previous.digest, observed.digest
        ));
    }
    Ok(())
}
