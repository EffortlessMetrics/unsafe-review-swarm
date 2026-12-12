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

pub(crate) fn changed_owner_ranges(
    text: &str,
    previous: &str,
    changes: &imara_diff::Diff,
) -> LocalOwners {
    let owners = owner_ranges(text);
    let ranges = spans(&owners);
    let impacts = edits::compare(previous, text, &owners, changes);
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

    fn selected(before: &str, after: &str) -> Vec<(String, bool)> {
        let old = before.replace("\r\n", "\n");
        let new = after.replace("\r\n", "\n");
        let input = InternedInput::new(old.as_str(), new.as_str());
        let mut diff = Diff::compute(Algorithm::Myers, &input);
        diff.postprocess_lines(&input);
        let owners = changed_owner_ranges(after, before, &diff);
        owner_ranges(after)
            .into_iter()
            .filter_map(|o| {
                let (touched, changed) =
                    owners.function(o.syntax_start, o.syntax_end, o.start_line)?;
                touched.then_some((o.name, changed))
            })
            .collect()
    }

    #[test]
    fn sibling_placement_and_line_endings_cannot_lend_or_hide_declaration_edits() {
        let sibling = "pub unsafe fn adjacent() {}";
        for separator in [" ", "\n", "\r\n"] {
            for other in ["", "pub unsafe fn deleted() {}\n"] {
                for (from, to, name, changed) in [
                    ("fn first() {}", "fn firs() {}", "firs", true),
                    ("fn café() {}", "fn caf() {}", "caf", true),
                    ("fn read(x: u8) {}", "fn read() {}", "read", true),
                    (
                        "fn read() {\n    check();\n}",
                        "fn read() {}",
                        "read",
                        false,
                    ),
                ] {
                    let old = format!("pub unsafe {from}{separator}{other}{sibling}\n");
                    let new = format!("pub unsafe {to}{separator}{sibling}\n");
                    assert_eq!(
                        selected(&old, &new),
                        [(name.to_string(), changed)],
                        "{old:?} -> {new:?}",
                    );
                }
            }
        }
    }

    #[test]
    fn adding_or_deleting_siblings_does_not_reselect_the_survivor() {
        for (before, after) in [
            ("fn first() {} fn second() {}", "fn second() {}"),
            ("fn first() {} fn second() {}", "fn first() {}"),
            ("fn outer() {\n    fn nested() {}\n}\n", "fn outer() {\n}\n"),
            ("fn outer() { fn nested() {} }\n", "fn outer() { }\n"),
        ] {
            assert!(selected(before, after).is_empty(), "{before}");
            let added = selected(after, before);
            assert_eq!(added.len(), 1, "{before} -> {added:?}");
            assert!(added[0].1);
        }
    }
}
