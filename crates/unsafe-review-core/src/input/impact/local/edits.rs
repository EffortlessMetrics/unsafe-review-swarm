//! Narrow replacement lines to edited bytes. Git's line coordinates alone
//! cannot tell which of two functions on the same line was changed.
use super::line_starts;
use std::ops::Range;

pub(super) fn byte_edits(
    before: &str,
    after: &str,
    starts: &[usize],
    changes: &imara_diff::Diff,
) -> Vec<(usize, usize)> {
    let old_starts = line_starts(before);
    // Hunks already arrive in order. Keep the ranges contiguous.
    let mut result = Vec::new();
    let mut record = |old: Range<u32>, new: Range<u32>| {
        let prior = bytes(before, &old_starts, old);
        let offset = starts[new.start as usize];
        let current = bytes(after, starts, new);
        // Byte comparisons never slice a str or require a character boundary.
        let left = prior
            .iter()
            .zip(current)
            .take_while(|(a, b)| a == b)
            .count();
        let right = prior[left..]
            .iter()
            .rev()
            .zip(current[left..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        // A deletion within a surviving line still touches the owner at
        // the edit point, even when no inserted bytes remain.
        let first = left.min(current.len().saturating_sub(1));
        let last = (current.len() - right).saturating_sub(1).max(first);
        result.push((offset + first, offset + last));
    };
    for hunk in changes.hunks().filter(|h| !h.after.is_empty()) {
        if hunk.before.len() == hunk.after.len() {
            for (old, new) in hunk.before.zip(hunk.after) {
                record(old..old + 1, new..new + 1);
            }
        } else {
            record(hunk.before, hunk.after);
        }
    }
    result
}

fn bytes<'a>(text: &'a str, starts: &[usize], lines: Range<u32>) -> &'a [u8] {
    let at = |line: u32| starts.get(line as usize).copied().unwrap_or(text.len());
    &text.as_bytes()[at(lines.start)..at(lines.end)]
}
