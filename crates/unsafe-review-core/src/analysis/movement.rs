//! Base/head movement evaluation (#2271 PR1).
//!
//! A pure, additive subject-attribution evaluator: compare two complete
//! [`AnalyzeOutput`]s card by card on canonical subject identity and
//! classify each subject as introduced, worsened, improved, resolved,
//! inherited context, or unknown/not-comparable. It never rewrites
//! policy/baseline semantics, the outcome comparator, or any projection;
//! each entry additionally records the existing ledger-derived baseline
//! state and outcome movement side by side so compatibility can be judged
//! without changing them.

use crate::api::{AnalyzeOutput, Scope};
use crate::domain::ReviewCard;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Base/head movement verdict for one canonical subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SubjectMovement {
    /// Present at head, absent from a complete base: the PR introduced it.
    Introduced,
    /// Present on both sides with regressed evidence.
    Worsened,
    /// Present on both sides with improved evidence and the gap still open.
    /// Stronger evidence is never blanket completion.
    Improved,
    /// Present at base, genuinely absent at head under complete comparable
    /// analyses that covered the subject's file.
    Resolved,
    /// Present on both sides without evidence regression: pre-existing
    /// context, not a PR introduction.
    Inherited,
    /// Ambiguous identity or incomparable analyses: no clean verdict.
    Unknown,
}

impl SubjectMovement {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Introduced => "introduced",
            Self::Worsened => "worsened",
            Self::Improved => "improved",
            Self::Resolved => "resolved",
            Self::Inherited => "inherited",
            Self::Unknown => "unknown",
        }
    }
}

/// One subject's movement verdict with its basis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SubjectMovementEntry {
    /// Canonical subject identity (card identity without the per-run
    /// `-cN` counter).
    pub subject: String,
    pub base_card_id: Option<String>,
    pub head_card_id: Option<String>,
    pub movement: SubjectMovement,
    pub reason: String,
    /// Existing ledger-derived posture of the current (head if present,
    /// else base) card, recorded side by side, never recomputed here.
    pub ledger_baseline_state: String,
    pub ledger_outcome_movement: String,
}

/// Reconciled summary counts: the six buckets always sum to `subjects`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MovementSummary {
    pub introduced: usize,
    pub worsened: usize,
    pub improved: usize,
    pub resolved: usize,
    pub inherited: usize,
    pub unknown: usize,
    pub subjects: usize,
}

/// Evaluated base/head movement for one subject set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MovementReport {
    pub summary: MovementSummary,
    pub subjects: Vec<SubjectMovementEntry>,
}

/// Canonical subject identity: the card identity without the per-run
/// `-cN` counter suffix, which restarts every analysis and must never
/// distinguish the same subject across base and head.
pub(crate) fn subject_base(id: &str) -> &str {
    match id.rsplit_once("-c") {
        Some((base, count))
            if !base.is_empty()
                && !count.is_empty()
                && count.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            base
        }
        _ => id,
    }
}

/// Whether an analysis side covered `file`: a repo-scope analysis scans
/// everything; a diff-scoped analysis covers only its candidate files.
/// Both disappearance directions consult this so a narrow scan can neither
/// invent introductions nor confirm resolutions for files it never saw.
fn side_covers_file(side: &AnalyzeOutput, file: &std::path::Path) -> bool {
    if side.scope == Scope::Repo {
        return true;
    }
    side.diff_scoped_files.contains(file)
}

/// Restrict uncertainty to subjects whose older grouping actually
/// occurs on the other side. Two current scans stay fully comparable.
pub(crate) fn regrouped_subjects<'a>(
    splits: &BTreeMap<String, BTreeSet<String>>,
    other_ids: impl Iterator<Item = &'a str>,
) -> BTreeSet<String> {
    let mut uncertain = BTreeSet::new();
    if !splits.is_empty() {
        for subject in other_ids.map(subject_base) {
            if let Some(members) = splits.get(subject)
                && uncertain.insert(subject.to_string())
            {
                uncertain.extend(members.iter().cloned());
            }
        }
    }
    uncertain
}

pub(super) fn outside_subjects(ids: &BTreeSet<String>) -> BTreeSet<&str> {
    ids.iter().map(|id| subject_base(id)).collect()
}

