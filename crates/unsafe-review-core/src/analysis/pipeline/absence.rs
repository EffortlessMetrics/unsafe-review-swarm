//! Establish which ledger entries the current selection can resolve.
//! A missing finding alone does not distinguish a deletion from an ignored
//! source. Check names only, following possible path prefixes from the card
//! identity. Never read excluded source or recurse into a nested checkout.
use crate::util::slug;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

mod external;
pub(super) use external::ExternalLedger;

/// Local snapshots and incomplete runs provide no disappearance proof.
/// A complete repository has an inventory. An external diff has only
/// the specific IDs verified against the full text of its selected files.
pub(super) enum Coverage<'a> {
    Repo(&'a Path, &'a [PathBuf]),
    External(BTreeSet<String>),
}

impl Coverage<'_> {
    pub(super) fn resolved(self, mut missing: BTreeSet<String>) -> BTreeSet<String> {
        match self {
            Self::Repo(root, files) => resolved_ids(root, files, missing),
            Self::External(verified) => {
                missing.retain(|id| verified.contains(id));
                missing
            }
        }
    }
}

const MAX_ENTRIES: usize = 100_000;
const MAX_COMPARISONS: usize = 4_000_000;

fn resolved_ids(
    root: &Path,
    scanned: &[PathBuf],
    mut unmatched: BTreeSet<String>,
) -> BTreeSet<String> {
    if unmatched.is_empty() {
        return unmatched;
    }
    if check_paths(root, scanned, &mut unmatched).is_none() {
        // A failed or excessive listing cannot establish removal.
        unmatched.clear();
    }
    unmatched
}

fn check_paths(root: &Path, scanned: &[PathBuf], unmatched: &mut BTreeSet<String>) -> Option<()> {
    let known: BTreeSet<_> = scanned.iter().collect();
    let mut pending = vec![PathBuf::new()];
    let mut entries = MAX_ENTRIES;
    let mut comparisons = MAX_COMPARISONS;
    while let Some(dir) = pending.pop() {
        for item in std::fs::read_dir(root.join(&dir)).ok()? {
            entries = entries.checked_sub(1)?;
            let entry = item.ok()?;
            let path = dir.join(entry.file_name());
            if known.contains(&path) || entry.file_name() == ".git" {
                continue;
            }
            let kind = entry.file_type().ok()?;
            if kind.is_file() && path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            // This mirrors card_identity_base. Slug collisions only cause
            // conservative inheritance. A path from a ledger is never opened.
            let key = slug(&path.to_string_lossy());
            let needle = format!("-{key}-");
            let matches = |id: &String| key.is_empty() || id.contains(&needle);
            comparisons = comparisons.checked_sub(unmatched.len())?;
            if !unmatched.iter().any(matches) {
                continue;
            }
            if kind.is_dir() && !entry.path().join(".git").try_exists().ok()? {
                pending.push(path);
            } else {
                // Unscanned sources, links and nested projects all prevent
                // an absence verdict for the corresponding ledger entries.
                unmatched.retain(|id| !matches(id));
                if unmatched.is_empty() {
                    return Some(());
                }
            }
        }
    }
    Some(())
}
