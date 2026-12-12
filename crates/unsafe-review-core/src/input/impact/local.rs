//! Select local changes at their innermost enclosing function. Keep line
//! fragments disjoint so an outer edit cannot pull in a nested function.

use super::{OwnerRange, owner_ranges};
use std::collections::{BTreeMap, BTreeSet};

/// Inclusive spans (first, last, owner index), in source order. A function
/// can have multiple spans on either side of nested declarations. Use the
/// same shortest-range, source-order tie break as relate_same_owner.
fn spans(owners: &[OwnerRange]) -> Vec<(usize, usize, usize)> {
    let mut events = Vec::with_capacity(owners.len() * 2);
    for (id, owner) in owners.iter().enumerate() {
        events.push((owner.start_line, id));
        events.push((owner.end_line + 1, id));
    }
    events.sort_unstable();
    let mut active = BTreeSet::new();
    let mut result = Vec::new();
    let mut start = 1;
    for (line, id) in events {
        if start < line
            && let Some(&(_, inner)) = active.first()
        {
            result.push((start, line - 1, inner));
        }
        let owner = &owners[id];
        let key = (owner.end_line - owner.start_line, id);
        if line == owner.start_line {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        start = line;
    }
    result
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
        mapping.resize(hunk.before.end as usize, 0);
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
    // An enclosing declaration and a nested item can start on the same
    // line. Key by end then start to distinguish their syntax ranges.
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

    fn function(&self, start: usize, end: usize) -> Option<Impact> {
        // A declaration can start after its attached attributes or docs.
        self.functions
            .range((end, 0)..=(end, start))
            .next_back()
            .map(|(_, &impact)| impact)
    }

    pub(crate) fn function_touched(&self, start: usize, end: usize) -> Option<bool> {
        self.function(start, end)
            .map(|impact| impact.removed || impact.last_added.is_some())
    }

    pub(crate) fn function_added(&self, start: usize, end: usize) -> Option<bool> {
        self.function(start, end)
            .or_else(|| self.at(start))
            .map(|impact| {
                impact
                    .last_added
                    .is_some_and(|line| (start..=end).contains(&line))
            })
    }
}

pub(crate) fn changed_owner_ranges(
    text: &str,
    added: &BTreeSet<usize>,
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
        if let Some(&last) = added.range(start..=end).next_back() {
            impacts[id].last_added = Some(last);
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
            .map(|(owner, impact)| ((owner.end_line, owner.start_line), impact))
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
        for (line, edit, outer) in [(2, "a = 1", true), (6, "c = 3", true), (4, "b = 2", false)] {
            for delete in [false, true] {
                let old = if delete {
                    text.replace(edit, &format!("before = 1;\n let {edit}"))
                } else {
                    text.replace(edit, "before = 1")
                };
                let diff = Diff::compute(Algorithm::Myers, &InternedInput::new(old.as_str(), text));
                let added = if delete {
                    BTreeSet::new()
                } else {
                    BTreeSet::from([line])
                };
                let owners = changed_owner_ranges(text, &added, &old, &diff);
                assert_eq!(owners.touched(1), outer);
                assert_eq!(owners.touched(7), outer);
                assert_eq!(owners.touched(4), !outer);
                assert_eq!(owners.function_added(1, 7), Some(!delete && outer));
                assert_eq!(owners.function_added(3, 5), Some(!delete && !outer));
            }
        }
    }
}
