//! Spread-aware selection (SPEC-0013). Discovery supplies one contiguous,
//! source-ordered group per file and prioritizes source roots. Select in
//! that order, then present the retained cards in stable path/line order.

use crate::domain::{Confidence, Priority, ReviewCard};
use std::cmp::Reverse;

pub(super) fn select(mut cards: Vec<ReviewCard>, budget: usize) -> Vec<ReviewCard> {
    if budget == 0 {
        return Vec::new();
    }
    if budget < cards.len() {
        let mut keep = vec![false; cards.len()];
        let mut remaining = budget;
        let mut start = 0;

        // Breadth first. Equal ranks retain the first site in source order.
        for group in cards.chunk_by(|a, b| a.site.location.file == b.site.location.file) {
            if remaining == 0 {
                break;
            }
            if let Some((index, _)) = group.iter().enumerate().min_by_key(|(_, card)| rank(card)) {
                keep[start + index] = true;
                remaining -= 1;
            }
            start += group.len();
        }

        // Only partition the leftovers when there is room for more cards.
        // The original index makes ties deterministic without a full sort.
        if remaining > 0 {
            let mut rest: Vec<_> = (0..cards.len()).filter(|&i| !keep[i]).collect();
            let (best, _, _) =
                rest.select_nth_unstable_by_key(remaining, |&i| (rank(&cards[i]), i));
            for &index in best.iter() {
                keep[index] = true;
            }
        }

        let mut selected = keep.into_iter();
        cards.retain(|_| selected.next().unwrap_or(false));
    }
    cards.sort_by(|left, right| {
        let a = &left.site.location;
        let b = &right.site.location;
        a.file.cmp(&b.file).then(a.line.cmp(&b.line))
    });
    cards
}

fn rank(card: &ReviewCard) -> (u8, u8, Reverse<usize>, usize) {
    let priority = match card.priority {
        Priority::High => 0,
        Priority::Medium => 1,
        Priority::Low => 2,
    };
    let confidence = match card.confidence {
        Confidence::High => 0,
        Confidence::Medium => 1,
        Confidence::Low => 2,
        Confidence::Unknown => 3,
    };
    (
        priority,
        confidence,
        Reverse(card.missing.len()),
        card.site.location.line,
    )
}