/// Evidence movement between two cards for the same subject.
/// Only the first regression or improvement direction is reported;
/// precedence is worsened over improved, mirroring snapshot comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EvidenceMovement {
    Regressed,
    Improved,
    Same,
}

/// The caller guarantees identical obligation key sets (see
/// `compare_subject`, which maps key-set drift to Unknown before calling
/// here); the per-key lookup below is total under that contract.
fn compare_evidence(before: &ReviewCard, after: &ReviewCard) -> EvidenceMovement {
    let mut improved = false;
    // Contract presence.
    match (before.contract.present, after.contract.present) {
        (true, false) => return EvidenceMovement::Regressed,
        (false, true) => improved = true,
        _ => {}
    }
    // Per-obligation discharge presence.
    let before_by_key: BTreeMap<&str, bool> = before
        .obligation_evidence
        .iter()
        .map(|evidence| (evidence.obligation.key.as_str(), evidence.discharge.present))
        .collect();
    let after_by_key: BTreeMap<&str, bool> = after
        .obligation_evidence
        .iter()
        .map(|evidence| (evidence.obligation.key.as_str(), evidence.discharge.present))
        .collect();
    for (key, before_present) in &before_by_key {
        let after_present = after_by_key[key];
        match (*before_present, after_present) {
            (true, false) => return EvidenceMovement::Regressed,
            (false, true) => improved = true,
            _ => {}
        }
    }
    // Witness presence and verdict. Any verdict change on a present
    // witness is new observation (improved knowledge), never a repair
    // verdict: a confirmed observation keeps the defect open by product
    // rule, and a verdict-less import closes witness coverage without
    // resolving the underlying operation.
    match (before.witness.present, after.witness.present) {
        (true, false) => return EvidenceMovement::Regressed,
        (false, true) => improved = true,
        (true, true) if before.witness.verdict != after.witness.verdict => improved = true,
        _ => {}
    }
    // Reach: unreached versus reached.
    let reached = |state: &str| state != "unreached";
    match (
        reached(before.reach.state.as_str()),
        reached(after.reach.state.as_str()),
    ) {
        (true, false) => return EvidenceMovement::Regressed,
        (false, true) => improved = true,
        _ => {}
    }
    if improved {
        EvidenceMovement::Improved
    } else {
        EvidenceMovement::Same
    }
}

fn obligation_keys_match(before: &ReviewCard, after: &ReviewCard) -> bool {
    let mut before_keys: Vec<&str> = before
        .obligation_evidence
        .iter()
        .map(|evidence| evidence.obligation.key.as_str())
        .collect();
    let mut after_keys: Vec<&str> = after
        .obligation_evidence
        .iter()
        .map(|evidence| evidence.obligation.key.as_str())
        .collect();
    before_keys.sort_unstable();
    after_keys.sort_unstable();
    before_keys == after_keys
}

