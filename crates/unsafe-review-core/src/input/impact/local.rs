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

/// A deletion at the first line of an owner counts only when it removes
/// part of its previous prefix. Removing a neighbor must not select it.
pub(crate) fn changed_owner_ranges(
    text: &str,
    added: &BTreeSet<usize>,
    deleted: &BTreeSet<usize>,
    previous: &str,
    after_removed: &BTreeMap<usize, usize>,
) -> BTreeMap<usize, usize> {
    let mut removed_prefixes = BTreeSet::new();
    if !after_removed.is_empty() {
        for owner in owner_ranges(previous) {
            // Declarations without a body end at the semicolon.
            let limit = owner.body_line.min(owner.end_line);
            for (_, &next) in after_removed.range(owner.start_line..limit) {
                removed_prefixes.insert(next);
            }
        }
    }
    let owners = owner_ranges(text);
    let ranges = spans(&owners);
    let mut changed = vec![false; owners.len()];
    for &(start, end, id) in &ranges {
        let first = owners[id].start_line;
        let anchor = start.max(first + 1);
        changed[id] |= removed_prefixes.contains(&first)
            || added.range(start..=end).next().is_some()
            || (anchor <= end && deleted.range(anchor..=end).next().is_some());
    }
    ranges
        .into_iter()
        .filter(|&(_, _, id)| changed[id])
        .map(|(start, end, _)| (start, end))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_changes_and_deleted_guards_select_only_their_own_fragments() {
        let text = "fn outer() {\n let a = 1;\n fn inner() {\n  let b = 2;\n }\n let c = 3;\n}\n";
        let changes =
            |added, deleted| changed_owner_ranges(text, &added, &deleted, "", &BTreeMap::new());
        let outer = BTreeMap::from([(1, 2), (6, 7)]);
        let inner = BTreeMap::from([(3, 5)]);
        assert_eq!(changes(BTreeSet::from([2]), BTreeSet::new()), outer);
        assert_eq!(changes(BTreeSet::new(), BTreeSet::from([6])), outer);
        assert_eq!(changes(BTreeSet::from([4]), BTreeSet::new()), inner);
        assert_eq!(changes(BTreeSet::new(), BTreeSet::from([4])), inner);
    }
}
