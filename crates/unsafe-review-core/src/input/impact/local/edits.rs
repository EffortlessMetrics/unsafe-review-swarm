//! Compare the changed parts of each function independently. A shared
//! prefix or suffix must not cross into an adjacent or nested declaration.
use super::{Impact, OwnerRange, fragments, line_starts, offset_to_line, owner_ranges};
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;

/// A declaration name either sits in an unchanged run of lines (at the
/// same relative line on both sides) or participates in a replacement.
/// Each name at that position can be used only once, even with shadowing.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Anchor<'a> {
    name: &'a str,
    prior_hunks: usize,
    unchanged_line: Option<usize>,
}

struct Part {
    hunk: usize,
    bytes: Range<usize>,
}

struct Source<'a> {
    text: &'a [u8],
    starts: Vec<usize>,
    hunks: Vec<Range<usize>>,
}

impl<'a> Source<'a> {
    fn new(text: &'a str, lines: impl Iterator<Item = Range<u32>>) -> Self {
        let starts = line_starts(text);
        let at = |line: u32| starts.get(line as usize).copied().unwrap_or(text.len());
        let hunks = lines.map(|h| at(h.start)..at(h.end)).collect();
        Self {
            text: text.as_bytes(),
            starts,
            hunks,
        }
    }

    fn anchor<'b>(&self, owner: &'b OwnerRange) -> Anchor<'b> {
        let name = owner.name_start;
        let prior_hunks = self.hunks.partition_point(|h| h.end <= name);
        let changed = self
            .hunks
            .get(prior_hunks)
            .is_some_and(|h| h.contains(&name));
        let unchanged_line = (!changed).then(|| {
            let start = prior_hunks.checked_sub(1).map_or(0, |i| self.hunks[i].end);
            offset_to_line(name, &self.starts) - offset_to_line(start, &self.starts)
        });
        Anchor {
            name: &owner.name,
            prior_hunks,
            unchanged_line,
        }
    }

    /// Intersect two ordered sets of disjoint spans. Nested function bytes
    /// belong to the innermost item only, including on a shared line.
    fn parts(&self, owners: &[OwnerRange]) -> Vec<Vec<Part>> {
        let mut result: Vec<Vec<Part>> = owners.iter().map(|_| Vec::new()).collect();
        let mut hunk = 0;
        for (start, last, id) in fragments(owners, |o| (o.syntax_start, o.syntax_end - 1)) {
            while let Some(range) = self.hunks.get(hunk) {
                if range.start > last {
                    break;
                }
                let bytes = start.max(range.start)..(last + 1).min(range.end);
                if !bytes.is_empty() {
                    result[id].push(Part { hunk, bytes });
                }
                if range.end > last {
                    break;
                }
                hunk += 1;
            }
        }
        result
    }

    /// Compare LF and CRLF as the line diff does, retaining source offsets.
    fn bytes(&self, parts: &[Part]) -> impl DoubleEndedIterator<Item = (usize, u8)> + Clone {
        parts
            .iter()
            .flat_map(|part| part.bytes.clone())
            .filter_map(|i| {
                let byte = self.text[i];
                (byte != b'\r' || self.text.get(i + 1) != Some(&b'\n')).then_some((i, byte))
            })
    }
}

pub(super) fn compare(
    previous: &str,
    text: &str,
    owners: &[OwnerRange],
    changes: &imara_diff::Diff,
) -> Vec<Impact> {
    let old = Source::new(previous, changes.hunks().map(|h| h.before));
    let new = Source::new(text, changes.hunks().map(|h| h.after));
    let before = owner_ranges(previous);
    let lost = old.parts(&before);
    let added = new.parts(owners);
    let mut matching = BTreeMap::<_, VecDeque<usize>>::new();
    for (i, owner) in before.iter().enumerate() {
        matching.entry(old.anchor(owner)).or_default().push_back(i);
    }
    owners
        .iter()
        .zip(added)
        .map(|(owner, current)| {
            let prior = matching
                .get_mut(&new.anchor(owner))
                .and_then(VecDeque::pop_front);
            let Some(i) = prior else {
                // The name itself is new, even when it is a prefix of a
                // longer old name and no new middle bytes were inserted.
                return Impact {
                    removed: false,
                    last_added: Some(offset_to_line(
                        current
                            .last()
                            .map_or(owner.name_start, |part| part.bytes.end - 1),
                        &new.starts,
                    )),
                };
            };
            let mut impact = Impact::default();
            let (mut left, mut right) = (lost[i].as_slice(), current.as_slice());
            while let Some(index) = left
                .first()
                .into_iter()
                .chain(right.first())
                .map(|part| part.hunk)
                .min()
            {
                let a = take_hunk(&mut left, index);
                let b = take_hunk(&mut right, index);
                let (removed, added) = difference(
                    old.bytes(a),
                    new.bytes(b),
                    before[i].signature_end,
                    owner.signature_end,
                    a.len() != b.len(),
                );
                impact.removed |= removed;
                if let Some(byte) = added {
                    impact.last_added = Some(offset_to_line(byte, &new.starts));
                }
            }
            impact
        })
        .collect()
}

fn take_hunk<'a>(parts: &mut &'a [Part], hunk: usize) -> &'a [Part] {
    let (current, rest) = parts.split_at(parts.partition_point(|p| p.hunk == hunk));
    *parts = rest;
    current
}

/// Trim common bytes on each side of this owner's part of one hunk.
/// Shortening a signature edits the declaration directly. Removing a
/// guard selects its owner but leaves the surviving declaration unchanged.
fn difference(
    mut old: impl DoubleEndedIterator<Item = (usize, u8)> + Clone,
    mut new: impl DoubleEndedIterator<Item = (usize, u8)> + Clone,
    old_signature_end: usize,
    new_signature_end: usize,
    fragment_count_changed: bool,
) -> (bool, Option<usize>) {
    let common = old
        .clone()
        .zip(new.clone())
        .take_while(|(a, b)| a.1 == b.1)
        .count();
    let left = old.nth(common);
    let right = new.nth(common);
    let mut removed = left.into_iter().chain(old);
    let mut added = right.into_iter().chain(new);
    let suffix = removed
        .clone()
        .rev()
        .zip(added.clone().rev())
        .take_while(|(a, b)| a.1 == b.1)
        .count();
    let last_old = removed.nth_back(suffix);
    let last_new = added.nth_back(suffix);
    // Adding or removing a nested item can leave only its indentation and
    // line break in the enclosing function's fragments.
    if fragment_count_changed
        && removed
            .chain(last_old)
            .chain(added)
            .chain(last_new)
            .all(|(_, byte)| byte.is_ascii_whitespace())
    {
        return (false, None);
    }
    let shortened = match (left, right) {
        (Some((old, _)), Some((new, _))) if old < old_signature_end && new <= new_signature_end => {
            Some(new)
        }
        _ => None,
    };
    (last_old.is_some(), last_new.map(|(i, _)| i).or(shortened))
}