/// Evaluate base/head movement over two analyses.
///
/// Fail-closed comparability: only complete sides license
/// disappearance-based verdicts, and resolution additionally requires the
/// head analysis to have covered the subject's file. Ambiguous duplicate
/// subjects and obligation-set drift yield Unknown, never a forced
/// introduced/resolved pair.
pub fn evaluate_base_head_movement(base: &AnalyzeOutput, head: &AnalyzeOutput) -> MovementReport {
    let evidence_limited =
        !base.summary.scan_limitations.is_empty() || !head.summary.scan_limitations.is_empty();
    let base_complete = base.can_confirm_absence();
    let head_complete = head.can_confirm_absence();
    let mut regrouped = regrouped_subjects(
        &base.summary.split_operation_subjects,
        head.cards.iter().map(|card| card.id.0.as_str()),
    );
    regrouped.extend(regrouped_subjects(
        &head.summary.split_operation_subjects,
        base.cards.iter().map(|card| card.id.0.as_str()),
    ));
    let outside_base = outside_subjects(&base.summary.outside_diff_ids);
    let outside_head = outside_subjects(&head.summary.outside_diff_ids);
    let mut base_by_subject: BTreeMap<String, Vec<&ReviewCard>> = BTreeMap::new();
    for card in &base.cards {
        base_by_subject
            .entry(subject_base(&card.id.0).to_string())
            .or_default()
            .push(card);
    }
    let mut head_by_subject: BTreeMap<String, Vec<&ReviewCard>> = BTreeMap::new();
    for card in &head.cards {
        head_by_subject
            .entry(subject_base(&card.id.0).to_string())
            .or_default()
            .push(card);
    }
    let mut keys: Vec<String> = base_by_subject.keys().cloned().collect();
    for key in head_by_subject.keys() {
        if !base_by_subject.contains_key(key) {
            keys.push(key.clone());
        }
    }
    keys.sort();
    let mut subjects: Vec<SubjectMovementEntry> = Vec::new();
    let mut introduced = 0usize;
    let mut worsened = 0usize;
    let mut improved = 0usize;
    let mut resolved = 0usize;
    let mut inherited = 0usize;
    let mut unknown = 0usize;
    for subject in keys {
        let base_cards = base_by_subject.get(&subject).map_or(&[][..], Vec::as_slice);
        let head_cards = head_by_subject.get(&subject).map_or(&[][..], Vec::as_slice);
        let entry = match (base_cards, head_cards) {
            _ if (base_cards.is_empty() || head_cards.is_empty()) && regrouped.contains(&subject) => unknown_entry(
                &subject, base_cards, head_cards,
                "a whole-line card corresponds to separate operations, so movement is unknown",
            ),
            _ if outside_base.contains(subject.as_str()) || outside_head.contains(subject.as_str()) => unknown_entry(
                &subject, base_cards, head_cards,
                "at least one occurrence is outside the diff window, so movement is unknown",
            ),
            ([base_card], [head_card]) if base_card.site.location.file != head_card.site.location.file => unknown_entry(
                &subject, base_cards, head_cards,
                "the subject refers to different source files, so movement is unknown",
            ),
            ([base_card], [head_card]) => compare_subject(&subject, base_card, head_card, evidence_limited),
            ([], [head_card]) if base_complete
                && side_covers_file(base, &head_card.site.location.file) =>
            {
                SubjectMovementEntry {
                    subject: subject.clone(),
                    base_card_id: None,
                    head_card_id: Some(head_card.id.0.clone()),
                    movement: SubjectMovement::Introduced,
                    reason: "subject is present at head and absent from the complete base analysis that covered its file"
                        .to_string(),
                    ledger_baseline_state: ledger_of(head_card).0,
                    ledger_outcome_movement: ledger_of(head_card).1,
                }
            }
            ([base_card], []) if head_complete
                && side_covers_file(head, &base_card.site.location.file) =>
            {
                SubjectMovementEntry {
                    subject: subject.clone(),
                    base_card_id: Some(base_card.id.0.clone()),
                    head_card_id: None,
                    movement: SubjectMovement::Resolved,
                    reason: "subject is present at base and genuinely absent from the complete head analysis that covered its file"
                        .to_string(),
                    ledger_baseline_state: ledger_of(base_card).0,
                    ledger_outcome_movement: ledger_of(base_card).1,
                }
            }
            ([], [_]) if !base_complete => unknown_entry(
                &subject,
                &[],
                head_cards,
                "the base analysis is incomplete, so a head-only subject cannot be introduced",
            ),
            ([], [_]) => unknown_entry(
                &subject,
                &[],
                head_cards,
                "the base analysis did not cover the subject's file, so a head-only subject cannot be introduced",
            ),
            ([], _) => unknown_entry(
                &subject,
                &[],
                head_cards,
                "duplicate subject identity at head prevents a clean verdict",
            ),
            (_, []) if !head_complete => unknown_entry(
                &subject,
                base_cards,
                &[],
                "the head analysis is incomplete, so a base-only subject cannot be resolved",
            ),
            (_, []) => unknown_entry(
                &subject,
                base_cards,
                &[],
                "the head analysis did not cover the subject's file, so a base-only subject cannot be resolved",
            ),
            _ => unknown_entry(
                &subject,
                base_cards,
                head_cards,
                "duplicate subject identity on base, head, or both prevents a clean verdict",
            ),
        };
        match entry.movement {
            SubjectMovement::Introduced => introduced += 1,
            SubjectMovement::Worsened => worsened += 1,
            SubjectMovement::Improved => improved += 1,
            SubjectMovement::Resolved => resolved += 1,
            SubjectMovement::Inherited => inherited += 1,
            SubjectMovement::Unknown => unknown += 1,
        }
        subjects.push(entry);
    }
    let summary = MovementSummary {
        introduced,
        worsened,
        improved,
        resolved,
        inherited,
        unknown,
        subjects: subjects.len(),
    };
    MovementReport { summary, subjects }
}

