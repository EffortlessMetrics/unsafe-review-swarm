use crate::api::ScanLimitations;
use crate::candidate::{
    MANUAL_CANDIDATE_INDEX_SCHEMA_VERSION, MANUAL_CANDIDATE_SCHEMA_VERSION, ManualCandidate,
    ManualCandidateEvidence, ManualCandidateOracleMap, ManualCandidateProofMode,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
use crate::output::{NO_CHANGED_GAPS_LIMITATION, NO_CHANGED_GAPS_MESSAGE};

mod markdown;
mod witness;

const TRUST_BOUNDARY: &str = "Static unsafe contract review outcome only; this compares existing ReviewCard snapshots and manual candidate snapshots, not memory-safety proof, not UB-free status, not Miri-clean status, not site-execution evidence, not calibrated precision/recall, not policy-ready status, and not witness execution.";
const MAX_REVIEWER_MOVEMENT_REASONS: usize = 5;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutcomeReport {
    pub schema_version: String,
    pub tool: String,
    pub mode: String,
    pub before_id: String,
    pub after_id: String,
    pub trust_boundary: String,
    pub limitations: Vec<String>,
    pub before: OutcomeSnapshotSummary,
    pub after: OutcomeSnapshotSummary,
    pub summary: OutcomeSummary,
    pub reviewer_delta: OutcomeReviewerDelta,
    pub cards: OutcomeCards,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutcomeSnapshotSummary {
    pub schema_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub cards: usize,
    pub open_actionable_gaps: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct OutcomeSummary {
    pub new: usize,
    pub resolved: usize,
    pub improved: usize,
    pub regressed: usize,
    pub unchanged: usize,
    /// Subjects with no clean verdict: incomparable snapshots, unknown
    /// classes, or drifted obligation identity. Never a silent bucket.
    #[serde(default)]
    pub unknown: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct OutcomeReviewerDelta {
    pub new_cards: usize,
    pub resolved_cards: usize,
    pub improved_cards: usize,
    pub regressed_cards: usize,
    pub unchanged_cards: usize,
    pub unknown_cards: usize,
    pub receipt_movement: OutcomeReceiptMovement,
    pub movement_reasons: Vec<OutcomeMovementReason>,
    pub top_remaining_gaps: Vec<OutcomeRemainingGap>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct OutcomeReceiptMovement {
    pub improved: usize,
    pub regressed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutcomeMovementReason {
    pub status: String,
    pub card_id: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutcomeRemainingGap {
    pub card_id: String,
    #[serde(rename = "class")]
    pub class_name: String,
    pub priority: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof_path: Option<String>,
    pub missing_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct OutcomeCards {
    pub new: Vec<OutcomeCard>,
    pub resolved: Vec<OutcomeCard>,
    pub improved: Vec<OutcomeCard>,
    pub regressed: Vec<OutcomeCard>,
    pub unchanged: Vec<OutcomeCard>,
    pub unknown: Vec<OutcomeCard>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutcomeCard {
    pub card_id: String,
    pub reason: String,
    pub before: Option<OutcomeCardState>,
    pub after: Option<OutcomeCardState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutcomeCardState {
    #[serde(rename = "class")]
    pub class_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manual_candidate: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analyzer_discovered: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<OutcomeLocation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof_path: Option<String>,
    pub priority: String,
    pub missing_count: usize,
    pub witness: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub safe_caller: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invariant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oracle_map: Option<ManualCandidateOracleMap>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof_mode: Option<ManualCandidateProofMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_boundary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_aperture: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<OutcomeManualCandidateEvidence>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fix_options: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub test_targets: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub do_not_touch: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_action: Option<String>,
    pub missing: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trust_boundary: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutcomeManualCandidateEvidence {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limitation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OutcomeLocation {
    pub file: String,
    pub line: usize,
}

#[derive(Deserialize)]
struct Snapshot {
    schema_version: String,
    #[serde(default)]
    source: Option<String>,
    summary: SnapshotSummary,
    cards: Vec<SnapshotCard>,
    /// Analysis scope that produced the snapshot (`"repo"` or `"diff"`).
    /// Absent on legacy snapshots, which keep today's verdicts unchanged.
    #[serde(default)]
    scope: Option<String>,
    /// Changed files named by the diff that were never scanned. Absent or
    /// empty means the scan covered its candidate set.
    #[serde(default)]
    unresolved_diff_files: Option<Vec<String>>,
    /// Changed paths refused rather than scanned. Absent or empty means
    /// nothing was refused.
    #[serde(default)]
    rejected_diff_files: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct SnapshotSummary {
    cards: usize,
    open_actionable_gaps: usize,
    /// True when the scan hit a card cap and may have missed cards.
    /// Absent on legacy snapshots, which keep today's verdicts unchanged.
    #[serde(default)]
    scan_capped: Option<bool>,
    #[serde(default)]
    scan_limitations: ScanLimitations,
    #[serde(default)]
    split_operation_subjects: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Deserialize)]
struct SnapshotCard {
    id: String,
    #[serde(rename = "class")]
    class_name: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    manual_candidate: Option<bool>,
    #[serde(default)]
    analyzer_discovered: Option<bool>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default, alias = "site")]
    location: Option<SnapshotLocation>,
    #[serde(default)]
    operation: Option<String>,
    #[serde(default)]
    operation_family: Option<String>,
    #[serde(default)]
    proof_path: Option<String>,
    priority: String,
    #[serde(default)]
    witness: String,
    #[serde(default)]
    next_action: Option<String>,
    #[serde(default)]
    missing: Vec<String>,
    #[serde(default)]
    trust_boundary: Option<String>,
    #[serde(default)]
    evidence_count: Option<usize>,
    /// Obligation identities present on the card, read from the standard
    /// `obligation_evidence[].key` array that analyzer snapshots already
    /// emit. Compared as a set, but only when both sides supply the field:
    /// a legacy snapshot that omits the array carries no obligation identity
    /// to drift from, so mixed-version pairs keep today's verdict.
    /// Absent on legacy snapshots, which keep today's verdicts unchanged.
    #[serde(default)]
    obligation_evidence: Option<Vec<SnapshotObligation>>,
    #[serde(skip)]
    safe_caller: Option<String>,
    #[serde(skip)]
    invariant: Option<String>,
    #[serde(skip)]
    oracle_map: Option<ManualCandidateOracleMap>,
    #[serde(skip)]
    proof_mode: Option<ManualCandidateProofMode>,
    #[serde(skip)]
    fix_boundary: Option<String>,
    #[serde(skip)]
    pr_aperture: Option<String>,
    #[serde(skip)]
    evidence: Vec<OutcomeManualCandidateEvidence>,
    #[serde(skip)]
    fix_options: Vec<String>,
    #[serde(skip)]
    test_targets: Vec<String>,
    #[serde(skip)]
    do_not_touch: Vec<String>,
}

#[derive(Clone, Deserialize)]
struct SnapshotLocation {
    file: String,
    line: usize,
}

#[derive(Clone, Deserialize)]
struct SnapshotObligation {
    #[serde(default)]
    key: String,
}

#[derive(Deserialize)]
struct SnapshotSchema {
    schema_version: Option<String>,
}

#[derive(Deserialize)]
struct ManualCandidateIndexSnapshot {
    schema_version: String,
    #[serde(default)]
    source: Option<String>,
    summary: ManualCandidateIndexSummary,
    candidates: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct ManualCandidateIndexSummary {
    manual_candidates: usize,
    #[serde(default)]
    analyzer_discovered: usize,
}

pub fn compare_json(before_json: &str, after_json: &str) -> Result<OutcomeReport, String> {
    let before = parse_snapshot(before_json, "before")?;
    let after = parse_snapshot(after_json, "after")?;
    compare_snapshots(before, after)
}

pub fn render_json(report: &OutcomeReport) -> String {
    match serde_json::to_string_pretty(report) {
        Ok(text) => text,
        Err(err) => format!("{{\n  \"error\": \"outcome serialization failed: {err}\"\n}}"),
    }
}

pub fn render_markdown(report: &OutcomeReport) -> String {
    markdown::render_markdown(report)
}

fn parse_snapshot(text: &str, label: &str) -> Result<Snapshot, String> {
    let schema: SnapshotSchema = serde_json::from_str(text)
        .map_err(|err| format!("parse {label} unsafe-review JSON snapshot failed: {err}"))?;
    if schema.schema_version.as_deref() == Some(MANUAL_CANDIDATE_SCHEMA_VERSION) {
        let candidate = ManualCandidate::from_json_str(text)
            .map_err(|err| format!("parse {label} manual candidate snapshot failed: {err}"))?;
        return Ok(snapshot_from_manual_candidate(candidate));
    }
    if schema.schema_version.as_deref() == Some(MANUAL_CANDIDATE_INDEX_SCHEMA_VERSION) {
        let index: ManualCandidateIndexSnapshot = serde_json::from_str(text).map_err(|err| {
            format!("parse {label} manual candidate index snapshot failed: {err}")
        })?;
        return snapshot_from_manual_candidate_index(index, label);
    }
    let snapshot: Snapshot = serde_json::from_str(text)
        .map_err(|err| format!("parse {label} unsafe-review JSON snapshot failed: {err}"))?;
    if snapshot.schema_version.trim().is_empty() {
        return Err(format!("{label} snapshot is missing `schema_version`"));
    }
    if snapshot.summary.cards != snapshot.cards.len() {
        return Err(format!(
            "{label} snapshot summary card count {} does not match {} card object(s)",
            snapshot.summary.cards,
            snapshot.cards.len()
        ));
    }
    Ok(snapshot)
}

fn snapshot_from_manual_candidate(candidate: ManualCandidate) -> Snapshot {
    Snapshot {
        schema_version: candidate.schema_version.clone(),
        source: Some("manual".to_string()),
        summary: SnapshotSummary {
            cards: 1,
            open_actionable_gaps: 1,
            scan_capped: None,
            scan_limitations: ScanLimitations::default(),
            split_operation_subjects: BTreeMap::new(),
        },
        cards: vec![snapshot_card_from_manual_candidate(candidate)],
        scope: None,
        unresolved_diff_files: None,
        rejected_diff_files: None,
    }
}

fn snapshot_from_manual_candidate_index(
    index: ManualCandidateIndexSnapshot,
    label: &str,
) -> Result<Snapshot, String> {
    if index.schema_version != MANUAL_CANDIDATE_INDEX_SCHEMA_VERSION {
        return Err(format!(
            "{label} manual candidate index schema_version must be `{MANUAL_CANDIDATE_INDEX_SCHEMA_VERSION}`"
        ));
    }
    if index.summary.manual_candidates != index.candidates.len() {
        return Err(format!(
            "{label} manual candidate index summary.manual_candidates {} does not match {} candidate object(s)",
            index.summary.manual_candidates,
            index.candidates.len()
        ));
    }
    if index.summary.analyzer_discovered != 0 {
        return Err(format!(
            "{label} manual candidate index summary.analyzer_discovered must stay 0"
        ));
    }

    let mut cards = Vec::with_capacity(index.candidates.len());
    for (idx, candidate) in index.candidates.into_iter().enumerate() {
        let candidate_text = serde_json::to_string(&candidate).map_err(|err| {
            format!("serialize {label} manual candidate index candidate {idx} failed: {err}")
        })?;
        let candidate = ManualCandidate::from_json_str(&candidate_text).map_err(|err| {
            format!("parse {label} manual candidate index candidate {idx} failed: {err}")
        })?;
        cards.push(snapshot_card_from_manual_candidate(candidate));
    }

    let count = cards.len();
    Ok(Snapshot {
        schema_version: index.schema_version,
        source: Some(
            index
                .source
                .filter(|source| !source.trim().is_empty())
                .unwrap_or_else(|| "manual_candidate_index".to_string()),
        ),
        summary: SnapshotSummary {
            cards: count,
            open_actionable_gaps: count,
            scan_capped: None,
            scan_limitations: ScanLimitations::default(),
            split_operation_subjects: BTreeMap::new(),
        },
        cards,
        scope: None,
        unresolved_diff_files: None,
        rejected_diff_files: None,
    })
}

fn snapshot_card_from_manual_candidate(candidate: ManualCandidate) -> SnapshotCard {
    let evidence_count = candidate.evidence.len();
    let evidence = candidate
        .evidence
        .iter()
        .map(OutcomeManualCandidateEvidence::from)
        .collect();
    SnapshotCard {
        id: candidate.id,
        class_name: "manual_candidate".to_string(),
        source: Some("manual".to_string()),
        manual_candidate: Some(true),
        analyzer_discovered: Some(false),
        title: Some(candidate.title),
        location: Some(SnapshotLocation {
            file: candidate.location.file.display().to_string(),
            line: candidate.location.line,
        }),
        operation: Some(candidate.unsafe_operation),
        operation_family: Some(candidate.operation_family),
        proof_path: Some("human_review_only".to_string()),
        priority: "advisory".to_string(),
        witness: "manual candidate external evidence packet; no analyzer witness execution"
            .to_string(),
        next_action: Some(
            "Review the manual candidate, preserve the external evidence packet, and attach receipts only when they match this manual candidate ID."
                .to_string(),
        ),
        missing: Vec::new(),
        trust_boundary: Some(candidate.trust_boundary),
        evidence_count: Some(evidence_count),
        obligation_evidence: None,
        safe_caller: Some(candidate.safe_caller),
        invariant: Some(candidate.invariant),
        oracle_map: candidate.oracle_map,
        proof_mode: candidate.proof_mode,
        fix_boundary: candidate.fix_boundary,
        pr_aperture: candidate.pr_aperture,
        evidence,
        fix_options: candidate.fix_options,
        test_targets: candidate.test_targets,
        do_not_touch: candidate.do_not_touch,
    }
}

fn compare_snapshots(before: Snapshot, after: Snapshot) -> Result<OutcomeReport, String> {
    let before_id = snapshot_id(&before);
    let after_id = snapshot_id(&after);
    let before_summary = OutcomeSnapshotSummary::from(&before);
    let after_summary = OutcomeSnapshotSummary::from(&after);
    let before_side = side_comparability(&before);
    let after_side = side_comparability(&after);
    use crate::analysis::movement::{regrouped_subjects, subject_base};
    let mut regrouped = regrouped_subjects(
        &before.summary.split_operation_subjects,
        after
            .cards
            .iter()
            .filter(|card| !is_manual_card(card))
            .map(|c| c.id.as_str()),
    );
    regrouped.extend(regrouped_subjects(
        &after.summary.split_operation_subjects,
        before
            .cards
            .iter()
            .filter(|card| !is_manual_card(card))
            .map(|c| c.id.as_str()),
    ));
    let before_cards = cards_by_identity(before.cards, "before")?;
    let after_cards = cards_by_identity(after.cards, "after")?;
    let ids = before_cards
        .keys()
        .chain(after_cards.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut summary = OutcomeSummary::default();
    let mut cards = OutcomeCards::default();
    for identity in ids {
        let before = before_cards.get(&identity);
        let after = after_cards.get(&identity);
        let split = (before.is_none() || after.is_none())
            && before
                .or(after)
                .is_some_and(|c| !is_manual_card(c) && regrouped.contains(subject_base(&c.id)));
        let (status, reason) = if split {
            ("unknown", "A whole-line card corresponds to separate operations. The change in grouping cannot establish movement.".to_string())
        } else {
            let status = outcome_status(before, after, &before_side, &after_side);
            (
                status,
                outcome_reason(status, before, after, &before_side, &after_side),
            )
        };
        let card = OutcomeCard {
            card_id: before
                .or(after)
                .map(|card| card.id.clone())
                .unwrap_or(identity),
            reason,
            before: before.map(OutcomeCardState::from),
            after: after.map(OutcomeCardState::from),
        };
        match status {
            "new" => {
                summary.new += 1;
                cards.new.push(card);
            }
            "resolved" => {
                summary.resolved += 1;
                cards.resolved.push(card);
            }
            "improved" => {
                summary.improved += 1;
                cards.improved.push(card);
            }
            "regressed" => {
                summary.regressed += 1;
                cards.regressed.push(card);
            }
            "unknown" => {
                summary.unknown += 1;
                cards.unknown.push(card);
            }
            _ => {
                summary.unchanged += 1;
                cards.unchanged.push(card);
            }
        }
    }
    let reviewer_delta = OutcomeReviewerDelta::from_outcome(&summary, &cards);
    Ok(OutcomeReport {
        schema_version: "0.1".to_string(),
        tool: "unsafe-review".to_string(),
        mode: "outcome".to_string(),
        before_id,
        after_id,
        trust_boundary: TRUST_BOUNDARY.to_string(),
        limitations: vec![
            "compares existing saved ReviewCard JSON snapshots and manual candidate JSON artifacts only".to_string(),
            "manual candidates remain source=manual advisory artifacts, not analyzer-discovered findings".to_string(),
            "does not rerun analysis or execute witness tools".to_string(),
            "does not claim Miri-clean status, site-execution evidence, calibrated precision/recall, or policy-ready status".to_string(),
            "does not make policy or blocking decisions".to_string(),
        ],
        before: before_summary,
        after: after_summary,
        summary,
        reviewer_delta,
        cards,
    })
}

fn cards_by_identity(
    cards: Vec<SnapshotCard>,
    label: &str,
) -> Result<BTreeMap<String, SnapshotCard>, String> {
    let mut by_id = BTreeMap::new();
    for card in cards {
        let key = card_identity_key(&card);
        if by_id.insert(key, card).is_some() {
            return Err(format!(
                "{label} snapshot contains duplicate card id/source identity"
            ));
        }
    }
    Ok(by_id)
}

fn card_identity_key(card: &SnapshotCard) -> String {
    format!("{}:{}", source_marker(card), card.id)
}

/// Comparability of one snapshot side for appearance/disappearance
/// verdicts. A capped scan or unresolved/rejected diff files mean the
/// snapshot may have missed cards, so absence proves nothing. Scope is a
/// closed vocabulary: only an absent scope (legacy snapshots, which keep
/// today's behavior) or the literal `"repo"` counts as repo-scoped; any
/// other value (including `"diff"`, typos, and future scopes) is not.
struct SideComparability {
    incomplete: Option<String>,
    repo_scoped: bool,
    evidence_limited: bool,
}

fn side_comparability(snapshot: &Snapshot) -> SideComparability {
    let mut reasons = Vec::new();
    reasons.extend(snapshot.summary.scan_limitations.description());
    if snapshot.summary.scan_capped == Some(true) {
        reasons.push("card cap".to_string());
    }
    if snapshot
        .unresolved_diff_files
        .as_ref()
        .is_some_and(|v| !v.is_empty())
    {
        reasons.push("unresolved diff files".to_string());
    }
    if snapshot
        .rejected_diff_files
        .as_ref()
        .is_some_and(|v| !v.is_empty())
    {
        reasons.push("rejected diff paths".to_string());
    }
    SideComparability {
        incomplete: (!reasons.is_empty()).then(|| reasons.join(", ")),
        evidence_limited: !snapshot.summary.scan_limitations.is_empty(),
        repo_scoped: matches!(snapshot.scope.as_deref(), None | Some("repo")),
    }
}

/// Closed vocabulary of class strings the comparator understands.
/// Anything else (typos, future classes, schema drift) is unknown,
/// never silently mapped to improved or regressed.
fn is_known_class(value: &str) -> bool {
    is_actionable_class(value)
        || matches!(
            value,
            "guarded_and_witnessed" | "baseline_known" | "suppressed" | "manual_candidate"
        )
}

fn obligation_keys(card: &SnapshotCard) -> Option<BTreeSet<&str>> {
    card.obligation_evidence.as_ref().map(|evidence| {
        evidence
            .iter()
            .map(|obligation| obligation.key.as_str())
            .collect()
    })
}

fn different_files(before: &SnapshotCard, after: &SnapshotCard) -> bool {
    !is_manual_card(before)
        && !is_manual_card(after)
        && matches!((&before.location, &after.location), (Some(a), Some(b)) if a.file != b.file)
}

fn outcome_status(
    before: Option<&SnapshotCard>,
    after: Option<&SnapshotCard>,
    before_side: &SideComparability,
    after_side: &SideComparability,
) -> &'static str {
    match (before, after) {
        // Appearance counts as new only when the base snapshot is a
        // complete repo-scope (or legacy unscoped) census: a narrowed base
        // may simply never have scanned the subject.
        (None, Some(_)) if before_side.incomplete.is_none() && before_side.repo_scoped => "new",
        (None, Some(_)) => "unknown",
        // Disappearance counts as resolved only when the after snapshot is
        // a complete repo-scope census: a narrowed, capped, or failed after
        // snapshot cannot confirm removal.
        (Some(_), None) if after_side.incomplete.is_none() && after_side.repo_scoped => "resolved",
        (Some(_), None) => "unknown",
        (Some(before), Some(after)) => {
            if !is_known_class(&before.class_name) || !is_known_class(&after.class_name) {
                return "unknown";
            }
            if let (Some(before_keys), Some(after_keys)) =
                (obligation_keys(before), obligation_keys(after))
                && before_keys != after_keys
            {
                return "unknown";
            }
            if different_files(before, after) {
                return "unknown";
            }
            let status = changed_status(before, after);
            // A file filter can remove a test while retaining the site.
            // A post-analysis card cap does not change evidence collection.
            if status != "unchanged"
                && (before_side.evidence_limited || after_side.evidence_limited)
            {
                return "unknown";
            }
            status
        }
        (None, None) => "unchanged",
    }
}

fn outcome_reason(
    status: &str,
    before: Option<&SnapshotCard>,
    after: Option<&SnapshotCard>,
    before_side: &SideComparability,
    after_side: &SideComparability,
) -> String {
    match (status, before, after) {
        ("new", None, Some(after)) if is_manual_card(after) => format!(
            "new manual candidate: appears in the after snapshot with source `{}` and manual_candidate=true; not analyzer-discovered",
            source_marker(after)
        ),
        ("new", None, Some(after)) => format!(
            "new card: appears in the after snapshot as `{}` with {} missing evidence item(s)",
            after.class_name,
            after.missing.len()
        ),
        ("unknown", None, Some(_)) if let Some(reason) = &before_side.incomplete => format!(
            "The before snapshot is incomplete ({reason}), so a head-only card cannot be reported as new."
        ),
        ("unknown", None, Some(_)) => "unknown: the before snapshot did not scan at repo scope, so a head-only card cannot be reported as new".to_string(),
        ("resolved", Some(before), None) if is_manual_card(before) => format!(
            "resolved manual candidate: source `{}` manual_candidate=true was present in the before snapshot and is absent from the after snapshot",
            source_marker(before)
        ),
        ("resolved", Some(before), None) => format!(
            "resolved card: was present in the before snapshot as `{}` and is absent from the after snapshot",
            before.class_name
        ),
        ("unknown", Some(_), None) if let Some(reason) = &after_side.incomplete => format!(
            "The after snapshot is incomplete ({reason}), so an absent card cannot be reported as resolved."
        ),
        ("unknown", Some(_), None) => "unknown: the after snapshot did not scan at repo scope, so an absent card cannot be reported as resolved".to_string(),
        ("unknown", Some(before), Some(after)) => {
            if !is_known_class(&before.class_name) || !is_known_class(&after.class_name) {
                format!(
                    "unknown: unrecognized class string `{}` vs `{}`; no verdict without a known class vocabulary",
                    before.class_name, after.class_name
                )
            } else if different_files(before, after) {
                "The counted ID refers to different source files, so movement is unknown.".to_string()
            } else if before_side.evidence_limited || after_side.evidence_limited {
                "A limited scan may have changed which evidence was collected, so movement is unknown.".to_string()
            } else {
                "unknown: obligation sets differ between before and after; equal missing counts do not establish evidence identity".to_string()
            }
        }
        ("improved" | "regressed", Some(before), Some(after)) => {
            changed_reason(status, before, after)
        }
        ("unchanged", Some(before), Some(after)) => changed_reason(status, before, after),
        _ => "snapshot membership did not match an expected outcome case".to_string(),
    }
}

fn changed_reason(status: &str, before: &SnapshotCard, after: &SnapshotCard) -> String {
    let mut reasons = Vec::new();
    if before.class_name != after.class_name {
        reasons.push(format!(
            "class changed from `{}` to `{}`",
            before.class_name, after.class_name
        ));
    }
    if source_marker(before) != source_marker(after) {
        reasons.push(format!(
            "source marker changed from `{}` to `{}`",
            source_marker(before),
            source_marker(after)
        ));
    }
    if before.manual_candidate_marker() != after.manual_candidate_marker() {
        reasons.push(format!(
            "manual candidate marker changed from `{}` to `{}`",
            before.manual_candidate_marker(),
            after.manual_candidate_marker()
        ));
    }
    if before.analyzer_discovered_marker() != after.analyzer_discovered_marker() {
        reasons.push(format!(
            "analyzer-discovered marker changed from `{}` to `{}`",
            before.analyzer_discovered_marker(),
            after.analyzer_discovered_marker()
        ));
    }
    let before_missing = before.missing.len();
    let after_missing = after.missing.len();
    if before_missing != after_missing {
        reasons.push(format!(
            "missing evidence count changed from {before_missing} to {after_missing}"
        ));
    }
    let before_witness = witness::witness_state(before);
    let after_witness = witness::witness_state(after);
    if before_witness.label != after_witness.label {
        reasons.push(format!(
            "witness receipt strength changed from `{}` to `{}`",
            before_witness.label, after_witness.label
        ));
    }
    if before.evidence_count != after.evidence_count {
        reasons.push(format!(
            "manual external evidence count changed from {} to {}",
            before.evidence_count.unwrap_or(0),
            after.evidence_count.unwrap_or(0)
        ));
    }
    if before.proof_path != after.proof_path {
        reasons.push(format!(
            "proof path changed from `{}` to `{}`",
            proof_path_label(before),
            proof_path_label(after)
        ));
    }
    if manual_handoff_changed(before, after) {
        reasons.push("manual handoff guidance changed".to_string());
    }
    if reasons.is_empty() {
        if is_manual_card(before) || is_manual_card(after) {
            reasons.push(
                "manual source marker and advisory candidate state are unchanged".to_string(),
            );
        } else {
            reasons.push("class and missing evidence count are unchanged".to_string());
        }
    }
    format!("{status}: {}", reasons.join("; "))
}

fn changed_status(before: &SnapshotCard, after: &SnapshotCard) -> &'static str {
    let before_actionable = is_actionable_class(&before.class_name);
    let after_actionable = is_actionable_class(&after.class_name);
    if before_actionable && !after_actionable {
        return "improved";
    }
    if !before_actionable && after_actionable {
        return "regressed";
    }
    let before_missing = before.missing.len();
    let after_missing = after.missing.len();
    if after_missing < before_missing {
        "improved"
    } else if after_missing > before_missing {
        "regressed"
    } else if after.evidence_count.unwrap_or(0) > before.evidence_count.unwrap_or(0) {
        "improved"
    } else if after.evidence_count.unwrap_or(0) < before.evidence_count.unwrap_or(0) {
        "regressed"
    } else if witness::witness_state(after).rank > witness::witness_state(before).rank {
        "improved"
    } else if witness::witness_state(after).rank < witness::witness_state(before).rank {
        "regressed"
    } else if let (Some(before_rank), Some(after_rank)) =
        (proof_path_rank(before), proof_path_rank(after))
    {
        if after_rank > before_rank {
            "improved"
        } else if after_rank < before_rank {
            "regressed"
        } else {
            "unchanged"
        }
    } else {
        "unchanged"
    }
}

fn proof_path_rank(card: &SnapshotCard) -> Option<u8> {
    match card.proof_path.as_deref()?.trim() {
        "human_review_only" | "human-review-only" => Some(0),
        "source_route_only" | "source-route-only" => Some(1),
        "helper_gated" | "helper-gated" => Some(2),
        "mutation_miri_model" | "mutation-plus-miri" => Some(3),
        "observable_red_green" | "observable-red-green" => Some(4),
        _ => None,
    }
}

fn proof_path_label(card: &SnapshotCard) -> &str {
    card.proof_path.as_deref().unwrap_or("unknown")
}

fn is_manual_card(card: &SnapshotCard) -> bool {
    card.manual_candidate_marker()
        || source_marker(card) == "manual"
        || card.class_name == "manual_candidate"
}

fn source_marker(card: &SnapshotCard) -> &str {
    if card.manual_candidate_marker() {
        "manual"
    } else {
        card.source.as_deref().unwrap_or("analyzer")
    }
}

fn is_actionable_class(value: &str) -> bool {
    matches!(
        value,
        "guarded_unwitnessed"
            | "contract_missing"
            | "guard_missing"
            | "reachable_unwitnessed"
            | "unsafe_unreached"
            | "witness_mismatch"
            | "requires_loom"
            | "requires_sanitizer"
            | "requires_kani_or_crux"
            | "miri_unsupported"
            | "static_unknown"
    )
}

fn snapshot_id(snapshot: &Snapshot) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    feed_hash(&mut hash, &snapshot.schema_version);
    feed_hash(&mut hash, &snapshot.summary.cards.to_string());
    feed_hash(
        &mut hash,
        &snapshot.summary.open_actionable_gaps.to_string(),
    );
    // Verdict-relevant comparability inputs participate in the fingerprint
    // so distinct comparison inputs cannot share an ID. Each feed is
    // conditional so legacy snapshots without the new fields hash exactly
    // as before. List feeds carry a label so adjacent lists cannot merge
    // across their boundary (["a"],["b"] must differ from ["a","b"],[]).
    if let Some(scope) = &snapshot.scope {
        feed_hash(&mut hash, scope);
    }
    if snapshot.summary.scan_capped == Some(true) {
        feed_hash(&mut hash, "scan_capped");
    }
    for (group, subjects) in &snapshot.summary.split_operation_subjects {
        feed_hash(&mut hash, "split_operation");
        feed_hash(&mut hash, group);
        for member in subjects {
            feed_hash(&mut hash, member);
        }
    }
    let limits = snapshot.summary.scan_limitations;
    if !limits.is_empty() {
        feed_hash(&mut hash, "scan_limitations");
        feed_hash(&mut hash, &limits.filtered.to_string());
        feed_hash(&mut hash, &limits.omitted_files.to_string());
        feed_hash(&mut hash, &limits.parse_error_files.to_string());
        if limits.unverified_baseline_files > 0 {
            feed_hash(&mut hash, "unverified_baseline_files");
            feed_hash(&mut hash, &limits.unverified_baseline_files.to_string());
        }
        feed_hash(&mut hash, &limits.incomplete.to_string());
    }
    if let Some(files) = &snapshot.unresolved_diff_files {
        feed_hash(&mut hash, "unresolved_diff_files");
        for file in files {
            feed_hash(&mut hash, file);
        }
    }
    if let Some(files) = &snapshot.rejected_diff_files {
        feed_hash(&mut hash, "rejected_diff_files");
        for file in files {
            feed_hash(&mut hash, file);
        }
    }
    let mut cards = snapshot.cards.iter().collect::<Vec<_>>();
    cards.sort_by(|left, right| left.id.cmp(&right.id));
    for card in cards {
        feed_hash(&mut hash, &card.id);
        feed_hash(&mut hash, source_marker(card));
        feed_hash(&mut hash, &card.manual_candidate_marker().to_string());
        feed_hash(&mut hash, &card.analyzer_discovered_marker().to_string());
        feed_hash(&mut hash, &card.class_name);
        feed_hash(&mut hash, card.title.as_deref().unwrap_or(""));
        if let Some(location) = &card.location {
            feed_hash(&mut hash, &location.file);
            feed_hash(&mut hash, &location.line.to_string());
        }
        feed_hash(&mut hash, card.operation.as_deref().unwrap_or(""));
        feed_hash(&mut hash, card.operation_family.as_deref().unwrap_or(""));
        feed_hash(&mut hash, card.proof_path.as_deref().unwrap_or(""));
        feed_hash(&mut hash, &card.priority);
        feed_hash(&mut hash, &card.witness);
        feed_hash(
            &mut hash,
            &card
                .evidence_count
                .map(|count| count.to_string())
                .unwrap_or_default(),
        );
        feed_hash(&mut hash, card.next_action.as_deref().unwrap_or(""));
        feed_hash(&mut hash, card.trust_boundary.as_deref().unwrap_or(""));
        feed_hash(&mut hash, card.safe_caller.as_deref().unwrap_or(""));
        feed_hash(&mut hash, card.invariant.as_deref().unwrap_or(""));
        if let Some(oracle_map) = &card.oracle_map {
            feed_hash(&mut hash, &oracle_map.rust_seam);
            feed_hash(&mut hash, &oracle_map.oracle_language);
            feed_hash(&mut hash, &oracle_map.oracle_path.display().to_string());
            feed_hash(&mut hash, &oracle_map.oracle_kind);
            feed_hash(&mut hash, &oracle_map.coverage_confidence);
            feed_hash(&mut hash, &oracle_map.limitation);
        }
        if let Some(proof_mode) = &card.proof_mode {
            feed_hash(&mut hash, &proof_mode.kind);
            feed_hash(&mut hash, &proof_mode.system_bun_expected);
            feed_hash(&mut hash, &proof_mode.mutation_required.to_string());
            feed_hash(&mut hash, &proof_mode.miri_required.to_string());
        }
        feed_hash(&mut hash, card.fix_boundary.as_deref().unwrap_or(""));
        feed_hash(&mut hash, card.pr_aperture.as_deref().unwrap_or(""));
        for evidence in &card.evidence {
            feed_hash(&mut hash, &evidence.kind);
            feed_hash(&mut hash, evidence.path.as_deref().unwrap_or(""));
            feed_hash(&mut hash, evidence.summary.as_deref().unwrap_or(""));
            feed_hash(&mut hash, evidence.command.as_deref().unwrap_or(""));
            feed_hash(&mut hash, evidence.limitation.as_deref().unwrap_or(""));
        }
        for fix_option in &card.fix_options {
            feed_hash(&mut hash, fix_option);
        }
        for test_target in &card.test_targets {
            feed_hash(&mut hash, test_target);
        }
        for do_not_touch in &card.do_not_touch {
            feed_hash(&mut hash, do_not_touch);
        }
        for missing in &card.missing {
            feed_hash(&mut hash, missing);
        }
        if let Some(obligations) = &card.obligation_evidence {
            // Presence marker: an absent array (legacy, guard skipped) and
            // a present-but-empty array (guard armed) are different inputs.
            feed_hash(&mut hash, "obligation_evidence");
            for obligation in obligations {
                feed_hash(&mut hash, &obligation.key);
            }
        }
    }
    format!("snapshot-{hash:016x}")
}

fn feed_hash(hash: &mut u64, text: &str) {
    for byte in text.bytes().chain([0]) {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

impl OutcomeCards {
    fn is_empty(&self) -> bool {
        self.new.is_empty()
            && self.resolved.is_empty()
            && self.improved.is_empty()
            && self.regressed.is_empty()
            && self.unknown.is_empty()
            && self.unchanged.is_empty()
    }

    fn groups(&self) -> [(&'static str, &[OutcomeCard]); 6] {
        [
            ("new", &self.new),
            ("resolved", &self.resolved),
            ("improved", &self.improved),
            ("regressed", &self.regressed),
            ("unknown", &self.unknown),
            ("unchanged", &self.unchanged),
        ]
    }
}

impl OutcomeReviewerDelta {
    fn from_outcome(summary: &OutcomeSummary, cards: &OutcomeCards) -> Self {
        let mut delta = Self {
            new_cards: summary.new,
            resolved_cards: summary.resolved,
            improved_cards: summary.improved,
            regressed_cards: summary.regressed,
            unchanged_cards: summary.unchanged,
            unknown_cards: summary.unknown,
            receipt_movement: receipt_movement(cards),
            movement_reasons: movement_reasons(cards),
            top_remaining_gaps: top_remaining_gaps(cards),
        };
        delta.top_remaining_gaps.truncate(5);
        delta
    }
}

fn movement_reasons(cards: &OutcomeCards) -> Vec<OutcomeMovementReason> {
    let mut reasons = Vec::new();
    for (status, cards) in [
        ("new", cards.new.as_slice()),
        ("regressed", cards.regressed.as_slice()),
        ("improved", cards.improved.as_slice()),
        ("resolved", cards.resolved.as_slice()),
        ("unknown", cards.unknown.as_slice()),
    ] {
        for card in cards {
            if reasons.len() == MAX_REVIEWER_MOVEMENT_REASONS {
                return reasons;
            }
            reasons.push(OutcomeMovementReason {
                status: status.to_string(),
                card_id: card.card_id.clone(),
                reason: card.reason.clone(),
            });
        }
    }
    reasons
}

fn receipt_movement(cards: &OutcomeCards) -> OutcomeReceiptMovement {
    let mut movement = OutcomeReceiptMovement::default();
    for card in cards
        .improved
        .iter()
        .chain(cards.regressed.iter())
        .chain(cards.unchanged.iter())
    {
        let Some(before) = card.before.as_ref() else {
            continue;
        };
        let Some(after) = card.after.as_ref() else {
            continue;
        };
        let before_rank = witness::witness_rank(&before.witness);
        let after_rank = witness::witness_rank(&after.witness);
        if after_rank > before_rank {
            movement.improved += 1;
        } else if after_rank < before_rank {
            movement.regressed += 1;
        }
    }
    movement
}

fn top_remaining_gaps(cards: &OutcomeCards) -> Vec<OutcomeRemainingGap> {
    let mut gaps = cards
        .new
        .iter()
        .chain(cards.improved.iter())
        .chain(cards.regressed.iter())
        .chain(cards.unchanged.iter())
        // Unknown cards stay on the remaining-work list: the comparator
        // could not determine their status, so the work is still open. The
        // after leg carries the current evidence; a head-absent card falls
        // back to its before leg since removal is unconfirmed.
        .chain(cards.unknown.iter())
        .filter_map(|card| {
            let state = card.after.as_ref().or(card.before.as_ref())?;
            if !is_actionable_class(&state.class_name) {
                return None;
            }
            Some(OutcomeRemainingGap {
                card_id: card.card_id.clone(),
                class_name: state.class_name.clone(),
                priority: state.priority.clone(),
                operation_family: state.operation_family.clone(),
                proof_path: state.proof_path.clone(),
                missing_count: state.missing_count,
                next_action: state.next_action.clone(),
            })
        })
        .collect::<Vec<_>>();
    gaps.sort_by(|left, right| {
        priority_rank(&left.priority)
            .cmp(&priority_rank(&right.priority))
            .then_with(|| right.missing_count.cmp(&left.missing_count))
            .then_with(|| left.card_id.cmp(&right.card_id))
    });
    gaps
}

fn priority_rank(value: &str) -> u8 {
    match value {
        "high" => 0,
        "medium" => 1,
        "low" => 2,
        _ => 3,
    }
}

impl From<&Snapshot> for OutcomeSnapshotSummary {
    fn from(snapshot: &Snapshot) -> Self {
        Self {
            schema_version: snapshot.schema_version.clone(),
            source: snapshot.source.clone(),
            cards: snapshot.summary.cards,
            open_actionable_gaps: snapshot.summary.open_actionable_gaps,
        }
    }
}

impl From<&SnapshotCard> for OutcomeCardState {
    fn from(card: &SnapshotCard) -> Self {
        let is_manual = is_manual_card(card);
        Self {
            class_name: card.class_name.clone(),
            source: (is_manual || card.source.is_some()).then(|| source_marker(card).to_string()),
            manual_candidate: (is_manual || card.manual_candidate.is_some())
                .then(|| card.manual_candidate_marker()),
            analyzer_discovered: (is_manual || card.analyzer_discovered.is_some())
                .then(|| card.analyzer_discovered_marker()),
            title: card.title.clone(),
            location: card.location.as_ref().map(OutcomeLocation::from),
            operation: card.operation.clone(),
            operation_family: card.operation_family.clone(),
            proof_path: card.proof_path.clone(),
            priority: card.priority.clone(),
            missing_count: card.missing.len(),
            witness: witness::witness_state(card).label,
            evidence_count: card.evidence_count,
            safe_caller: card.safe_caller.clone(),
            invariant: card.invariant.clone(),
            oracle_map: card.oracle_map.clone(),
            proof_mode: card.proof_mode.clone(),
            fix_boundary: card.fix_boundary.clone(),
            pr_aperture: card.pr_aperture.clone(),
            evidence: card.evidence.clone(),
            fix_options: card.fix_options.clone(),
            test_targets: card.test_targets.clone(),
            do_not_touch: card.do_not_touch.clone(),
            next_action: card.next_action.clone(),
            missing: card.missing.clone(),
            trust_boundary: card.trust_boundary.clone(),
        }
    }
}

impl From<&ManualCandidateEvidence> for OutcomeManualCandidateEvidence {
    fn from(evidence: &ManualCandidateEvidence) -> Self {
        Self {
            kind: evidence.kind.clone(),
            path: evidence
                .path
                .as_ref()
                .map(|path| path.display().to_string()),
            summary: evidence.summary.clone(),
            command: evidence.command.clone(),
            limitation: evidence.limitation.clone(),
        }
    }
}

impl From<&SnapshotLocation> for OutcomeLocation {
    fn from(location: &SnapshotLocation) -> Self {
        Self {
            file: location.file.clone(),
            line: location.line,
        }
    }
}

impl SnapshotCard {
    fn manual_candidate_marker(&self) -> bool {
        self.manual_candidate.unwrap_or(false)
    }

    fn analyzer_discovered_marker(&self) -> bool {
        self.analyzer_discovered
            .unwrap_or_else(|| !is_manual_card(self))
    }
}

fn manual_handoff_changed(before: &SnapshotCard, after: &SnapshotCard) -> bool {
    if !is_manual_card(before) && !is_manual_card(after) {
        return false;
    }
    before.safe_caller != after.safe_caller
        || before.invariant != after.invariant
        || before.oracle_map != after.oracle_map
        || before.proof_mode != after.proof_mode
        || before.fix_boundary != after.fix_boundary
        || before.pr_aperture != after.pr_aperture
        || before.evidence != after.evidence
        || before.fix_options != after.fix_options
        || before.test_targets != after.test_targets
        || before.do_not_touch != after.do_not_touch
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_json_reports_new_resolved_improved_regressed_and_unchanged() -> Result<(), String> {
        let before = snapshot_json(&[
            card("UR-a-c1", "guard_missing", "high", &["guard", "witness"]),
            card("UR-b-c1", "guard_missing", "high", &["guard"]),
            card("UR-c-c1", "guarded_and_witnessed", "low", &[]),
            card("UR-d-c1", "guard_missing", "high", &["guard"]),
        ]);
        let after = snapshot_json(&[
            card("UR-a-c1", "guard_missing", "high", &["guard"]),
            card("UR-c-c1", "guard_missing", "high", &["guard"]),
            card("UR-d-c1", "guard_missing", "high", &["guard"]),
            card("UR-e-c1", "contract_missing", "high", &["contract"]),
        ]);

        let report = compare_json(&before, &after)?;

        assert_eq!(report.schema_version, "0.1");
        assert_eq!(report.mode, "outcome");
        assert_eq!(report.summary.new, 1);
        assert_eq!(report.summary.resolved, 1);
        assert_eq!(report.summary.improved, 1);
        assert_eq!(report.summary.regressed, 1);
        assert_eq!(report.summary.unchanged, 1);
        assert_eq!(report.reviewer_delta.new_cards, 1);
        assert_eq!(report.reviewer_delta.resolved_cards, 1);
        assert_eq!(report.reviewer_delta.improved_cards, 1);
        assert_eq!(report.reviewer_delta.regressed_cards, 1);
        assert_eq!(report.reviewer_delta.unchanged_cards, 1);
        assert_eq!(report.reviewer_delta.movement_reasons.len(), 4);
        assert_eq!(report.reviewer_delta.movement_reasons[0].status, "new");
        assert_eq!(report.reviewer_delta.movement_reasons[0].card_id, "UR-e-c1");
        assert!(
            report.reviewer_delta.movement_reasons[0]
                .reason
                .contains("new card: appears in the after snapshot")
        );
        assert_eq!(
            report.reviewer_delta.movement_reasons[1].status,
            "regressed"
        );
        assert_eq!(report.reviewer_delta.movement_reasons[2].status, "improved");
        assert_eq!(report.reviewer_delta.movement_reasons[3].status, "resolved");
        assert_eq!(report.reviewer_delta.top_remaining_gaps.len(), 4);
        assert_eq!(report.reviewer_delta.top_remaining_gaps[0].priority, "high");
        assert!(report.before_id.starts_with("snapshot-"));
        assert!(report.after_id.starts_with("snapshot-"));
        assert_eq!(report.cards.new.len(), 1);
        assert_eq!(report.cards.resolved.len(), 1);
        assert_eq!(report.cards.improved.len(), 1);
        assert_eq!(report.cards.regressed.len(), 1);
        assert_eq!(report.cards.unchanged.len(), 1);
        assert!(report.cards.new[0].reason.starts_with("new card:"));
        assert!(
            report.cards.resolved[0]
                .reason
                .starts_with("resolved card:")
        );
        assert!(
            report.cards.improved[0]
                .reason
                .contains("missing evidence count changed from 2 to 1")
        );
        assert!(
            report.cards.regressed[0]
                .reason
                .contains("class changed from `guarded_and_witnessed` to `guard_missing`")
        );
        assert!(
            report
                .trust_boundary
                .contains("compares existing ReviewCard snapshots")
        );
        Ok(())
    }

    fn scoped_snapshot_json(cards: &[String], scope: &str, scan_capped: bool) -> String {
        format!(
            r#"{{
  "schema_version": "0.1",
  "scope": "{scope}",
  "summary": {{
    "cards": {},
    "open_actionable_gaps": {},
    "scan_capped": {scan_capped}
  }},
  "cards": [
    {}
  ]
}}"#,
            cards.len(),
            cards.len(),
            cards.join(",\n    ")
        )
    }

    fn scoped_snapshot_with_files_json(
        cards: &[String],
        scope: &str,
        scan_capped: bool,
        unresolved: &[&str],
        rejected: &[&str],
    ) -> String {
        let files = |items: &[&str]| {
            items
                .iter()
                .map(|item| format!(r#""{item}""#))
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!(
            r#"{{
  "schema_version": "0.1",
  "scope": "{scope}",
  "summary": {{
    "cards": {},
    "open_actionable_gaps": {},
    "scan_capped": {scan_capped}
  }},
  "unresolved_diff_files": [{}],
  "rejected_diff_files": [{}],
  "cards": [
    {}
  ]
}}"#,
            cards.len(),
            cards.len(),
            files(unresolved),
            files(rejected),
            cards.join(",\n    ")
        )
    }

    fn card_with_obligations(
        id: &str,
        class_name: &str,
        priority: &str,
        missing: &[&str],
        obligations: &[&str],
    ) -> String {
        let missing = missing
            .iter()
            .map(|item| format!(r#""{item}""#))
            .collect::<Vec<_>>()
            .join(", ");
        let obligations = obligations
            .iter()
            .map(|key| format!(r#"{{"key": "{key}"}}"#))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            r#"{{
      "id": "{id}",
      "class": "{class_name}",
      "operation": "unsafe {{ ptr.cast::<Header>().read() }}",
      "operation_family": "raw_pointer_read",
      "priority": "{priority}",
      "witness": "",
      "next_action": "Add or expose a safety contract, guard, test, or witness for raw_pointer_read.",
      "missing": [{missing}],
      "obligation_evidence": [{obligations}]
    }}"#
        )
    }

    fn assert_reconciled(report: &OutcomeReport) -> Result<(), String> {
        let summary = &report.summary;
        let counted = summary.new
            + summary.resolved
            + summary.improved
            + summary.regressed
            + summary.unknown
            + summary.unchanged;
        let listed = report.cards.new.len()
            + report.cards.resolved.len()
            + report.cards.improved.len()
            + report.cards.regressed.len()
            + report.cards.unknown.len()
            + report.cards.unchanged.len();
        if counted != listed {
            return Err(format!(
                "summary buckets ({counted}) must reconcile with per-card entries ({listed})"
            ));
        }
        if summary.unknown != report.cards.unknown.len()
            || summary.new != report.cards.new.len()
            || summary.resolved != report.cards.resolved.len()
            || summary.improved != report.cards.improved.len()
            || summary.regressed != report.cards.regressed.len()
            || summary.unchanged != report.cards.unchanged.len()
        {
            return Err("each bucket count must match its card list".to_string());
        }
        Ok(())
    }

    #[test]
    fn removed_operation_resolves_only_under_complete_repo_after() -> Result<(), String> {
        // Genuinely removed operation under a complete repo-scope after
        // snapshot: the classic comparable resolved verdict.
        let before = scoped_snapshot_json(
            &[card("UR-gone-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let after = scoped_snapshot_json(&[], "repo", false);
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.resolved, 1);
        assert_eq!(report.summary.unknown, 0);
        assert_eq!(report.cards.resolved.len(), 1);
        assert_eq!(report.cards.resolved[0].card_id, "UR-gone-c1");
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn capped_after_snapshot_never_reports_resolved() -> Result<(), String> {
        // The after scan hit its card cap: absence proves nothing.
        let before = scoped_snapshot_json(
            &[card("UR-gone-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let after = scoped_snapshot_json(&[], "repo", true);
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.resolved, 0);
        assert_eq!(report.summary.unknown, 1);
        assert_eq!(report.cards.unknown.len(), 1);
        assert!(report.cards.unknown[0].reason.contains("incomplete"));
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn narrowed_after_snapshot_never_reports_resolved() -> Result<(), String> {
        // A diff-scoped after snapshot cannot confirm removal: the subject
        // may simply live outside the scanned scope.
        let before = scoped_snapshot_json(
            &[card("UR-gone-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let after = scoped_snapshot_json(&[], "diff", false);
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.resolved, 0);
        assert_eq!(report.summary.unknown, 1);
        assert!(report.cards.unknown[0].reason.contains("repo scope"));
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn narrowed_base_snapshot_never_reports_new() -> Result<(), String> {
        // A diff-scoped base snapshot cannot confirm novelty either.
        let before = scoped_snapshot_json(&[], "diff", false);
        let after = scoped_snapshot_json(
            &[card("UR-new-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.new, 0);
        assert_eq!(report.summary.unknown, 1);
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn adverse_receipt_keeps_work_open_with_evidence_movement() -> Result<(), String> {
        // A confirmed-witness receipt added to an open card: the evidence
        // moves while the work stays open and actionable.
        let before = scoped_snapshot_json(
            &[card(
                "UR-w-c1",
                "guarded_unwitnessed",
                "medium",
                &["witness"],
            )],
            "repo",
            false,
        );
        let after = scoped_snapshot_json(
            &[card_with_witness(
                "UR-w-c1",
                "guarded_unwitnessed",
                "medium",
                &[],
                "Imported miri receipt with `ran` strength: confirmed run observed failure",
            )],
            "repo",
            false,
        );
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.improved, 1);
        assert_eq!(report.summary.resolved, 0);
        assert_eq!(report.summary.unknown, 0);
        let improved = &report.cards.improved[0];
        assert_eq!(improved.card_id, "UR-w-c1");
        let after_state = improved.after.as_ref().ok_or("after state missing")?;
        assert_eq!(after_state.class_name, "guarded_unwitnessed");
        assert!(
            report
                .reviewer_delta
                .top_remaining_gaps
                .iter()
                .any(|gap| gap.card_id == "UR-w-c1"),
            "adverse observation must keep the card in remaining work"
        );
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn equal_missing_counts_with_different_obligations_are_unknown() -> Result<(), String> {
        // Same count, different obligation keys: not evidence-identical.
        let before = scoped_snapshot_json(
            &[card_with_obligations(
                "UR-o-c1",
                "guarded_unwitnessed",
                "high",
                &["guard"],
                &["alignment", "bounds"],
            )],
            "repo",
            false,
        );
        let after = scoped_snapshot_json(
            &[card_with_obligations(
                "UR-o-c1",
                "guarded_unwitnessed",
                "high",
                &["guard"],
                &["alignment", "capacity"],
            )],
            "repo",
            false,
        );
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.improved, 0);
        assert_eq!(report.summary.unchanged, 0);
        assert_eq!(report.summary.unknown, 1);
        assert!(
            report.cards.unknown[0]
                .reason
                .contains("obligation sets differ"),
            "unexpected reason: {}",
            report.cards.unknown[0].reason
        );
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn unknown_class_maps_to_unknown_not_improved() -> Result<(), String> {
        // An unrecognized class string must never read as improvement.
        let before = scoped_snapshot_json(
            &[card("UR-u-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let after = scoped_snapshot_json(
            &[card("UR-u-c1", "not_a_real_class", "high", &["guard"])],
            "repo",
            false,
        );
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.improved, 0);
        assert_eq!(report.summary.unknown, 1);
        assert!(
            report.cards.unknown[0]
                .reason
                .contains("unrecognized class"),
            "unexpected reason: {}",
            report.cards.unknown[0].reason
        );
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn renamed_owner_splits_to_introduced_and_resolved() -> Result<(), String> {
        // Same operation text under a different owner is a different
        // counted identity: introduced plus resolved, never collapsed.
        let before = scoped_snapshot_json(
            &[card("UR-old-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let after = scoped_snapshot_json(
            &[card("UR-new-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.new, 1);
        assert_eq!(report.summary.resolved, 1);
        assert_eq!(report.summary.unknown, 0);
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn legacy_snapshots_without_comparability_fields_keep_old_verdicts() -> Result<(), String> {
        // No scope/scan_capped fields: the pre-contract behavior applies.
        let before = snapshot_json(&[card("UR-gone-c1", "guard_missing", "high", &["guard"])]);
        let after = snapshot_json(&[]);
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.resolved, 1);
        assert_eq!(report.summary.unknown, 0);
        let before_new = snapshot_json(&[]);
        let after_new = snapshot_json(&[card("UR-new-c1", "guard_missing", "high", &["guard"])]);
        let report = compare_json(&before_new, &after_new)?;
        assert_eq!(report.summary.new, 1);
        assert_eq!(report.summary.unknown, 0);
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn mixed_version_obligation_absence_keeps_old_verdict() -> Result<(), String> {
        // A legacy before snapshot without obligation_evidence compared
        // against a current after snapshot: the legacy side carries no
        // obligation identity to drift from, so the drift guard does not
        // fire and the missing-count comparison applies as before.
        let before = scoped_snapshot_json(
            &[card("UR-m-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let after = scoped_snapshot_json(
            &[card_with_obligations(
                "UR-m-c1",
                "guard_missing",
                "high",
                &["guard"],
                &["alignment"],
            )],
            "repo",
            false,
        );
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.unknown, 0);
        assert_eq!(report.summary.unchanged, 1);
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn unrecognized_scope_value_is_not_repo_scoped() -> Result<(), String> {
        // Fail closed on unknown scope vocabulary: only an absent scope
        // (legacy) or the literal "repo" counts as a repo census.
        let before = scoped_snapshot_json(
            &[card("UR-s-c1", "guard_missing", "high", &["guard"])],
            "workspace",
            false,
        );
        let after = scoped_snapshot_json(&[], "workspace", false);
        let report = compare_json(&before, &after)?;
        assert_eq!(report.summary.resolved, 0);
        assert_eq!(report.summary.unknown, 1);
        assert!(report.cards.unknown[0].reason.contains("repo scope"));
        let before_empty = scoped_snapshot_json(&[], "workspace", false);
        let after_full = scoped_snapshot_json(
            &[card("UR-s-c1", "guard_missing", "high", &["guard"])],
            "workspace",
            false,
        );
        let report = compare_json(&before_empty, &after_full)?;
        assert_eq!(report.summary.new, 0);
        assert_eq!(report.summary.unknown, 1);
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn snapshot_ids_distinguish_comparability_inputs() -> Result<(), String> {
        // Same cards, different scope: different comparison inputs must
        // not share a fingerprint.
        let before = scoped_snapshot_json(
            &[card("UR-i-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let after_repo = scoped_snapshot_json(&[], "repo", false);
        let after_diff = scoped_snapshot_json(&[], "diff", false);
        let repo_report = compare_json(&before, &after_repo)?;
        let diff_report = compare_json(&before, &after_diff)?;
        assert_eq!(repo_report.summary.resolved, 1);
        assert_eq!(diff_report.summary.unknown, 1);
        assert_eq!(repo_report.before_id, diff_report.before_id);
        assert_ne!(repo_report.after_id, diff_report.after_id);
        // Legacy-shaped snapshots hash as before: no new fields, no new feeds.
        let legacy_before = snapshot_json(&[card("UR-i-c1", "guard_missing", "high", &["guard"])]);
        let legacy_after = snapshot_json(&[]);
        let legacy_report = compare_json(&legacy_before, &legacy_after)?;
        assert_eq!(legacy_report.summary.resolved, 1);
        assert_reconciled(&repo_report)?;
        assert_reconciled(&diff_report)?;
        assert_reconciled(&legacy_report)?;
        Ok(())
    }

    #[test]
    fn snapshot_ids_distinguish_file_list_boundaries() -> Result<(), String> {
        // Unlabelled consecutive feeds would merge ["a"],["b"] with
        // ["a","b"],[]; the list labels keep the boundary visible.
        let before = scoped_snapshot_json(
            &[card("UR-f-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let split = scoped_snapshot_with_files_json(&[], "repo", false, &["a"], &["b"]);
        let merged = scoped_snapshot_with_files_json(&[], "repo", false, &["a", "b"], &[]);
        let split_report = compare_json(&before, &split)?;
        let merged_report = compare_json(&before, &merged)?;
        // Both afters are incomplete, so both read unknown; the inputs
        // must still fingerprint distinctly.
        assert_eq!(split_report.summary.unknown, 1);
        assert_eq!(merged_report.summary.unknown, 1);
        assert_ne!(split_report.after_id, merged_report.after_id);
        assert_reconciled(&split_report)?;
        assert_reconciled(&merged_report)?;
        Ok(())
    }

    #[test]
    fn snapshot_ids_distinguish_absent_and_empty_obligation_evidence() -> Result<(), String> {
        // Absent (legacy, guard skipped) and present-but-empty (guard
        // armed) are different inputs even when the verdict coincides.
        let before_absent = scoped_snapshot_json(
            &[card("UR-p-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let before_empty = scoped_snapshot_json(
            &[card_with_obligations(
                "UR-p-c1",
                "guard_missing",
                "high",
                &["guard"],
                &[],
            )],
            "repo",
            false,
        );
        let after = scoped_snapshot_json(&[], "repo", false);
        let absent_report = compare_json(&before_absent, &after)?;
        let empty_report = compare_json(&before_empty, &after)?;
        assert_eq!(absent_report.summary.resolved, 1);
        assert_eq!(empty_report.summary.resolved, 1);
        assert_ne!(absent_report.before_id, empty_report.before_id);
        assert_eq!(absent_report.after_id, empty_report.after_id);
        assert_reconciled(&absent_report)?;
        assert_reconciled(&empty_report)?;
        Ok(())
    }

    #[test]
    fn unknown_cards_stay_in_remaining_work() -> Result<(), String> {
        // Head-only unknown (narrowed before): the after leg is actionable
        // remaining work. Base-only unknown (capped after): removal is
        // unconfirmed, so the before leg stays on the list.
        let narrowed_before = scoped_snapshot_json(&[], "diff", false);
        let narrowed_after = scoped_snapshot_json(
            &[card("UR-u-c1", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let report = compare_json(&narrowed_before, &narrowed_after)?;
        assert_eq!(report.summary.unknown, 1);
        assert!(
            report
                .reviewer_delta
                .top_remaining_gaps
                .iter()
                .any(|gap| gap.card_id == "UR-u-c1"),
            "head-only unknown card must stay in remaining work"
        );
        let capped_before = scoped_snapshot_json(
            &[card("UR-u-c2", "guard_missing", "high", &["guard"])],
            "repo",
            false,
        );
        let capped_after = scoped_snapshot_json(&[], "repo", true);
        let report = compare_json(&capped_before, &capped_after)?;
        assert_eq!(report.summary.unknown, 1);
        assert!(
            report
                .reviewer_delta
                .top_remaining_gaps
                .iter()
                .any(|gap| gap.card_id == "UR-u-c2"),
            "base-only unknown card must stay in remaining work"
        );
        assert_reconciled(&report)?;
        Ok(())
    }

    #[test]
    fn outcome_renderers_are_parseable_and_keep_trust_boundary() -> Result<(), String> {
        let before = snapshot_json(&[]);
        let after = snapshot_json(&[card("UR-new-c1", "guard_missing", "high", &["guard"])]);
        let report = compare_json(&before, &after)?;
        let json = render_json(&report);
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|err| format!("parse JSON failed: {err}"))?;
        assert_eq!(value["mode"], "outcome");
        assert_eq!(value["summary"]["new"], 1);
        assert_eq!(value["reviewer_delta"]["new_cards"], 1);
        assert_eq!(value["reviewer_delta"]["resolved_cards"], 0);
        assert_eq!(
            value["reviewer_delta"]["movement_reasons"][0]["status"],
            "new"
        );
        assert_eq!(
            value["reviewer_delta"]["movement_reasons"][0]["card_id"],
            "UR-new-c1"
        );
        assert!(
            value["reviewer_delta"]["movement_reasons"][0]["reason"]
                .as_str()
                .unwrap_or("")
                .contains("new card: appears in the after snapshot")
        );
        assert_eq!(
            value["reviewer_delta"]["top_remaining_gaps"][0]["card_id"],
            "UR-new-c1"
        );
        assert_eq!(
            value["reviewer_delta"]["top_remaining_gaps"][0]["operation_family"],
            "raw_pointer_read"
        );
        assert_eq!(value["cards"]["new"][0]["card_id"], "UR-new-c1");
        assert_eq!(
            value["cards"]["new"][0]["after"]["operation_family"],
            "raw_pointer_read"
        );
        assert_eq!(
            value["cards"]["new"][0]["after"]["operation"],
            "unsafe { ptr.cast::<Header>().read() }"
        );
        assert!(
            value["cards"]["new"][0]["after"]["next_action"]
                .as_str()
                .unwrap_or("")
                .contains("Add or expose")
        );
        assert!(
            value["cards"]["new"][0]["reason"]
                .as_str()
                .unwrap_or("")
                .contains("after snapshot")
        );
        assert!(
            value["before_id"]
                .as_str()
                .unwrap_or("")
                .starts_with("snapshot-")
        );
        assert!(
            value["after_id"]
                .as_str()
                .unwrap_or("")
                .starts_with("snapshot-")
        );
        assert!(value["limitations"].is_array());
        let trust_boundary = value["trust_boundary"].as_str().unwrap_or("");
        for phrase in [
            "not memory-safety proof",
            "not UB-free status",
            "not Miri-clean status",
            "not site-execution evidence",
            "not calibrated precision/recall",
            "not policy-ready status",
            "not witness execution",
        ] {
            assert!(
                trust_boundary.contains(phrase),
                "missing trust boundary phrase: {phrase}"
            );
        }
        let limitations = value["limitations"]
            .as_array()
            .ok_or("limitations should be an array")?;
        assert!(
            limitations
                .iter()
                .any(|item| item.as_str().unwrap_or("").contains("Miri-clean status"))
        );

        let markdown = render_markdown(&report);
        assert!(markdown.contains("# unsafe-review outcome"));
        assert!(markdown.contains("## Reviewer delta"));
        assert!(markdown.contains("- New cards: 1"));
        assert!(markdown.contains("- Unchanged cards: 0"));
        assert!(markdown.contains("- Receipt movement: 0 improved, 0 regressed"));
        assert!(markdown.contains("Top remaining gaps"));
        assert!(markdown.contains("## Movement reasons"));
        assert!(markdown.contains("- `new` `UR-new-c1`: new card: appears in the after snapshot"));
        assert!(markdown.contains("| Status | Card | Reason | Before | After |"));
        assert!(markdown.contains("## Limitations"));
        assert!(markdown.contains("## Trust boundary"));
        assert!(markdown.contains("not Miri-clean status"));
        assert!(markdown.contains("not site-execution evidence"));
        assert!(markdown.contains("not calibrated precision/recall"));
        assert!(markdown.contains("not policy-ready status"));
        assert!(markdown.contains("UR-new-c1"));
        assert!(markdown.contains("raw_pointer_read"));
        assert!(markdown.contains("unsafe { ptr.cast::<Header>().read() }"));
        assert!(markdown.contains("Add or expose"));
        Ok(())
    }

    #[test]
    fn outcome_compares_manual_candidate_json_without_analyzer_conflation() -> Result<(), String> {
        let before = snapshot_json(&[]);
        let after = manual_candidate_json("R4R2-S001", 2);

        let report = compare_json(&before, &after)?;

        assert_eq!(report.after.schema_version, MANUAL_CANDIDATE_SCHEMA_VERSION);
        assert_eq!(report.after.source.as_deref(), Some("manual"));
        assert_eq!(report.summary.new, 1);
        assert_eq!(report.summary.resolved, 0);
        assert_eq!(report.cards.new[0].card_id, "R4R2-S001");
        assert!(report.cards.new[0].reason.contains("new manual candidate"));
        let after = report.cards.new[0]
            .after
            .as_ref()
            .ok_or("manual candidate outcome should include after state")?;
        assert_eq!(after.class_name, "manual_candidate");
        assert_eq!(after.source.as_deref(), Some("manual"));
        assert_eq!(after.manual_candidate, Some(true));
        assert_eq!(after.analyzer_discovered, Some(false));
        assert_eq!(after.operation_family.as_deref(), Some("raw_pointer_read"));
        assert_eq!(
            after.operation.as_deref(),
            Some("core::slice::from_raw_parts")
        );
        assert_eq!(after.evidence_count, Some(2));
        assert_eq!(
            after.safe_caller.as_deref(),
            Some("new TextDecoder().decode(new Uint8Array(new SharedArrayBuffer(...)))")
        );
        assert_eq!(
            after.invariant.as_deref(),
            Some("&[u8] memory must not be concurrently mutated")
        );
        assert_eq!(
            after.proof_mode.as_ref().map(|mode| mode.kind.as_str()),
            Some("mutation-plus-miri")
        );
        assert_eq!(
            after.fix_boundary.as_deref(),
            Some("Snapshot shared/growable/resizable bytes before Rust receives &[u8]")
        );
        assert!(
            after
                .pr_aperture
                .as_deref()
                .unwrap_or("")
                .contains("do not patch S3")
        );
        assert_eq!(
            after.evidence[0].command.as_deref(),
            Some("bun test target/unsafe-scout/evidence-0.js")
        );
        assert!(
            after.evidence[0]
                .limitation
                .as_deref()
                .unwrap_or("")
                .contains("not memory-safety proof")
        );
        assert!(
            after.fix_options[0].contains("Copy SharedArrayBuffer-backed bytes"),
            "{:?}",
            after.fix_options
        );
        assert_eq!(
            after.test_targets[0],
            "test/js/webcore/textdecoder-sharedarraybuffer.test.ts"
        );
        assert!(
            after.do_not_touch[0].contains("Do not rewrite unrelated TextDecoder"),
            "{:?}",
            after.do_not_touch
        );
        assert!(
            after
                .trust_boundary
                .as_deref()
                .unwrap_or("")
                .contains("not analyzer-discovered")
        );
        assert!(
            report
                .limitations
                .iter()
                .any(|limitation| limitation.contains("manual candidate JSON artifacts"))
        );
        assert!(report.trust_boundary.contains("manual candidate snapshots"));

        let json = render_json(&report);
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|err| format!("parse JSON failed: {err}"))?;
        assert_eq!(value["cards"]["new"][0]["after"]["source"], "manual");
        assert_eq!(
            value["reviewer_delta"]["movement_reasons"][0]["card_id"],
            "R4R2-S001"
        );
        assert!(
            value["reviewer_delta"]["movement_reasons"][0]["reason"]
                .as_str()
                .unwrap_or("")
                .contains("new manual candidate")
        );
        assert_eq!(value["cards"]["new"][0]["after"]["manual_candidate"], true);
        assert_eq!(
            value["cards"]["new"][0]["after"]["analyzer_discovered"],
            false
        );
        assert_eq!(value["cards"]["new"][0]["after"]["evidence_count"], 2);
        assert_eq!(
            value["cards"]["new"][0]["after"]["safe_caller"],
            "new TextDecoder().decode(new Uint8Array(new SharedArrayBuffer(...)))"
        );
        assert_eq!(
            value["cards"]["new"][0]["after"]["invariant"],
            "&[u8] memory must not be concurrently mutated"
        );
        assert_eq!(
            value["cards"]["new"][0]["after"]["proof_mode"]["kind"],
            "mutation-plus-miri"
        );
        assert_eq!(
            value["cards"]["new"][0]["after"]["fix_boundary"],
            "Snapshot shared/growable/resizable bytes before Rust receives &[u8]"
        );
        assert!(
            value["cards"]["new"][0]["after"]["pr_aperture"]
                .as_str()
                .unwrap_or("")
                .contains("do not patch S3")
        );
        assert_eq!(
            value["cards"]["new"][0]["after"]["evidence"][0]["command"],
            "bun test target/unsafe-scout/evidence-0.js"
        );
        assert_eq!(
            value["cards"]["new"][0]["after"]["fix_options"][0],
            "Copy SharedArrayBuffer-backed bytes into stable owned storage before creating a Rust slice"
        );
        assert_eq!(
            value["cards"]["new"][0]["after"]["test_targets"][0],
            "test/js/webcore/textdecoder-sharedarraybuffer.test.ts"
        );
        assert_eq!(
            value["cards"]["new"][0]["after"]["do_not_touch"][0],
            "Do not rewrite unrelated TextDecoder encoding paths"
        );

        let markdown = render_markdown(&report);
        assert!(markdown.contains("new manual candidate"));
        assert!(markdown.contains("source `manual`"));
        assert!(markdown.contains("manual_candidate `true`"));
        assert!(markdown.contains("analyzer-discovered `false`"));
        assert!(markdown.contains("route `new TextDecoder().decode"));
        assert!(markdown.contains("invariant &[u8] memory must not be concurrently mutated"));
        assert!(markdown.contains("command `bun test target/unsafe-scout/evidence-0.js`"));
        assert!(markdown.contains("limitation runtime route evidence only"));
        assert!(markdown.contains("first fix: Copy SharedArrayBuffer-backed bytes"));
        assert!(
            markdown.contains("first test: test/js/webcore/textdecoder-sharedarraybuffer.test.ts")
        );
        assert!(markdown.contains("first non-goal: Do not rewrite unrelated TextDecoder"));
        assert!(markdown.contains("not analyzer-discovered"));
        Ok(())
    }

    #[test]
    fn outcome_keys_manual_and_analyzer_cards_by_source_marker() -> Result<(), String> {
        let before = manual_candidate_json("R4R2-S001", 1);
        let after = snapshot_json(&[card("R4R2-S001", "guard_missing", "high", &["guard"])]);

        let report = compare_json(&before, &after)?;

        assert_eq!(report.summary.new, 1);
        assert_eq!(report.summary.resolved, 1);
        assert_eq!(report.cards.resolved[0].card_id, "R4R2-S001");
        assert_eq!(report.cards.new[0].card_id, "R4R2-S001");
        assert_eq!(
            report.cards.resolved[0]
                .before
                .as_ref()
                .and_then(|state| state.source.as_deref()),
            Some("manual")
        );
        assert_eq!(
            report.cards.resolved[0]
                .before
                .as_ref()
                .and_then(|state| state.manual_candidate),
            Some(true)
        );
        assert!(
            report.cards.new[0]
                .after
                .as_ref()
                .and_then(|state| state.source.as_deref())
                .is_none()
        );
        assert!(
            report.cards.resolved[0]
                .reason
                .contains("resolved manual candidate")
        );
        assert!(
            report.cards.new[0]
                .reason
                .contains("new card: appears in the after snapshot")
        );
        Ok(())
    }

    #[test]
    fn outcome_compares_manual_candidate_index_json_without_analyzer_conflation()
    -> Result<(), String> {
        let before = snapshot_json(&[]);
        let after = manual_candidate_index_json(&[
            manual_candidate_json("R4R2-S001", 2),
            manual_candidate_json("R4R2-S002", 1),
        ]);

        let report = compare_json(&before, &after)?;

        assert_eq!(
            report.after.schema_version,
            MANUAL_CANDIDATE_INDEX_SCHEMA_VERSION
        );
        assert_eq!(report.after.source.as_deref(), Some("candidate_list"));
        assert_eq!(report.after.cards, 2);
        assert_eq!(report.after.open_actionable_gaps, 2);
        assert_eq!(report.summary.new, 2);
        assert_eq!(report.cards.new.len(), 2);
        for card in &report.cards.new {
            let after = card
                .after
                .as_ref()
                .ok_or("manual candidate index card should include after state")?;
            assert!(card.reason.contains("new manual candidate"));
            assert_eq!(after.class_name, "manual_candidate");
            assert_eq!(after.source.as_deref(), Some("manual"));
            assert_eq!(after.manual_candidate, Some(true));
            assert_eq!(after.analyzer_discovered, Some(false));
            assert_eq!(after.operation_family.as_deref(), Some("raw_pointer_read"));
            assert_eq!(
                after.operation.as_deref(),
                Some("core::slice::from_raw_parts")
            );
        }
        assert_eq!(report.cards.new[0].card_id, "R4R2-S001");
        assert_eq!(
            report.cards.new[0]
                .after
                .as_ref()
                .and_then(|state| state.evidence_count),
            Some(2)
        );
        assert_eq!(
            report.cards.new[0]
                .after
                .as_ref()
                .and_then(|state| state.evidence.first())
                .and_then(|evidence| evidence.command.as_deref()),
            Some("bun test target/unsafe-scout/evidence-0.js")
        );
        assert!(
            report.cards.new[0]
                .after
                .as_ref()
                .map(|state| state.fix_options[0].contains("Copy SharedArrayBuffer-backed bytes"))
                .unwrap_or(false)
        );
        assert_eq!(report.cards.new[1].card_id, "R4R2-S002");
        assert_eq!(
            report.cards.new[1]
                .after
                .as_ref()
                .and_then(|state| state.evidence_count),
            Some(1)
        );
        assert_eq!(
            report.cards.new[1]
                .after
                .as_ref()
                .and_then(|state| state.test_targets.first())
                .map(String::as_str),
            Some("test/js/webcore/textdecoder-sharedarraybuffer.test.ts")
        );
        Ok(())
    }

    #[test]
    fn outcome_rejects_manual_candidate_index_count_drift() {
        let before = snapshot_json(&[]);
        let after =
            manual_candidate_index_json_with_count(&[manual_candidate_json("R4R2-S001", 1)], 2, 0);

        assert!(
            compare_json(&before, &after)
                .err()
                .unwrap_or_default()
                .contains("summary.manual_candidates 2 does not match 1 candidate object")
        );
    }

    #[test]
    fn outcome_empty_markdown_uses_standard_advisory_wording() -> Result<(), String> {
        let before = snapshot_json(&[]);
        let after = snapshot_json(&[]);
        let report = compare_json(&before, &after)?;
        let markdown = render_markdown(&report);

        assert!(markdown.contains(NO_CHANGED_GAPS_MESSAGE));
        assert!(markdown.contains(NO_CHANGED_GAPS_LIMITATION));
        assert!(markdown.contains(
            "No new, resolved, improved, regressed, or unknown ReviewCards in these saved snapshots."
        ));
        assert!(!markdown.contains("All clear"));
        Ok(())
    }

    #[test]
    fn outcome_markdown_unchanged_count_matches_json_reviewer_delta() -> Result<(), String> {
        let before = snapshot_json(&[
            card("UR-a-c1", "guard_missing", "high", &["guard"]),
            card("UR-b-c1", "guard_missing", "high", &["guard"]),
        ]);
        let after = snapshot_json(&[
            card("UR-a-c1", "guard_missing", "high", &["guard"]),
            card("UR-b-c1", "guard_missing", "high", &["guard"]),
            card("UR-c-c1", "contract_missing", "high", &["contract"]),
        ]);

        let report = compare_json(&before, &after)?;

        assert_eq!(report.summary.unchanged, 2, "summary unchanged should be 2");
        assert_eq!(
            report.reviewer_delta.unchanged_cards, 2,
            "reviewer_delta.unchanged_cards should match summary.unchanged"
        );

        let json = render_json(&report);
        let value: serde_json::Value =
            serde_json::from_str(&json).map_err(|err| format!("parse JSON failed: {err}"))?;
        let json_unchanged = value["reviewer_delta"]["unchanged_cards"]
            .as_u64()
            .ok_or("reviewer_delta.unchanged_cards must be a number in JSON")?
            as usize;
        assert_eq!(
            json_unchanged, 2,
            "JSON reviewer_delta.unchanged_cards should be 2"
        );

        let markdown = render_markdown(&report);
        let expected_line = format!("- Unchanged cards: {json_unchanged}");
        assert!(
            markdown.contains(&expected_line),
            "markdown Reviewer delta section must include '{expected_line}' to match JSON reviewer_delta.unchanged_cards; got:\n{markdown}"
        );
        Ok(())
    }

    #[test]
    fn outcome_reports_witness_receipt_improvement_reason() -> Result<(), String> {
        let before = snapshot_json(&[card_with_witness(
            "UR-witness-c1",
            "guard_missing",
            "high",
            &["guard", "witness"],
            "No imported witness receipt was found",
        )]);
        let after = snapshot_json(&[card_with_witness(
            "UR-witness-c1",
            "guard_missing",
            "high",
            &["guard"],
            "Imported miri receipt with `ran` strength: focused fixture witness passed",
        )]);

        let report = compare_json(&before, &after)?;

        assert_eq!(report.summary.improved, 1);
        assert_eq!(report.reviewer_delta.receipt_movement.improved, 1);
        assert_eq!(report.reviewer_delta.receipt_movement.regressed, 0);
        assert!(
            report.cards.improved[0]
                .reason
                .contains("witness receipt strength changed from `missing` to `ran`")
        );
        let after_state = report.cards.improved[0]
            .after
            .as_ref()
            .ok_or("improved card should include after state")?;
        assert_eq!(after_state.witness, "ran");
        Ok(())
    }

    #[test]
    fn outcome_reports_witness_receipt_strength_regression() -> Result<(), String> {
        let before = snapshot_json(&[card_with_witness(
            "UR-witness-c1",
            "guarded_and_witnessed",
            "low",
            &[],
            "Imported miri receipt with `test_targeted` strength: focused fixture witness passed",
        )]);
        let after = snapshot_json(&[card_with_witness(
            "UR-witness-c1",
            "guarded_and_witnessed",
            "low",
            &[],
            "Imported miri receipt with `configured` strength: configured only",
        )]);

        let report = compare_json(&before, &after)?;

        assert_eq!(report.summary.regressed, 1);
        assert_eq!(report.reviewer_delta.receipt_movement.improved, 0);
        assert_eq!(report.reviewer_delta.receipt_movement.regressed, 1);
        assert!(
            report.cards.regressed[0]
                .reason
                .contains("witness receipt strength changed from `test_targeted` to `configured`")
        );
        let before_state = report.cards.regressed[0]
            .before
            .as_ref()
            .ok_or("regressed card should include before state")?;
        let after_state = report.cards.regressed[0]
            .after
            .as_ref()
            .ok_or("regressed card should include after state")?;
        assert_eq!(before_state.witness, "test_targeted");
        assert_eq!(after_state.witness, "configured");
        Ok(())
    }

    #[test]
    fn outcome_reports_proof_path_reviewability_improvement() -> Result<(), String> {
        let before = snapshot_json(&[card_with_proof_path(
            "UR-proof-c1",
            "guard_missing",
            "high",
            &["guard"],
            "source_route_only",
        )]);
        let after = snapshot_json(&[card_with_proof_path(
            "UR-proof-c1",
            "guard_missing",
            "high",
            &["guard"],
            "observable_red_green",
        )]);

        let report = compare_json(&before, &after)?;

        assert_eq!(report.summary.improved, 1);
        assert_eq!(report.summary.regressed, 0);
        assert_eq!(report.reviewer_delta.receipt_movement.improved, 0);
        assert_ne!(report.before_id, report.after_id);
        assert!(
            report.cards.improved[0]
                .reason
                .contains("proof path changed from `source_route_only` to `observable_red_green`")
        );
        let after_state = report.cards.improved[0]
            .after
            .as_ref()
            .ok_or("improved card should include after state")?;
        assert_eq!(
            after_state.proof_path.as_deref(),
            Some("observable_red_green")
        );
        let markdown = render_markdown(&report);
        assert!(
            markdown
                .contains("proof path changed from `source_route_only` to `observable_red_green`")
        );
        assert!(markdown.contains("proof path `observable_red_green`"));
        Ok(())
    }

    #[test]
    fn outcome_reports_proof_path_reviewability_regression() -> Result<(), String> {
        let before = snapshot_json(&[card_with_proof_path(
            "UR-proof-c1",
            "guard_missing",
            "high",
            &["guard"],
            "observable_red_green",
        )]);
        let after = snapshot_json(&[card_with_proof_path(
            "UR-proof-c1",
            "guard_missing",
            "high",
            &["guard"],
            "source_route_only",
        )]);

        let report = compare_json(&before, &after)?;

        assert_eq!(report.summary.improved, 0);
        assert_eq!(report.summary.regressed, 1);
        assert!(
            report.cards.regressed[0]
                .reason
                .contains("proof path changed from `observable_red_green` to `source_route_only`")
        );
        let before_state = report.cards.regressed[0]
            .before
            .as_ref()
            .ok_or("regressed card should include before state")?;
        let after_state = report.cards.regressed[0]
            .after
            .as_ref()
            .ok_or("regressed card should include after state")?;
        assert_eq!(
            before_state.proof_path.as_deref(),
            Some("observable_red_green")
        );
        assert_eq!(after_state.proof_path.as_deref(), Some("source_route_only"));
        Ok(())
    }

    #[test]
    fn outcome_rejects_duplicate_card_identity() {
        let before = snapshot_json(&[
            card("UR-dup-c1", "guard_missing", "high", &["guard"]),
            card("UR-dup-c1", "contract_missing", "high", &["contract"]),
        ]);
        let after = snapshot_json(&[]);

        assert!(
            compare_json(&before, &after)
                .err()
                .unwrap_or_default()
                .contains("duplicate card id")
        );
    }

    #[test]
    fn outcome_rejects_summary_card_count_mismatch() {
        let before = r#"{
  "schema_version": "0.1",
  "summary": {
    "cards": 2,
    "open_actionable_gaps": 0
  },
  "cards": []
}"#;
        let after = snapshot_json(&[]);

        assert!(
            compare_json(before, &after)
                .err()
                .unwrap_or_default()
                .contains("summary card count")
        );
    }

    /// Locks #2127 outcome snapshot projection parity:
    /// - canonical identity, class/code, priority, operation_family, missing, next_action, trust are preserved from saved snapshot state
    /// - reduced file/line location, rowless operation text, proof_path, witness state, snapshot movement/reason, receipt delta, and manual fields are owned by dedicated #2127 rows (not shared #2124)
    /// - before/after, absent-leg, and ManualCandidate paths are all covered without treating a saved snapshot as current analyzer output
    #[test]
    fn outcome_snapshot_projection_locks_canonical_and_dedicated_rows() -> Result<(), String> {
        let before = snapshot_json(&[
            card_with_location(
                "UR-parity-c1",
                "guard_missing",
                "high",
                &["guard"],
                SnapshotSite {
                    file: "src/lib.rs",
                    line: 10,
                    operation: "unsafe { ptr.cast::<Header>().read() }",
                },
                "source_route_only",
                "No imported witness receipt was found",
            ),
            card("UR-absent-c1", "guard_missing", "high", &["guard"]),
        ]);
        let after = snapshot_json(&[
            card_with_location(
                "UR-parity-c1",
                "guard_missing",
                "high",
                &[],
                SnapshotSite {
                    file: "src/lib.rs",
                    line: 10,
                    operation: "unsafe { ptr.cast::<Header>().read() }",
                },
                "observable_red_green",
                "Imported miri receipt with `ran` strength: focused fixture witness passed",
            ),
            card("UR-new-c1", "contract_missing", "high", &["contract"]),
        ]);

        // Mix manual candidate index as after to also prove manual detail via index path
        let manual_after = manual_candidate_index_json(&[manual_candidate_json("R4R2-S003", 1)]);
        let manual_report = compare_json(&snapshot_json(&[]), &manual_after)?;
        assert_eq!(
            manual_report.after.schema_version,
            MANUAL_CANDIDATE_INDEX_SCHEMA_VERSION
        );
        let manual_state = manual_report.cards.new[0]
            .after
            .as_ref()
            .ok_or("manual index after state missing")?;
        assert_eq!(manual_state.manual_candidate, Some(true));
        assert_eq!(manual_state.analyzer_discovered, Some(false));
        assert_eq!(manual_state.source.as_deref(), Some("manual"));

        let report = compare_json(&before, &after)?;

        // Canonical preservation: identity, class, priority, operation_family, missing, next_action, trust
        assert_eq!(report.summary.new, 1);
        assert_eq!(report.summary.resolved, 1);
        // UR-parity-c1 improved (missing 1->0 + witness + proof path), so improved
        assert!(report.summary.improved >= 1);

        // Find the parity card in improved (witness + proof path improvement)
        let parity = report
            .cards
            .improved
            .iter()
            .find(|card| card.card_id == "UR-parity-c1")
            .ok_or("UR-parity-c1 should be improved")?;

        let before_state = parity.before.as_ref().ok_or("before leg missing")?;
        let after_state = parity.after.as_ref().ok_or("after leg missing")?;

        // Canonical fields preserved from snapshot (not recomputed)
        assert_eq!(before_state.class_name, "guard_missing");
        assert_eq!(after_state.class_name, "guard_missing");
        assert_eq!(before_state.priority, "high");
        assert_eq!(after_state.priority, "high");
        assert_eq!(
            before_state.operation_family.as_deref(),
            Some("raw_pointer_read")
        );
        assert_eq!(
            after_state.operation_family.as_deref(),
            Some("raw_pointer_read")
        );
        assert_eq!(before_state.missing_count, 1);
        assert_eq!(after_state.missing_count, 0);
        assert!(before_state.next_action.is_some());
        assert!(after_state.next_action.is_some());
        // trust_boundary is card-level advisory; snapshot cards carry it if present
        // outcome report itself carries advisory trust boundary (not per-card safety proof)
        assert!(
            report
                .trust_boundary
                .contains("compares existing ReviewCard snapshots")
        );

        // Dedicated #2127 rows: reduced file/line location (not full ReviewCard site)
        assert_eq!(
            before_state.location.as_ref().map(|loc| loc.file.as_str()),
            Some("src/lib.rs")
        );
        assert_eq!(before_state.location.as_ref().map(|loc| loc.line), Some(10));
        assert_eq!(
            after_state.location.as_ref().map(|loc| loc.file.as_str()),
            Some("src/lib.rs")
        );
        // Rowless operation text preserved from snapshot
        assert_eq!(
            before_state.operation.as_deref(),
            Some("unsafe { ptr.cast::<Header>().read() }")
        );
        assert_eq!(
            after_state.operation.as_deref(),
            Some("unsafe { ptr.cast::<Header>().read() }")
        );
        // Rowless proof_path via dedicated outcome_proof_path row (not shared #2124)
        assert_eq!(
            before_state.proof_path.as_deref(),
            Some("source_route_only")
        );
        assert_eq!(
            after_state.proof_path.as_deref(),
            Some("observable_red_green")
        );
        // Rowless witness state via dedicated outcome_witness_state row
        assert_eq!(before_state.witness, "missing");
        assert_eq!(after_state.witness, "ran");

        // Snapshot movement/reason via dedicated rows (not CoverageBlock movement)
        assert!(
            parity
                .reason
                .contains("missing evidence count changed from 1 to 0")
        );
        assert!(
            parity
                .reason
                .contains("witness receipt strength changed from `missing` to `ran`")
        );
        assert!(
            parity
                .reason
                .contains("proof path changed from `source_route_only` to `observable_red_green`")
        );
        assert_eq!(report.summary.new, 1);
        assert_eq!(report.summary.resolved, 1);

        // Receipt delta via dedicated outcome_receipt_movement row
        assert_eq!(report.reviewer_delta.receipt_movement.improved, 1);
        assert_eq!(report.reviewer_delta.receipt_movement.regressed, 0);

        // Absent-current-card path: new and resolved legs have exactly one side
        let new_card = report
            .cards
            .new
            .iter()
            .find(|card| card.card_id == "UR-new-c1")
            .ok_or("UR-new-c1 should be new")?;
        assert!(new_card.before.is_none());
        assert!(new_card.after.is_some());
        assert!(
            new_card
                .reason
                .contains("new card: appears in the after snapshot")
        );

        let resolved_card = report
            .cards
            .resolved
            .iter()
            .find(|card| card.card_id == "UR-absent-c1")
            .ok_or("UR-absent-c1 should be resolved")?;
        assert!(resolved_card.before.is_some());
        assert!(resolved_card.after.is_none());
        assert!(
            resolved_card
                .reason
                .contains("resolved card: was present in the before snapshot"),
            "reason was {}",
            resolved_card.reason
        );

        // ManualCandidate path: separate snapshot comparison, preserves manual detail without analyzer conflation
        let manual_new = compare_json(&snapshot_json(&[]), &manual_candidate_json("R4R2-S001", 1))?;
        assert_eq!(manual_new.summary.new, 1);
        let new_manual = &manual_new.cards.new[0];
        assert!(new_manual.reason.contains("new manual candidate"));
        let manual_after_state = new_manual.after.as_ref().ok_or("manual after missing")?;
        assert_eq!(manual_after_state.source.as_deref(), Some("manual"));
        assert_eq!(manual_after_state.manual_candidate, Some(true));
        assert_eq!(manual_after_state.analyzer_discovered, Some(false));
        assert_eq!(manual_after_state.evidence_count, Some(1));
        assert_eq!(
            manual_after_state.proof_path.as_deref(),
            Some("human_review_only")
        );

        let manual_resolved =
            compare_json(&manual_candidate_json("R4R2-S002", 2), &snapshot_json(&[]))?;
        assert_eq!(manual_resolved.summary.resolved, 1);
        let resolved_manual = &manual_resolved.cards.resolved[0];
        assert!(
            resolved_manual.reason.contains("resolved manual candidate"),
            "reason was {}",
            resolved_manual.reason
        );
        let resolved_before = resolved_manual
            .before
            .as_ref()
            .ok_or("resolved manual before state missing")?;
        assert_eq!(resolved_before.source.as_deref(), Some("manual"));
        assert_eq!(resolved_before.manual_candidate, Some(true));
        assert_eq!(resolved_before.analyzer_discovered, Some(false));
        assert_eq!(resolved_before.evidence_count, Some(2));

        // Do not treat saved snapshot as current analyzer output: limitations and trust boundary are advisory
        assert!(
            report
                .limitations
                .iter()
                .any(|lim| lim.contains("does not rerun analysis")),
            "limitations missing rerun guard: {:?}",
            report.limitations
        );
        assert!(
            report.trust_boundary.contains("not memory-safety proof"),
            "trust boundary missing advisory phrase"
        );

        // Markdown also preserves the same movement semantics without reclassification
        let markdown = render_markdown(&report);
        assert!(markdown.contains("UR-parity-c1"));
        assert!(markdown.contains("operation `unsafe { ptr.cast::<Header>().read() }`"));
        assert!(markdown.contains("proof path `observable_red_green`"));
        assert!(markdown.contains("witness `ran`"));

        Ok(())
    }

    fn snapshot_json(cards: &[String]) -> String {
        format!(
            r#"{{
  "schema_version": "0.1",
  "summary": {{
    "cards": {},
    "open_actionable_gaps": {}
  }},
  "cards": [
    {}
  ]
}}"#,
            cards.len(),
            cards.len(),
            cards.join(",\n    ")
        )
    }

    fn card(id: &str, class_name: &str, priority: &str, missing: &[&str]) -> String {
        card_with_witness(id, class_name, priority, missing, "")
    }

    fn card_with_proof_path(
        id: &str,
        class_name: &str,
        priority: &str,
        missing: &[&str],
        proof_path: &str,
    ) -> String {
        card_with_witness_and_proof_path(id, class_name, priority, missing, "", Some(proof_path))
    }

    fn card_with_witness(
        id: &str,
        class_name: &str,
        priority: &str,
        missing: &[&str],
        witness: &str,
    ) -> String {
        card_with_witness_and_proof_path(id, class_name, priority, missing, witness, None)
    }

    fn card_with_witness_and_proof_path(
        id: &str,
        class_name: &str,
        priority: &str,
        missing: &[&str],
        witness: &str,
        proof_path: Option<&str>,
    ) -> String {
        let missing = missing
            .iter()
            .map(|item| format!(r#""{item}""#))
            .collect::<Vec<_>>()
            .join(", ");
        let proof_path = proof_path
            .map(|value| {
                format!(
                    r#",
      "proof_path": "{value}""#
                )
            })
            .unwrap_or_default();
        format!(
            r#"{{
      "id": "{id}",
      "class": "{class_name}",
      "operation": "unsafe {{ ptr.cast::<Header>().read() }}",
      "operation_family": "raw_pointer_read"{proof_path},
      "priority": "{priority}",
      "witness": "{witness}",
      "next_action": "Add or expose a safety contract, guard, test, or witness for raw_pointer_read.",
      "missing": [{missing}]
    }}"#
        )
    }

    struct SnapshotSite<'a> {
        file: &'a str,
        line: usize,
        operation: &'a str,
    }

    fn card_with_location(
        id: &str,
        class_name: &str,
        priority: &str,
        missing: &[&str],
        site: SnapshotSite<'_>,
        proof_path: &str,
        witness: &str,
    ) -> String {
        let SnapshotSite {
            file,
            line,
            operation,
        } = site;
        let missing = missing
            .iter()
            .map(|item| format!(r#""{item}""#))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            r#"{{
      "id": "{id}",
      "class": "{class_name}",
      "location": {{ "file": "{file}", "line": {line} }},
      "operation": "{operation}",
      "operation_family": "raw_pointer_read",
      "proof_path": "{proof_path}",
      "priority": "{priority}",
      "witness": "{witness}",
      "next_action": "Add or expose a safety contract, guard, test, or witness for raw_pointer_read.",
      "missing": [{missing}]
    }}"#
        )
    }

    fn manual_candidate_json(id: &str, evidence_count: usize) -> String {
        let evidence = (0..evidence_count)
            .map(|idx| {
                format!(
                    r#"{{
      "kind": "other",
      "path": "target/unsafe-scout/evidence-{idx}.txt",
      "summary": "runtime route evidence {idx}",
      "command": "bun test target/unsafe-scout/evidence-{idx}.js",
      "limitation": "runtime route evidence only; not memory-safety proof"
    }}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",\n    ");
        format!(
            r#"{{
  "schema_version": "manual-candidate/v1",
  "id": "{id}",
  "title": "TextDecoder SharedArrayBuffer decode creates &[u8] over shared bytes",
  "location": {{
    "file": "src/runtime/webcore/TextDecoder.rs",
    "line": 237
  }},
  "operation_family": "raw_pointer_read",
  "unsafe_operation": "core::slice::from_raw_parts",
  "invariant": "&[u8] memory must not be concurrently mutated",
  "safe_caller": "new TextDecoder().decode(new Uint8Array(new SharedArrayBuffer(...)))",
  "proof_mode": {{
    "kind": "mutation-plus-miri",
    "system_bun_expected": "nondiscriminating",
    "mutation_required": true,
    "miri_required": true
  }},
  "fix_boundary": "Snapshot shared/growable/resizable bytes before Rust receives &[u8]",
  "pr_aperture": "TextDecoder shared-byte snapshot only; do not patch S3, fs, writev, or unrelated encodings",
  "fix_options": [
    "Copy SharedArrayBuffer-backed bytes into stable owned storage before creating a Rust slice"
  ],
  "test_targets": [
    "test/js/webcore/textdecoder-sharedarraybuffer.test.ts"
  ],
  "do_not_touch": [
    "Do not rewrite unrelated TextDecoder encoding paths"
  ],
  "evidence": [
    {evidence}
  ],
  "trust_boundary": "manual candidate; not analyzer-discovered; not witness execution; not proof of memory safety; not UB-free status; not Miri-clean status; not site-execution proof; not policy readiness"
}}"#
        )
    }

    fn manual_candidate_index_json(candidates: &[String]) -> String {
        manual_candidate_index_json_with_count(candidates, candidates.len(), 0)
    }

    fn manual_candidate_index_json_with_count(
        candidates: &[String],
        manual_candidates: usize,
        analyzer_discovered: usize,
    ) -> String {
        let evidence_count = candidates
            .iter()
            .filter_map(|candidate| serde_json::from_str::<serde_json::Value>(candidate).ok())
            .map(|candidate| {
                candidate
                    .get("evidence")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, Vec::len)
            })
            .sum::<usize>();
        format!(
            r#"{{
  "schema_version": "manual-candidates/v1",
  "tool": "unsafe-review",
  "tool_version": "0.2.1-test",
  "mode": "manual_candidate_index",
  "source": "candidate_list",
  "summary": {{
    "manual_candidates": {manual_candidates},
    "external_evidence_refs": {evidence_count},
    "analyzer_discovered": {analyzer_discovered}
  }},
  "candidates": [
    {}
  ],
  "trust_boundary": "manual/advisory candidates are not analyzer-discovered ReviewCards"
}}"#,
            candidates.join(",\n    ")
        )
    }
}
