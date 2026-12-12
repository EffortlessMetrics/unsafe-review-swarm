//! Git lines are too broad for two functions on the same line. Narrow
//! replacements to the changed bytes on each side, retaining old ownership
//! for deletions and original byte coordinates for syntax lookups.
use std::ops::Range;

#[derive(Default)]
pub(super) struct Edits {
    // Hunks arrive in order. Store inclusive byte spans in that same order.
    pub before: Vec<(usize, usize)>,
    pub after: Vec<(usize, usize)>,
    // A replaced line can lose bytes without gaining any. Keep the old
    // half-open span and the corresponding edit point on the current line.
    shortened: Vec<(usize, usize, usize)>,
    // (old first line, old last line, new first line), all one-based.
    surviving: Vec<(usize, usize, usize)>,
}

impl Edits {
    pub fn new(
        before: &str,
        old_starts: &[usize],
        after: &str,
        new_starts: &[usize],
        changes: &imara_diff::Diff,
    ) -> Self {
        let old = Source {
            text: before,
            starts: old_starts,
        };
        let new = Source {
            text: after,
            starts: new_starts,
        };
        let mut edits = Self::default();
        let (mut prior, mut current) = (0, 0);
        for hunk in changes.hunks() {
            let start = hunk.before.start as usize;
            if start > prior {
                edits.surviving.push((prior + 1, start, current + 1));
            }
            prior = hunk.before.end as usize;
            current = hunk.after.end as usize;
            if hunk.before.len() == hunk.after.len() {
                // A surviving line may lose a guard immediately before
                // a nested item. Its deleted bytes belong to the old owner.
                edits
                    .surviving
                    .push((start + 1, prior, hunk.after.start as usize + 1));
                for (a, b) in hunk.before.zip(hunk.after) {
                    edits.record(old.slice(a..a + 1), new.slice(b..b + 1));
                }
            } else {
                edits.record(old.slice(hunk.before), new.slice(hunk.after));
            }
        }
        if prior < old_starts.len() {
            edits
                .surviving
                .push((prior + 1, old_starts.len(), current + 1));
        }
        edits
    }

    fn record(&mut self, (old, a): (usize, &[u8]), (new, b): (usize, &[u8])) {
        let left = a.iter().zip(b).take_while(|(a, b)| a == b).count();
        let right = a[left..]
            .iter()
            .rev()
            .zip(b[left..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        if left + right < a.len() {
            self.before.push((old + left, old + a.len() - right - 1));
        }
        if left + right < b.len() {
            self.after.push((new + left, new + b.len() - right - 1));
        } else if !b.is_empty() && a.len() > b.len() {
            self.shortened
                .push((old + left, old + a.len() - right, new + left));
        }
    }

    /// Only a deletion wholly within an old signature can directly edit
    /// the new one. Guard removal before a nested item must stay with its
    /// original owner even if the deletion ends at the nested declaration.
    pub fn shortened_signature(
        &self,
        start: usize,
        end: usize,
    ) -> impl Iterator<Item = usize> + '_ {
        let first = self.shortened.partition_point(|&(left, _, _)| left < start);
        self.shortened[first..]
            .iter()
            .take_while(move |&&(left, _, _)| left < end)
            .filter_map(move |&(_, right, point)| (right <= end).then_some(point))
    }

    pub fn survivor(&self, start: usize, end: usize) -> Option<usize> {
        let pos = self.surviving.partition_point(|&(_, last, _)| last < start);
        let &(first, _, next) = self.surviving.get(pos)?;
        (first <= end).then(|| next + start.saturating_sub(first))
    }
}

struct Source<'a> {
    text: &'a str,
    starts: &'a [usize],
}

impl Source<'_> {
    fn slice(&self, lines: Range<u32>) -> (usize, &[u8]) {
        let at = |line: u32| {
            self.starts
                .get(line as usize)
                .copied()
                .unwrap_or(self.text.len())
        };
        let offset = at(lines.start);
        let bytes = &self.text.as_bytes()[offset..at(lines.end)];
        // Line matching has already normalized CRLF. Exclude terminators
        // here too, so a changed suffix stops inside its original function.
        let content = bytes
            .strip_suffix(b"\r\n")
            .or_else(|| bytes.strip_suffix(b"\n"))
            .unwrap_or(bytes);
        (offset, content)
    }
}