/// Unknown verdict with the best available identity context: the first
/// base card when present, else the first head card.
fn unknown_entry(
    subject: &str,
    base_cards: &[&ReviewCard],
    head_cards: &[&ReviewCard],
    reason: &str,
) -> SubjectMovementEntry {
    let (base_id, head_id, ledger) = match (base_cards.first(), head_cards.first()) {
        (Some(base_card), _) => (
            Some(base_card.id.0.clone()),
            head_cards.first().map(|card| card.id.0.clone()),
            ledger_of(base_card),
        ),
        (None, Some(head_card)) => (None, Some(head_card.id.0.clone()), ledger_of(head_card)),
        (None, None) => (None, None, ("unknown".to_string(), "unknown".to_string())),
    };
    SubjectMovementEntry {
        subject: subject.to_string(),
        base_card_id: base_id,
        head_card_id: head_id,
        movement: SubjectMovement::Unknown,
        reason: reason.to_string(),
        ledger_baseline_state: ledger.0,
        ledger_outcome_movement: ledger.1,
    }
}

fn ledger_of(card: &ReviewCard) -> (String, String) {
    let block = card.coverage_block();
    (
        block.baseline_state.as_str().to_string(),
        block.outcome_movement.as_str().to_string(),
    )
}

fn compare_subject(
    subject: &str,
    before: &ReviewCard,
    after: &ReviewCard,
    evidence_limited: bool,
) -> SubjectMovementEntry {
    let (ledger_baseline_state, ledger_outcome_movement) = ledger_of(after);
    let entry = |movement, reason: String| SubjectMovementEntry {
        subject: subject.to_string(),
        base_card_id: Some(before.id.0.clone()),
        head_card_id: Some(after.id.0.clone()),
        movement,
        reason,
        ledger_baseline_state: ledger_baseline_state.clone(),
        ledger_outcome_movement: ledger_outcome_movement.clone(),
    };
    if !obligation_keys_match(before, after) {
        return entry(
            SubjectMovement::Unknown,
            "obligation sets differ between base and head; the subjects are not cleanly comparable"
                .to_string(),
        );
    }
    match compare_evidence(before, after) {
        EvidenceMovement::Regressed | EvidenceMovement::Improved if evidence_limited => entry(
            SubjectMovement::Unknown,
            "a limited scan may have changed which evidence was collected".to_string(),
        ),
        EvidenceMovement::Regressed => entry(
            SubjectMovement::Worsened,
            "same subject remains but evidence regressed at head".to_string(),
        ),
        EvidenceMovement::Improved => entry(
            SubjectMovement::Improved,
            "same subject remains open with improved evidence at head; the underlying operation is not resolved"
                .to_string(),
        ),
        EvidenceMovement::Same => entry(
            SubjectMovement::Inherited,
            "same subject is present on both sides without evidence regression".to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subject_base_strips_exactly_one_counted_suffix() {
        assert_eq!(
            subject_base("UR-crate-src-lib-rs-owner-op-read-deadbeef1234-alignment-c1"),
            "UR-crate-src-lib-rs-owner-op-read-deadbeef1234-alignment"
        );
        assert_eq!(
            subject_base("UR-crate-src-lib-rs-owner-op-read-deadbeef1234-alignment-c12"),
            "UR-crate-src-lib-rs-owner-op-read-deadbeef1234-alignment"
        );
        // A trailing `-c` without digits, or content that merely looks
        // counter-like deeper in the identity, is never stripped.
        assert_eq!(subject_base("UR-no-counter"), "UR-no-counter");
        assert_eq!(subject_base("UR-ends-with-c"), "UR-ends-with-c");
        assert_eq!(subject_base("UR-c1-c2"), "UR-c1");
    }
}
