//! Compute line edits from captured text. No quoting or path interpretation
//! from a second git diff, and no artificial addition for a removed guard.
use super::LocalSourceSnapshot;
use crate::input::{diff::DiffIndex, impact::changed_owner_ranges, scope_git::is_rust_path};
use imara_diff::{Algorithm, Diff, InternedInput};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

const MAX_DIFF_LINES: usize = 1_000_000;

fn normalized(text: &str) -> Cow<'_, str> {
    if text.contains("\r\n") {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

impl LocalSourceSnapshot {
    pub(crate) fn diff_index(&self) -> Result<DiffIndex, String> {
        let mut index = DiffIndex::default();
        let mut budget = MAX_DIFF_LINES;
        for file in &self.set.included_files {
            let path = &file.path;
            // Keep all selected paths in the statistics. Candidate files
            // intersect this set with the current source inventory.
            index.changed_lines.entry(path.clone()).or_default();
            if !is_rust_path(path) {
                continue;
            }
            // A deleted source contributes its identity, never a scan of old
            // or ambient text. It is not a missing file in the current tree.
            let Some(new) = self.current_text(path) else {
                continue;
            };
            let old = self.previous_text(path).unwrap_or_default();
            budget = budget
                .checked_sub(old.lines().count() + new.lines().count())
                .ok_or_else(|| format!("local diff exceeds {MAX_DIFF_LINES} lines"))?;
            let mut added = BTreeSet::new();
            let mut removed = BTreeSet::new();
            let mut after_removed = BTreeMap::new();
            if old.is_empty() {
                added.extend(1..=new.lines().count());
            } else {
                let (left, right) = (normalized(old), normalized(new));
                let input = InternedInput::new(left.as_ref(), right.as_ref());
                let mut changes = Diff::compute(Algorithm::Myers, &input);
                changes.postprocess_lines(&input);
                for hunk in changes.hunks() {
                    if !hunk.before.is_empty() {
                        removed.insert(hunk.after.start as usize + 1);
                        // Last removed line -> first surviving line after
                        // the edit, in 1-based coordinates on each side.
                        after_removed.insert(hunk.before.end as usize, hunk.after.end as usize + 1);
                    }
                    added.extend(hunk.after.map(|line| line as usize + 1));
                }
            }
            let owners = if old.is_empty() || (added.is_empty() && removed.is_empty()) {
                Default::default()
            } else {
                changed_owner_ranges(new, &added, &removed, old, &after_removed)
            };
            index.local_owners.insert(path.clone(), owners);
            index.changed_lines.insert(path.clone(), added);
            index.deletion_anchors.insert(path.clone(), removed);
        }
        Ok(index)
    }
}
