//! Select local changes at their innermost enclosing function. Keep line
//! fragments disjoint so an outer edit cannot pull in a nested function.

use super::{OwnerRange, line_starts, offset_to_line, owner_ranges};
use std::collections::{BTreeMap, BTreeSet};

/// Return disjoint inclusive fragments in source order. The shortest
/// containing range wins. Line fragments map hunks and surviving anchors.
/// Byte fragments separate declarations sharing the same physical line.
fn fragments(
    owners: &[OwnerRange],
    bounds: impl Fn(&OwnerRange) -> (usize, usize),
) -> Vec<(usize, usize, usize)> {
    let mut events = Vec::with_capacity(owners.len() * 2);
    for (id, owner) in owners.iter().enumerate() {
        let (start, end) = bounds(owner);
        let key = (end - start, id);
        events.push((start, true, key));
        events.push((end + 1, false, key));
    }
    events.sort_unstable();
    let mut active = BTreeSet::new();
    let mut result = Vec::new();
    let mut start = 0;
    for (pos, opens, key) in events {
        if start < pos
            && let Some(&(_, inner)) = active.first()
        {
            result.push((start, pos - 1, inner));
        }
        if opens {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        start = pos;
    }
    result
}

fn spans(owners: &[OwnerRange]) -> Vec<(usize, usize, usize)> {
    fragments(owners, |owner| (owner.start_line, owner.end_line))
}

// Link removed lines to their original owner and carry the selection over
// one of its surviving lines. The next line can belong to a nested item or
// a neighbor. A completely deleted owner has no surviving representative.
fn removal_anchors(previous: &str, changes: &imara_diff::Diff) -> BTreeSet<usize> {
    let owners = owner_ranges(previous);
    let mut lost = vec![false; owners.len()];
    let mut survivor = vec![None; owners.len()];
    let mut new_line = 1;
    let mut mapping = Vec::with_capacity(previous.lines().count());
    for hunk in changes.hunks() {
        let common = hunk.before.start as usize - mapping.len();
        mapping.extend(new_line..new_line + common);
        // A one-for-one replacement is attributed more precisely below
        // by its changed bytes. Do not also select a different function
        // whose declaration happens to start on that line.
        if hunk.before.len() == hunk.after.len() {
            mapping.extend((hunk.after.start as usize + 1)..=(hunk.after.end as usize));
        } else {
            mapping.resize(hunk.before.end as usize, 0);
        }
        new_line = hunk.after.end as usize + 1;
    }
    for (start, end, id) in spans(&owners) {
        for line in start..=end {
            // The remaining suffix after the last hunk is unchanged.
            match mapping.get(line - 1) {
                Some(0) => lost[id] = true,
                Some(&next) => {
                    survivor[id].get_or_insert(next);
                }
                None => {
                    survivor[id].get_or_insert(new_line + line - 1 - mapping.len());
                    break;
                }
            }
        }
    }
    survivor
        .into_iter()
        .zip(lost)
        .filter_map(|(line, changed)| line.filter(|_| changed))
        .collect()
}

#[derive(Clone, Copy, Debug, Default)]
struct Impact {
    removed: bool,
    last_added: Option<usize>,
}

/// All fragments of one function share one selection. Its declaration may
/// enclose other functions whose edits must not mark the declaration new.
#[derive(Clone, Debug, Default)]
pub(crate) struct LocalOwners {
    fragments: BTreeMap<usize, (usize, Impact)>,
    // Exact half-open syntax byte range, including for single-line functions.
    functions: BTreeMap<(usize, usize), Impact>,
}

impl LocalOwners {
    fn at(&self, line: usize) -> Option<Impact> {
        let (_, &(end, impact)) = self.fragments.range(..=line).next_back()?;
        (line <= end).then_some(impact)
    }

    pub(crate) fn touched(&self, line: usize) -> bool {
        self.at(line)
            .is_some_and(|impact| impact.removed || impact.last_added.is_some())
    }

    /// Return (in scope, changed) for the exact syntax node. An enclosing
    /// function is not introduced by a change inside a nested declaration.
    pub(crate) fn function(&self, start: usize, end: usize, line: usize) -> Option<(bool, bool)> {
        let impact = self.functions.get(&(start, end))?;
        Some((
            impact.removed || impact.last_added.is_some(),
            impact.last_added.is_some_and(|added| added >= line),
        ))
    }
}

mod edits;
use edits::byte_edits;

pub(crate) fn changed_owner_ranges(
    text: &str,
    previous: &str,
    changes: &imara_diff::Diff,
) -> LocalOwners {
    let removed = if changes.count_removals() == 0 {
        BTreeSet::new()
    } else {
        removal_anchors(previous, changes)
    };
    let owners = owner_ranges(text);
    let ranges = spans(&owners);
    let mut impacts = vec![Impact::default(); owners.len()];
    for &(start, end, id) in &ranges {
        impacts[id].removed |= removed.range(start..=end).next().is_some();
    }
    let starts = line_starts(text);
    let edits = byte_edits(previous, text, &starts, changes);
    for (start, end, id) in fragments(&owners, |owner| {
        let first = if offset_to_line(owner.syntax_start, &starts) > owner.start_line {
            starts[owner.start_line - 1]
        } else {
            owner.syntax_start
        };
        (first, owner.syntax_end - 1)
    }) {
        let visible = edits.partition_point(|&(first, _)| first <= end);
        if let Some(&(_, last)) = edits[..visible].last()
            && last >= start
        {
            impacts[id].last_added = Some(offset_to_line(end.min(last), &starts));
        }
    }
    LocalOwners {
        fragments: ranges
            .into_iter()
            .map(|(start, end, id)| (start, (end, impacts[id])))
            .collect(),
        functions: owners
            .iter()
            .zip(impacts)
            .map(|(owner, impact)| ((owner.syntax_start, owner.syntax_end), impact))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imara_diff::{Algorithm, Diff, InternedInput};

    #[test]
    fn direct_changes_and_deleted_guards_select_only_their_own_fragments() {
        let text = "fn outer() {\n let a = 1;\n fn inner() {\n  let b = 2;\n }\n let c = 3;\n}\n";
        for (edit, outer) in [("a = 1", true), ("c = 3", true), ("b = 2", false)] {
            for delete in [false, true] {
                let old = if delete {
                    // Preserve the original indentation, including for
                    // the nested function. This hunk must be deletion-only.
                    let indent = if outer { " " } else { "  " };
                    text.replace(edit, &format!("before = 1;\n{indent}let {edit}"))
                } else {
                    text.replace(edit, "before = 1")
                };
                let diff = Diff::compute(Algorithm::Myers, &InternedInput::new(old.as_str(), text));
                assert_eq!(diff.count_additions() == 0, delete);
                let owners = changed_owner_ranges(text, &old, &diff);
                assert_eq!(owners.touched(1), outer);
                assert_eq!(owners.touched(7), outer);
                assert_eq!(owners.touched(4), !outer);
                for owner in owner_ranges(text) {
                    let touched = (owner.name == "outer") == outer;
                    assert_eq!(
                        owners.function(owner.syntax_start, owner.syntax_end, owner.start_line),
                        Some((touched, !delete && touched)),
                    );
                }
            }
        }
    }
}
