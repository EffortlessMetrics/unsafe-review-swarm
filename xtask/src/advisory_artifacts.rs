use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use unsafe_review_core::{
    COMMENT_BODY_WORD_LIMIT as COMMENT_PLAN_BODY_WORD_LIMIT, GITHUB_SUMMARY_WORD_LIMIT, ReviewClass,
};

const GATE_MANIFEST_TRUST_BOUNDARY: &str =
    "static unsafe-review coverage evidence; not proof, not a merge verdict";

struct AdvisoryArtifactSummary {
    card_ids: BTreeSet<String>,
    card_order: Vec<String>,
    card_projections: BTreeMap<String, CardProjection>,
    repair_queue_projections: BTreeMap<String, RepairQueueProjection>,
    movement: GateMovementProjection,
    scope: String,
    changed_files: usize,
    changed_rust_files: usize,
    changed_non_rust_files: usize,
    card_count: usize,
    open_actionable_gaps: usize,
    high_priority_cards: usize,
}

struct AdvisoryArtifactManifest {
    card_ids: BTreeSet<String>,
    card_order: Vec<String>,
    card_projections: BTreeMap<String, CardProjection>,
    movement: GateMovementProjection,
    scope: String,
    changed_files: usize,
    changed_rust_files: usize,
    changed_non_rust_files: usize,
    card_count: usize,
    open_actionable_gaps: usize,
    high_priority_cards: usize,
}

struct CardProjection {
    id: String,
    class_name: String,
    priority: String,
    confidence: String,
    proof_path: String,
    hazards: Vec<String>,
    path: String,
    site_kind: String,
    owner: String,
    line: u64,
    column: u64,
    operation: String,
    operation_family: String,
    next_action: String,
    missing: Vec<String>,
    contract: Option<String>,
    discharge: Option<String>,
    reach: Option<String>,
    witness: Option<String>,
    confirmation_label: Option<String>,
    required_safety_conditions: Vec<serde_json::Value>,
    obligation_evidence: Vec<serde_json::Value>,
    verify_commands: Vec<String>,
    witness_routes: Vec<WitnessRouteProjection>,
    /// SPEC-0029 coverage slots from cards.json coverage.
    contract_coverage: String,
    guard_coverage: String,
    test_reach_coverage: String,
    witness_receipt_coverage: String,
    manual_context: String,
    baseline_state: String,
    outcome_movement: String,
    comment_plan_status: String,
    agent_lsp_readiness: String,
}

struct GateMovementProjection {
    new_gaps: usize,
    worsened_gaps: usize,
    improved_gaps: usize,
    resolved_gaps: usize,
    inherited_gaps: usize,
}

struct WitnessRouteProjection {
    kind: String,
    reason: String,
    command: Option<String>,
    required: bool,
}

struct CommentBuildFirstProjection {
    kind: &'static str,
    command: Option<String>,
    route_kind: Option<String>,
    summary: String,
}

struct CommentMinimalReproProjection {
    kind: &'static str,
    command: Option<String>,
    route_kind: Option<String>,
    steps: Vec<String>,
    limitation: &'static str,
}

struct RepairQueueProjection {
    buckets: Vec<String>,
    readiness_ready: bool,
    readiness_state: String,
    readiness_reasons: Vec<String>,
}

struct RepairQueueEntryProjection {
    card_id: String,
    readiness_ready: bool,
    readiness_state: String,
    readiness_reasons: Vec<String>,
}

struct RepairQueueReadinessProjection {
    ready: bool,
    state: String,
    reasons: Vec<String>,
}

struct ManualCandidateIndexProjection {
    ids: BTreeSet<String>,
    candidates: Vec<ManualCandidateProjection>,
    count: usize,
    first_id: Option<String>,
    operation_families: BTreeMap<String, usize>,
    evidence_kinds: BTreeMap<String, usize>,
}

struct ManualRepairQueueProjection {
    entries: Vec<ManualRepairQueueEntryProjection>,
}

struct ManualRepairQueueEntryProjection {
    id: String,
    bucket: String,
    bucket_reason: String,
    agent_handoff: serde_json::Value,
    trust_boundary: String,
}

struct ManualCandidateProjection {
    id: String,
    title: String,
    location_text: String,
    location_file: String,
    location_line: usize,
    operation_family: String,
    unsafe_operation: String,
    invariant: String,
    safe_caller: String,
    proof_mode: Option<ManualCandidateProofModeProjection>,
    fix_boundary: Option<String>,
    pr_aperture: Option<String>,
    oracle_map: Option<serde_json::Value>,
    stable_byte: Option<serde_json::Value>,
    stable_byte_source_class: Option<String>,
    stable_byte_ledger_state: Option<String>,
    evidence: Vec<ManualCandidateEvidenceProjection>,
    fix_options: Vec<String>,
    test_targets: Vec<String>,
    do_not_touch: Vec<String>,
    evidence_refs: usize,
    implementer_handoff: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ManualCandidateProofModeProjection {
    kind: String,
    system_bun_expected: String,
    mutation_required: bool,
    miri_required: bool,
}

struct StableByteSeedPreview {
    candidate_id: String,
    seed_id: String,
    owner_lane: String,
    suggested_first_pr: String,
    triage_labels: Vec<String>,
}

struct ManualCandidateEvidenceProjection {
    kind: String,
    path: Option<String>,
    summary: Option<String>,
    command: Option<String>,
    limitation: Option<String>,
}

const COMMENT_PLAN_REVIEW_BUDGET: usize = 3;
const MANUAL_CANDIDATE_REVIEW_KIT_QUEUE_LIMIT: usize = 5;
const MANUAL_CANDIDATE_GITHUB_QUEUE_LIMIT: usize = 1;
const REVIEW_CARD_REVIEW_KIT_QUEUE_LIMIT: usize = 5;
const MINIMAL_REPRO_LIMITATION: &str = "Minimal repro cue only; unsafe-review did not run this command, observe runtime behavior, prove site execution, prove UB, or prove repository safety.";
const COMMENT_PLAN_REVIEW_BUDGET_REASON: &str = "bounded reviewer noise";
const COMMENT_PLAN_REVIEW_BUDGET_REASON_CODE: &str = "bounded_reviewer_noise";
const COMMENT_PLAN_SELECTION_REASONS: &[&str] = &[
    // Gap-specific reasons (SPEC-0032): "<slot>: <state> — actionable <signal> card"
    "contract_coverage: missing — actionable high-confidence card",
    "contract_coverage: missing — actionable high-priority card",
    "guard_coverage: missing — actionable high-confidence card",
    "guard_coverage: missing — actionable high-priority card",
    "guard_coverage: weak — actionable high-confidence card",
    "guard_coverage: weak — actionable high-priority card",
    "test_reach_coverage: missing — actionable high-confidence card",
    "test_reach_coverage: missing — actionable high-priority card",
    "test_reach_coverage: weak — actionable high-confidence card",
    "test_reach_coverage: weak — actionable high-priority card",
    "witness_receipt_coverage: missing — actionable high-confidence card",
    "witness_receipt_coverage: missing — actionable high-priority card",
];
const COMMENT_PLAN_SELECTION_REASON_CODES: &[&str] = &["top_actionable_card"];
const COMMENT_PLAN_NON_SELECTION_REASONS: &[&str] = &[
    "outside changed hunk",
    "class not eligible for inline comments",
    "operation family unknown",
    "unsafe declaration is not selected for inline comments",
    "confidence below inline comment threshold",
    "priority/confidence below inline comment threshold",
    "covered by selected family/obligation sibling",
    "owner-contract obligation covered by a more-specific operation card at the same region",
    "comment-plan max of three candidates reached",
    "not selected by current inline comment policy",
    "grouped with an equivalent repetitive target_feature site; see the target-feature summary for the selected representative",
];
const COMMENT_PLAN_NON_SELECTION_REASON_CODES: &[&str] = &[
    "outside_changed_hunk",
    "human_deep_review_only",
    "lower_relevance",
    "covered_by_selected_family_obligation",
    "covered_by_specific_operation_card",
    "budget_exhausted",
    "not_selected_by_policy",
    "grouped_repetition",
];
const KNOWN_PROOF_PATHS: &[&str] = &[
    "observable_red_green",
    "mutation_miri_model",
    "source_route_only",
    "helper_gated",
    "human_review_only",
];
/// Closed vocabulary for per-card confirmation state (SPEC-0032 / SPEC-0030).
const CONFIRMATION_STATES: &[&str] = &[
    "pending",
    "receipt_imported",
    "executed",
    "confirmed",
    "not_reproduced",
    "inconclusive",
];
/// Terms whose presence in a comment body indicates a forbidden overclaim
/// (SPEC-0032 forbidden-claim rail-cage). Checked case-insensitively.
const FORBIDDEN_CLAIM_TERMS: &[&str] = &[
    "UB-free",
    "Miri-clean",
    "site-execution",
    "site execution",
    "proof of",
    "proves ",
    "calibrated precision",
    "calibrated recall",
    "memory-safe",
    "memory safe",
];
const TOKMD_PACKET_PRESETS: &[&str] = &[
    "bun-ub-handoff",
    "bun-ub-pr-body",
    "bun-ub-ledger-note",
    "bun-ub-review-map",
    "bun-ub-next-pick",
];
const STABLE_BYTE_SOURCE_CLASSES: &[&str] = &[
    "stable-byte-source-rab-async",
    "stable-byte-source-sab-race",
    "stable-byte-source-getter-reentry",
    "stable-byte-source-helper-dependent",
    "stable-byte-source-pathlike-live-view",
    "stable-byte-source-native-ffi-read",
];
const REPAIR_QUEUE_BUCKETS: [&str; 6] = [
    "repairable_by_guard",
    "repairable_by_safety_docs",
    "repairable_by_test",
    "requires_witness_receipt",
    "requires_human_review",
    "do_not_auto_repair",
];
const MANUAL_REPAIR_QUEUE_BUCKET: &str = "manual_candidate_handoff";
const MANUAL_REPAIR_QUEUE_BUCKET_REASON: &str = "manual_candidate_copy_only";
const REPAIR_QUEUE_READINESS_STATES: [&str; 4] = [
    "ready_for_agent",
    "requires_human_review",
    "requires_witness_receipt",
    "unsupported",
];
#[derive(Clone, Copy)]
struct ArtifactIdentity {
    path: &'static str,
    kind: &'static str,
    format: &'static str,
    schema_version: Option<&'static str>,
}

const FIRST_PR_ARTIFACT_IDENTITIES: [ArtifactIdentity; 18] = [
    ArtifactIdentity {
        path: "review-kit.json",
        kind: "review_kit_manifest",
        format: "json",
        schema_version: Some("0.1"),
    },
    ArtifactIdentity {
        path: "unsafe-review-gate.json",
        kind: "gate_manifest",
        format: "json",
        schema_version: Some("unsafe-review-gate/v1"),
    },
    ArtifactIdentity {
        path: "cards.json",
        kind: "review_cards",
        format: "json",
        schema_version: Some("0.2"),
    },
    ArtifactIdentity {
        path: "pr-summary.md",
        kind: "reviewer_summary",
        format: "markdown",
        schema_version: None,
    },
    ArtifactIdentity {
        path: "github-summary.md",
        kind: "github_summary",
        format: "markdown",
        schema_version: None,
    },
    ArtifactIdentity {
        path: "cards.sarif",
        kind: "sarif",
        format: "sarif",
        schema_version: Some("2.1.0"),
    },
    ArtifactIdentity {
        path: "comment-plan.json",
        kind: "comment_plan",
        format: "json",
        schema_version: Some("0.1"),
    },
    ArtifactIdentity {
        path: "witness-plan.md",
        kind: "witness_plan",
        format: "markdown",
        schema_version: None,
    },
    ArtifactIdentity {
        path: "receipt-audit.md",
        kind: "receipt_audit",
        format: "markdown",
        schema_version: None,
    },
    ArtifactIdentity {
        path: "receipt-audit.json",
        kind: "receipt_audit",
        format: "json",
        schema_version: Some("0.1"),
    },
    ArtifactIdentity {
        path: "policy-report.json",
        kind: "policy_report_json",
        format: "json",
        schema_version: Some("0.1"),
    },
    ArtifactIdentity {
        path: "policy-report.md",
        kind: "policy_report_markdown",
        format: "markdown",
        schema_version: None,
    },
    ArtifactIdentity {
        path: "manual-candidates.json",
        kind: "manual_candidates",
        format: "json",
        schema_version: Some("manual-candidates/v1"),
    },
    ArtifactIdentity {
        path: "manual-repair-queue.json",
        kind: "manual_repair_queue",
        format: "json",
        schema_version: Some("manual-repair-queue/v1"),
    },
    ArtifactIdentity {
        path: "tokmd-packets.json",
        kind: "tokmd_packets",
        format: "json",
        schema_version: Some("tokmd-packets/v1"),
    },
    ArtifactIdentity {
        path: "usefulness-telemetry.json",
        kind: "usefulness_telemetry",
        format: "json",
        schema_version: Some("usefulness-telemetry/v1"),
    },
    ArtifactIdentity {
        path: "lsp.json",
        kind: "saved_lsp",
        format: "json",
        schema_version: Some("0.2"),
    },
    ArtifactIdentity {
        path: "repair-queue.json",
        kind: "repair_queue",
        format: "json",
        schema_version: Some("0.1"),
    },
];

const MINIMUM_FIRST_PR_PRODUCER_VERSION: (u64, u64, u64) = (0, 3, 8);
const REPAIR_QUEUE_TRUST_BOUNDARY_LIMITS: [&str; 7] = [
    "not an automatic repair queue",
    "does not run agents",
    "does not run witnesses",
    "does not edit source",
    "does not post comments",
    "does not suppress cards",
    "does not resolve cards",
];

pub(crate) fn check_advisory_artifacts(dir: &Path) -> Result<(), String> {
    check_advisory_artifact_set(dir)?;
    check_advisory_artifact_overclaims(dir)?;
    println!("check-advisory-artifacts: ok ({})", dir.display());
    Ok(())
}

pub(crate) fn check_first_pr_artifacts(dir: &Path) -> Result<(), String> {
    check_review_kit_artifact_identities(dir)?;
    let summary = check_advisory_artifact_set(dir)?;
    require_expected_value(
        &summary.scope,
        "diff",
        "cards.json scope for first-pr artifacts",
    )?;
    let manual_candidates = check_manual_candidates_artifact(dir)?;
    check_witness_plan_artifact(
        dir,
        summary.card_count,
        summary.open_actionable_gaps,
        &summary.card_projections,
        &manual_candidates,
    )?;
    check_receipt_audit_artifact(dir)?;
    check_receipt_audit_json_artifact(dir)?;
    check_policy_report_artifacts(dir, &summary)?;
    check_gate_manifest_artifact(dir, &summary)?;
    check_usefulness_telemetry_artifact(dir, &summary, &summary.repair_queue_projections)?;
    let manual_repair_queue = check_manual_repair_queue_artifact(dir, &manual_candidates)?;
    check_tokmd_packets_artifact(dir, &manual_candidates, &manual_repair_queue)?;
    check_manual_candidate_front_door_artifacts(dir, &manual_candidates)?;
    check_lsp_artifact(dir, &summary)?;
    check_github_summary_artifact(
        dir,
        &summary.scope,
        summary.card_count,
        summary.open_actionable_gaps,
        &summary.card_ids,
        &summary.card_projections,
        &summary.repair_queue_projections,
    )?;
    check_first_pr_markdown_card_identity(dir, &summary)?;
    check_review_kit_manifest(
        dir,
        &summary.scope,
        summary.changed_files,
        summary.changed_rust_files,
        summary.changed_non_rust_files,
        summary.card_count,
        summary.open_actionable_gaps,
        &summary.card_ids,
        &summary.card_order,
        &summary.card_projections,
        &summary.repair_queue_projections,
        &manual_candidates,
        &manual_repair_queue,
    )?;
    check_advisory_artifact_overclaims(dir)?;

    println!("check-first-pr-artifacts: ok ({})", dir.display());
    Ok(())
}

fn check_manual_candidate_front_door_artifacts(
    dir: &Path,
    manual_candidates: &ManualCandidateIndexProjection,
) -> Result<(), String> {
    if manual_candidates.count == 0 {
        return Ok(());
    }
    let stable_byte_seed_previews = review_kit_stable_byte_seed_previews(dir, manual_candidates)?;

    for artifact in ["pr-summary.md", "github-summary.md"] {
        let path = dir.join(artifact);
        let text = super::read_to_string(&path)?;
        let queue_limit = if artifact == "github-summary.md" {
            MANUAL_CANDIDATE_GITHUB_QUEUE_LIMIT
        } else {
            MANUAL_CANDIDATE_REVIEW_KIT_QUEUE_LIMIT
        };
        let compact = artifact == "github-summary.md";
        check_manual_candidate_front_door_text(
            &text,
            &path,
            manual_candidates,
            queue_limit,
            compact,
        )?;
    }
    check_stable_byte_seed_front_door_artifacts(
        dir,
        manual_candidates.first_id.as_deref(),
        &stable_byte_seed_previews,
    )?;
    Ok(())
}

fn review_kit_stable_byte_seed_previews(
    dir: &Path,
    manual_candidates: &ManualCandidateIndexProjection,
) -> Result<Vec<StableByteSeedPreview>, String> {
    let path = dir.join("review-kit.json");
    let review_kit = super::parse_json_file(&path)?;
    let Ok(queue) = super::json_array_at(
        &review_kit,
        "/handoff/manual_candidates/candidate_queue",
        "review-kit.json handoff manual_candidates",
    ) else {
        return Ok(Vec::new());
    };
    let mut previews = Vec::new();
    for (index, entry) in queue.iter().enumerate() {
        let Some(seed) = entry.get("stable_byte_seed") else {
            continue;
        };
        let context = format!("review-kit.json handoff manual_candidates candidate_queue[{index}]");
        let id = super::require_non_empty_json_str(entry, "id", &context)?;
        if !manual_candidates.ids.contains(id) {
            return Err(format!(
                "{context} id `{id}` is not present in manual-candidates.json"
            ));
        }
        let context = format!("{context} stable_byte_seed");
        previews.push(StableByteSeedPreview {
            candidate_id: id.to_string(),
            seed_id: super::require_non_empty_json_str(seed, "seed_id", &context)?.to_string(),
            owner_lane: super::require_non_empty_json_str(seed, "owner_lane", &context)?
                .to_string(),
            suggested_first_pr: super::require_non_empty_json_str(
                seed,
                "suggested_first_pr",
                &context,
            )?
            .to_string(),
            triage_labels: require_non_empty_string_array(seed, "triage_labels", &context)?,
        });
    }
    Ok(previews)
}

fn check_stable_byte_seed_front_door_artifacts(
    dir: &Path,
    first_candidate_id: Option<&str>,
    seed_previews: &[StableByteSeedPreview],
) -> Result<(), String> {
    if seed_previews.is_empty() {
        return Ok(());
    }

    if let Some(first_candidate_id) = first_candidate_id {
        let github_path = dir.join("github-summary.md");
        let github_text = super::read_to_string(&github_path)?;
        for seed in seed_previews
            .iter()
            .filter(|seed| seed.candidate_id == first_candidate_id)
            .take(MANUAL_CANDIDATE_GITHUB_QUEUE_LIMIT)
        {
            check_stable_byte_seed_github_summary_text(&github_text, &github_path, seed)?;
        }
    }

    for artifact in ["pr-summary.md", "witness-plan.md"] {
        let path = dir.join(artifact);
        let text = super::read_to_string(&path)?;
        for seed in seed_previews
            .iter()
            .take(MANUAL_CANDIDATE_REVIEW_KIT_QUEUE_LIMIT)
        {
            check_stable_byte_seed_queue_preview_text(&text, &path, seed)?;
        }
    }
    Ok(())
}

fn check_stable_byte_seed_github_summary_text(
    text: &str,
    path: &Path,
    seed: &StableByteSeedPreview,
) -> Result<(), String> {
    for needle in [
        "Stable-byte seed:",
        &format!("`{}`", seed.seed_id),
        "owner lane:",
        &format!("`{}`", seed.owner_lane),
        "suggested first PR:",
        &format!("`{}`", seed.suggested_first_pr),
        "triage:",
    ] {
        if !super::text_contains_ignore_ascii_case(text, needle) {
            return Err(format!(
                "{} must include stable-byte seed cockpit marker `{needle}`",
                path.display()
            ));
        }
    }
    for label in &seed.triage_labels {
        if !super::text_contains_ignore_ascii_case(text, label) {
            return Err(format!(
                "{} must include stable-byte seed triage label `{label}`",
                path.display()
            ));
        }
    }
    Ok(())
}

fn check_stable_byte_seed_queue_preview_text(
    text: &str,
    path: &Path,
    seed: &StableByteSeedPreview,
) -> Result<(), String> {
    for needle in [
        "seed:",
        &format!("`{}`", seed.seed_id),
        "seed owner:",
        &format!("`{}`", seed.owner_lane),
        "next PR:",
        &format!("`{}`", seed.suggested_first_pr),
        "triage:",
    ] {
        if !super::text_contains_ignore_ascii_case(text, needle) {
            return Err(format!(
                "{} must include stable-byte queue marker `{needle}`",
                path.display()
            ));
        }
    }
    for label in &seed.triage_labels {
        if !super::text_contains_ignore_ascii_case(text, label) {
            return Err(format!(
                "{} must include stable-byte queue triage label `{label}`",
                path.display()
            ));
        }
    }
    Ok(())
}

fn check_manual_candidate_front_door_text(
    text: &str,
    path: &Path,
    manual_candidates: &ManualCandidateIndexProjection,
    queue_limit: usize,
    compact: bool,
) -> Result<(), String> {
    super::require_text_contains(text, "## Manual candidates", path)?;
    super::require_text_contains(
        text,
        &format!(
            "- Imported manual candidates: {} (manual/advisory; not analyzer-discovered ReviewCards)",
            manual_candidates.count
        ),
        path,
    )?;
    super::require_text_contains(
        text,
        &format!(
            "- Operation families: `{}`",
            render_count_map(&manual_candidates.operation_families)
        ),
        path,
    )?;
    super::require_text_contains(
        text,
        &format!(
            "- Evidence kinds: `{}`",
            render_count_map(&manual_candidates.evidence_kinds)
        ),
        path,
    )?;
    let Some(first) = manual_candidates.candidates.first() else {
        return Err(format!(
            "{} has manual candidate count but no first candidate projection",
            path.display()
        ));
    };
    super::require_text_contains(
        text,
        &format!(
            "- First manual candidate: `{}` at `{}` (`{}`)",
            first.id, first.location_text, first.operation_family
        ),
        path,
    )?;
    if compact {
        check_manual_candidate_front_door_compact_text(text, path, first)?;
        check_manual_candidate_front_door_guidance_text(text, path, first, compact)?;
    } else {
        super::require_text_contains(
            text,
            &format!("- Safe caller route: {}", first.safe_caller),
            path,
        )?;
        super::require_text_contains(
            text,
            &format!("- Invariant at risk: {}", first.invariant),
            path,
        )?;
        super::require_text_contains(
            text,
            &format!("- External evidence refs: {}", first.evidence_refs),
            path,
        )?;
        check_manual_candidate_front_door_guidance_text(text, path, first, compact)?;
        check_manual_candidate_queue_preview_text(
            text,
            path,
            manual_candidates,
            queue_limit,
            compact,
        )?;
    }
    if !compact {
        super::require_text_contains(text, "unsafe-review explain", path)?;
    }
    for expected in [
        "unsafe-review context",
        "unsafe-review candidate witness-plan",
        &first.id,
        "manual-candidates.json",
        "manual-repair-queue.json",
        "separate from ReviewCard `repair-queue.json`",
        "no agent was run",
        "ReviewCard-only outputs",
        "not analyzer-discovered",
        "did not discover",
        "did not run witnesses",
        "edit source",
        "policy inputs",
    ] {
        super::require_text_contains(text, expected, path)?;
    }
    Ok(())
}

fn check_manual_candidate_front_door_compact_text(
    text: &str,
    path: &Path,
    candidate: &ManualCandidateProjection,
) -> Result<(), String> {
    if let Some(proof_mode) = &candidate.proof_mode {
        super::require_text_contains(text, &format!("- Proof mode: `{}`", proof_mode.kind), path)?;
    }
    super::require_text_contains(
        text,
        &format!(
            "- Evidence refs: {}; full route and evidence packet in sidecars.",
            candidate.evidence_refs
        ),
        path,
    )?;
    Ok(())
}

fn check_manual_candidate_queue_preview_text(
    text: &str,
    path: &Path,
    manual_candidates: &ManualCandidateIndexProjection,
    queue_limit: usize,
    compact: bool,
) -> Result<(), String> {
    let queue_len = manual_candidates.count.min(queue_limit);
    super::require_text_contains(
        text,
        &format!(
            "- Manual candidate queue preview: first {queue_len} of {} manual candidate(s)",
            manual_candidates.count
        ),
        path,
    )?;
    for candidate in manual_candidates.candidates.iter().take(queue_len) {
        super::require_text_contains(
            text,
            &format!(
                "`{}` at `{}` (`{}`); evidence refs: {}",
                candidate.id,
                candidate.location_text,
                candidate.operation_family,
                candidate.evidence_refs
            ),
            path,
        )?;
        if let Some((label, value)) = manual_candidate_first_guidance_cue(candidate) {
            super::require_text_contains(text, &format!("{label}: `{value}`"), path)?;
        }
        if !compact {
            for expected in [
                "unsafe-review context",
                "unsafe-review candidate witness-plan",
                &candidate.id,
            ] {
                super::require_text_contains(text, expected, path)?;
            }
        }
    }
    Ok(())
}

fn manual_candidate_first_guidance_cue(
    candidate: &ManualCandidateProjection,
) -> Option<(&'static str, &str)> {
    if let Some(proof_mode) = &candidate.proof_mode {
        return Some(("proof mode", proof_mode.kind.as_str()));
    }
    if let Some(value) = candidate.test_targets.first() {
        return Some(("first test target", value.as_str()));
    }
    if let Some(value) = candidate.fix_options.first() {
        return Some(("first fix option", value.as_str()));
    }
    if let Some(value) = candidate.do_not_touch.first() {
        return Some(("first do-not-touch note", value.as_str()));
    }
    None
}

fn check_manual_candidate_front_door_guidance_text(
    text: &str,
    path: &Path,
    candidate: &ManualCandidateProjection,
    compact: bool,
) -> Result<(), String> {
    let guidance_count =
        candidate.fix_options.len() + candidate.test_targets.len() + candidate.do_not_touch.len();
    check_manual_candidate_front_door_stable_byte_text(text, path, candidate, compact)?;
    check_manual_candidate_front_door_proof_mode_text(text, path, candidate)?;
    if guidance_count != 0 {
        super::require_text_contains(
            text,
            &format!(
                "- Guidance: {} fix option(s), {} test target(s), {} do-not-touch note(s)",
                candidate.fix_options.len(),
                candidate.test_targets.len(),
                candidate.do_not_touch.len()
            ),
            path,
        )?;
    }
    // The full report is checked against this same first candidate above.
    // A link cannot stand in for its guidance or excuse conflicting inline advice.
    let mut links = text
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("- Before editing:"));
    if compact && let Some(link) = links.next() {
        let expected = format!(
            "- Before editing: see `pr-summary.md` for guidance and scope limits for `{}`.",
            candidate.id
        );
        if link != expected
            || links.next().is_some()
            || text.lines().any(|line| {
                [
                    "- First fix option:",
                    "- First test target:",
                    "- First do-not-touch note:",
                    "- Fix boundary:",
                    "- PR aperture:",
                    "- Stop line:",
                    "- Oracle map:",
                ]
                .iter()
                .any(|prefix| line.trim_start().starts_with(prefix))
            })
        {
            return Err(format!(
                "{} has conflicting or invalid manual guidance for `{}`",
                path.display(),
                candidate.id
            ));
        }
        return Ok(());
    }
    check_manual_candidate_front_door_boundary_text(text, path, candidate)?;
    if let Some(option) = candidate.fix_options.first() {
        super::require_text_contains(text, &format!("- First fix option: {option}"), path)?;
    }
    if let Some(target) = candidate.test_targets.first() {
        super::require_text_contains(text, &format!("- First test target: `{target}`"), path)?;
    }
    if let Some(note) = candidate.do_not_touch.first() {
        super::require_text_contains(text, &format!("- First do-not-touch note: {note}"), path)?;
    }
    Ok(())
}

fn check_manual_candidate_front_door_stable_byte_text(
    text: &str,
    path: &Path,
    candidate: &ManualCandidateProjection,
    compact: bool,
) -> Result<(), String> {
    let Some(stable_byte) = &candidate.stable_byte else {
        return Ok(());
    };
    let class = stable_byte_projection_str(stable_byte, "class", &candidate.id)?;
    let observable = stable_byte_projection_str(stable_byte, "observable", &candidate.id)?;
    let proof_required = stable_byte_projection_str(stable_byte, "proof_required", &candidate.id)?;
    let ledger_state = stable_byte_projection_str(stable_byte, "ledger_state", &candidate.id)?;
    let source = stable_byte_projection_str(stable_byte, "source", &candidate.id)?;
    let sink = stable_byte_projection_str(stable_byte, "sink", &candidate.id)?;
    let hazard = stable_byte_projection_str(stable_byte, "hazard", &candidate.id)?;

    if compact {
        super::require_text_contains(
            text,
            &format!(
                "- Stable-byte class: `{class}`; proof `{proof_required}`; ledger `{ledger_state}`; route `{source}` -> `{sink}`; hazard in sidecars"
            ),
            path,
        )?;
        return Ok(());
    }

    super::require_text_contains(
        text,
        &format!(
            "- Stable-byte class: `{class}` (observable: `{observable}`; proof required: `{proof_required}`; ledger state: `{ledger_state}`)"
        ),
        path,
    )?;
    super::require_text_contains(
        text,
        &format!("- Stable-byte route: source `{source}` -> sink `{sink}`"),
        path,
    )?;
    super::require_text_contains(text, &format!("- Stable-byte hazard: {hazard}"), path)?;
    Ok(())
}

fn stable_byte_projection_str<'a>(
    stable_byte: &'a serde_json::Value,
    field: &str,
    candidate_id: &str,
) -> Result<&'a str, String> {
    stable_byte
        .get(field)
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            format!(
                "manual-candidates.json candidate `{candidate_id}` stable_byte.{field} must be a non-empty string"
            )
        })
}

fn check_manual_candidate_front_door_proof_mode_text(
    text: &str,
    path: &Path,
    candidate: &ManualCandidateProjection,
) -> Result<(), String> {
    if let Some(proof_mode) = &candidate.proof_mode {
        super::require_text_contains(
            text,
            &format!(
                "- Proof mode: `{}` (system Bun expected: `{}`; mutation required: `{}`; Miri/model required: `{}`)",
                proof_mode.kind,
                proof_mode.system_bun_expected,
                proof_mode.mutation_required,
                proof_mode.miri_required
            ),
            path,
        )?;
    }
    Ok(())
}

fn check_manual_candidate_front_door_boundary_text(
    text: &str,
    path: &Path,
    candidate: &ManualCandidateProjection,
) -> Result<(), String> {
    if let Some(fix_boundary) = &candidate.fix_boundary {
        super::require_text_contains(text, &format!("- Fix boundary: {fix_boundary}"), path)?;
    }
    if let Some(pr_aperture) = &candidate.pr_aperture {
        super::require_text_contains(text, &format!("- PR aperture: {pr_aperture}"), path)?;
        super::require_text_contains(text, "- Stop line: keep the PR inside this aperture", path)?;
    }
    Ok(())
}

fn check_github_summary_artifact(
    dir: &Path,
    scope: &str,
    card_count: usize,
    open_actionable_gaps: usize,
    card_ids: &BTreeSet<String>,
    card_projections: &BTreeMap<String, CardProjection>,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
) -> Result<(), String> {
    let path = dir.join("github-summary.md");
    let text = super::read_to_string(&path)?;
    require_text_mentions_only_known_card_ids(&text, &path, card_ids)?;

    super::require_text_contains(&text, "## unsafe-review advisory summary", &path)?;
    super::require_text_contains(&text, &format!("- Scope: `{scope}`"), &path)?;
    super::require_text_contains(&text, &format!("- Review cards: {card_count}"), &path)?;
    super::require_text_contains(
        &text,
        &format!("- Open actionable gaps: {open_actionable_gaps}"),
        &path,
    )?;
    super::require_text_contains(&text, "- Policy mode: `advisory`", &path)?;
    super::require_text_contains(&text, "## Top card", &path)?;
    super::require_text_contains(&text, "## Open next", &path)?;
    super::require_text_contains(&text, "- Review kit manifest: `review-kit.json`", &path)?;
    super::require_text_contains(&text, "- Full reviewer cockpit: `pr-summary.md`", &path)?;
    super::require_text_contains(&text, "- Machine-readable ReviewCards: `cards.json`", &path)?;
    super::require_text_contains(&text, "- Witness routes: `witness-plan.md`", &path)?;
    super::require_text_contains(
        &text,
        "- Receipt audit: `receipt-audit.md` checks saved receipt metadata only; no witness was run.",
        &path,
    )?;
    super::require_text_contains(
        &text,
        "- Policy report: `policy-report.md`; ReviewCard-only; manual candidates are not policy inputs.",
        &path,
    )?;
    super::require_text_contains(
        &text,
        "- Manual candidate index: `manual-candidates.json` lists imported advisory candidates separately from ReviewCards.",
        &path,
    )?;
    super::require_text_contains(
        &text,
        "- Tokmd packets: `tokmd-packets.json`; tokmd not run.",
        &path,
    )?;
    super::require_text_contains(
        &text,
        "- Agent repair queue: `repair-queue.json` is copy-only; no agent was run.",
        &path,
    )?;
    super::require_text_contains(
        &text,
        "- Comment budget: `comment-plan.json` is plan-only; no comments were posted.",
        &path,
    )?;
    super::require_text_contains(&text, "static unsafe contract review", &path)?;
    super::require_text_contains(&text, "not memory-safety proof", &path)?;
    super::require_text_contains(&text, "not UB-free status", &path)?;
    super::require_text_contains(&text, "not Miri-clean status", &path)?;
    super::require_text_contains_any(
        &text,
        &path,
        &["not site-execution proof", "not a site-execution claim"],
    )?;
    super::require_text_contains(
        &text,
        "Full advisory bundle (review-kit.json, cards.json, pr-summary.md, github-summary.md, cards.sarif, comment-plan.json, witness-plan.md, receipt-audit.md, policy-report.json, policy-report.md, manual-candidates.json, manual-repair-queue.json, tokmd-packets.json, lsp.json, repair-queue.json)",
        &path,
    )?;

    if text.contains("# unsafe-review PR summary") {
        return Err(format!(
            "{} must not include the full `# unsafe-review PR summary` document (use pr-summary.md for that)",
            path.display()
        ));
    }
    if text.contains("## Card table") {
        return Err(format!(
            "{} must not include the full `## Card table` section (use pr-summary.md for that)",
            path.display()
        ));
    }
    if text.contains("## Witness plan") {
        return Err(format!(
            "{} must not include the full `## Witness plan` section (use pr-summary.md for that)",
            path.display()
        ));
    }

    let word_count = text.split_whitespace().count();
    if word_count > GITHUB_SUMMARY_WORD_LIMIT {
        return Err(format!(
            "{} is {word_count} words; github-summary.md must stay under {GITHUB_SUMMARY_WORD_LIMIT}",
            path.display()
        ));
    }

    if card_count == 0 {
        super::require_text_contains(&text, "No changed unsafe-review gaps were found.", &path)?;
        super::require_text_contains(&text, "This does not prove the repo safe", &path)?;
        super::require_text_contains(&text, "unsafe site executed", &path)?;
    } else {
        require_markdown_top_card_projection(&text, &path, card_projections)?;
        require_pr_summary_top_card_repair_queue_projection(
            &text,
            &path,
            card_ids,
            repair_queue_projections,
        )?;
    }

    Ok(())
}

fn check_receipt_audit_artifact(dir: &Path) -> Result<(), String> {
    let path = dir.join("receipt-audit.md");
    let text = super::read_to_string(&path)?;

    super::require_text_contains(&text, "# unsafe-review receipt audit", &path)?;
    super::require_text_contains(&text, "Static audit of saved receipt metadata", &path)?;
    super::require_text_contains(&text, "## Summary", &path)?;
    super::require_text_contains(&text, "## Reviewer front panel", &path)?;
    super::require_text_contains(&text, "## Trust boundary", &path)?;
    super::require_text_contains(&text, "does not execute witnesses", &path)?;
    super::require_text_contains(&text, "does not independently prove site reach", &path)?;
    super::require_text_contains(
        &text,
        "matched witness receipts improve witness evidence only",
        &path,
    )?;
    super::require_text_contains(
        &text,
        "manual candidate receipts attach external evidence",
        &path,
    )?;

    Ok(())
}

fn check_receipt_audit_json_artifact(dir: &Path) -> Result<(), String> {
    let path = dir.join("receipt-audit.json");
    let report = super::parse_json_file(&path)?;
    super::require_json_str(&report, "schema_version", "0.1", "receipt-audit.json")?;
    super::require_json_str(&report, "tool", "unsafe-review", "receipt-audit.json")?;
    super::require_json_str(&report, "mode", "receipt-audit", "receipt-audit.json")?;
    super::require_json_str(&report, "policy", "advisory", "receipt-audit.json")?;
    let boundary = report
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "receipt-audit.json is missing trust_boundary".to_string())?;
    // receipt-audit has its own trust boundary wording (not "static unsafe contract review");
    // verify the key non-execution claims present in the receipt_audit trust boundary.
    super::require_text_contains(boundary, "does not execute witnesses", &path)?;
    super::require_text_contains(boundary, "does not independently prove site reach", &path)?;
    Ok(())
}

fn check_policy_report_artifacts(
    dir: &Path,
    summary: &AdvisoryArtifactSummary,
) -> Result<(), String> {
    let json_path = dir.join("policy-report.json");
    let report = super::parse_json_file(&json_path)?;
    reject_manual_candidate_markers(&report, "policy-report.json")?;
    super::require_json_str(&report, "schema_version", "0.1", "policy-report.json")?;
    super::require_json_str(&report, "tool", "unsafe-review", "policy-report.json")?;
    super::require_json_str(&report, "mode", "policy-report", "policy-report.json")?;
    super::require_json_str(&report, "policy", "advisory", "policy-report.json")?;
    let boundary = report
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "policy-report.json is missing trust_boundary".to_string())?;
    super::require_boundary_text(boundary, "policy-report.json")?;
    super::require_text_contains(boundary, "does not enforce blocking policy", &json_path)?;
    let cards = super::json_array_at(&report, "/cards", "policy-report.json")?;
    let summary_cards = super::json_usize_at(&report, "/summary/cards", "policy-report.json")?;
    if summary_cards != summary.card_count || cards.len() != summary.card_count {
        return Err(format!(
            "policy-report.json cards count must match cards.json summary.cards {}; got summary {summary_cards} and {} card entrie(s)",
            summary.card_count,
            cards.len()
        ));
    }
    let new_gaps = super::json_usize_at(&report, "/summary/new_gaps", "policy-report.json")?;
    if new_gaps != summary.movement.new_gaps {
        return Err(format!(
            "policy-report.json summary.new_gaps is {new_gaps}, but cards.json summary.new_gaps is {}",
            summary.movement.new_gaps
        ));
    }
    let limitations = super::json_array_at(&report, "/limitations", "policy-report.json")?;
    if !limitations.iter().any(|limitation| {
        limitation.as_str().is_some_and(|text| {
            super::text_contains_ignore_ascii_case(
                text,
                "manual candidates are not policy-report inputs",
            )
        })
    }) {
        return Err(
            "policy-report.json limitations must say manual candidates are not policy-report inputs"
                .to_string(),
        );
    }
    for card in cards {
        let card_id = require_known_card_id(card, "policy-report.json card", &summary.card_ids)?;
        let projection = summary
            .card_projections
            .get(card_id)
            .ok_or_else(|| format!("policy-report.json card `{card_id}` missing projection"))?;
        require_projected_str(
            card,
            "class",
            &projection.class_name,
            "policy-report.json card",
        )?;
        require_projected_str(
            card,
            "operation_family",
            &projection.operation_family,
            "policy-report.json card",
        )?;
        require_projected_str(
            card,
            "operation",
            &projection.operation,
            "policy-report.json card",
        )?;
        let missing_count =
            super::json_usize_at(card, "/missing_count", "policy-report.json card")?;
        if missing_count != projection.missing.len() {
            return Err(format!(
                "policy-report.json card `{card_id}` missing_count is {missing_count}, but cards.json has {} missing evidence entrie(s)",
                projection.missing.len()
            ));
        }
        require_projected_str(
            card,
            "next_action",
            &projection.next_action,
            "policy-report.json card",
        )?;
    }

    let markdown_path = dir.join("policy-report.md");
    let markdown = super::read_to_string(&markdown_path)?;
    super::require_text_contains(&markdown, "# unsafe-review policy report", &markdown_path)?;
    super::require_text_contains(&markdown, "## Reviewer front panel", &markdown_path)?;
    super::require_text_contains(&markdown, "## Current cards", &markdown_path)?;
    super::require_text_contains(&markdown, "## Limitations", &markdown_path)?;
    super::require_text_contains(&markdown, "## Trust boundary", &markdown_path)?;
    super::require_text_contains(
        &markdown,
        "Manual candidates are not policy-report inputs",
        &markdown_path,
    )?;
    super::require_text_contains(&markdown, "static unsafe contract review", &markdown_path)?;
    super::require_text_contains(&markdown, "not a proof of memory safety", &markdown_path)?;
    super::require_text_contains(&markdown, "not UB-free status", &markdown_path)?;
    super::require_text_contains_any(
        &markdown,
        &markdown_path,
        &["not a Miri result", "not Miri-clean status"],
    )?;
    super::require_text_contains(
        &markdown,
        "does not enforce blocking policy",
        &markdown_path,
    )?;

    Ok(())
}

fn check_gate_manifest_artifact(
    dir: &Path,
    summary: &AdvisoryArtifactSummary,
) -> Result<(), String> {
    let path = dir.join("unsafe-review-gate.json");
    let manifest = super::parse_json_file(&path)?;
    super::require_json_str(
        &manifest,
        "schema_version",
        "unsafe-review-gate/v1",
        "unsafe-review-gate.json",
    )?;
    super::require_json_str(
        &manifest,
        "dialect",
        "unsafe-review",
        "unsafe-review-gate.json",
    )?;
    super::require_json_str(&manifest, "status", "advisory", "unsafe-review-gate.json")?;
    super::require_json_str(
        &manifest,
        "tool",
        "unsafe-review",
        "unsafe-review-gate.json",
    )?;
    super::require_non_empty_json_str(&manifest, "tool_version", "unsafe-review-gate.json")?;
    let boundary =
        super::require_non_empty_json_str(&manifest, "trust_boundary", "unsafe-review-gate.json")?;
    if boundary != GATE_MANIFEST_TRUST_BOUNDARY {
        return Err(format!(
            "unsafe-review-gate.json trust_boundary must be `{GATE_MANIFEST_TRUST_BOUNDARY}`; got `{boundary}`"
        ));
    }
    for volatile in ["generated_at", "wall_seconds"] {
        if manifest.get(volatile).is_some() {
            return Err(format!(
                "unsafe-review-gate.json must not contain volatile `{volatile}`"
            ));
        }
    }

    require_gate_movement_count(
        &manifest,
        "new_gaps",
        summary.movement.new_gaps,
        "cards.json summary.new_gaps",
    )?;
    require_gate_movement_count(
        &manifest,
        "worsened_gaps",
        summary.movement.worsened_gaps,
        "cards.json summary.worsened_gaps",
    )?;
    require_gate_movement_count(
        &manifest,
        "improved_gaps",
        summary.movement.improved_gaps,
        "cards.json summary.improved_gaps",
    )?;
    require_gate_movement_count(
        &manifest,
        "resolved_gaps",
        summary.movement.resolved_gaps,
        "cards.json summary.resolved_gaps",
    )?;
    require_gate_movement_count(
        &manifest,
        "inherited_gaps",
        summary.movement.inherited_gaps,
        "cards.json summary.inherited_gaps",
    )?;

    let artifacts = manifest
        .get("artifacts")
        .ok_or_else(|| "unsafe-review-gate.json is missing artifacts".to_string())?;
    if !artifacts.is_object() {
        return Err("unsafe-review-gate.json artifacts must be an object".to_string());
    }
    for (key, expected) in [
        ("cards", "cards.json"),
        ("comment_plan", "comment-plan.json"),
        ("repair_queue", "repair-queue.json"),
        ("receipt_audit", "receipt-audit.json"),
        ("review_kit", "review-kit.json"),
        ("pr_summary", "pr-summary.md"),
        ("sarif", "cards.sarif"),
        ("lsp", "lsp.json"),
        ("policy_report", "policy-report.json"),
        ("usefulness_telemetry", "usefulness-telemetry.json"),
    ] {
        require_gate_artifact_pointer(artifacts, key, expected)?;
    }

    Ok(())
}

fn require_gate_movement_count(
    manifest: &serde_json::Value,
    field: &str,
    expected: usize,
    source: &str,
) -> Result<(), String> {
    let actual = super::json_usize_at(
        manifest,
        &format!("/summary/{field}"),
        "unsafe-review-gate.json",
    )?;
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "unsafe-review-gate.json summary.{field} must project {source} `{expected}`; got `{actual}`"
        ))
    }
}

fn require_gate_artifact_pointer(
    artifacts: &serde_json::Value,
    key: &str,
    expected: &str,
) -> Result<(), String> {
    let actual =
        super::require_non_empty_json_str(artifacts, key, "unsafe-review-gate.json artifacts")?;
    require_expected_value(
        actual,
        expected,
        &format!("unsafe-review-gate.json artifacts.{key}"),
    )
}

fn check_usefulness_telemetry_artifact(
    dir: &Path,
    summary: &AdvisoryArtifactSummary,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
) -> Result<(), String> {
    let path = dir.join("usefulness-telemetry.json");
    let telemetry = super::parse_json_file(&path)?;
    super::require_json_str(
        &telemetry,
        "schema_version",
        "usefulness-telemetry/v1",
        "usefulness-telemetry.json",
    )?;
    let boundary = super::require_non_empty_json_str(
        &telemetry,
        "trust_boundary",
        "usefulness-telemetry.json",
    )?;
    if !super::text_contains_ignore_ascii_case(boundary, "not calibrated") {
        return Err(
            "usefulness-telemetry.json trust_boundary must include `not calibrated`".to_string(),
        );
    }

    for (field, expected, source) in [
        (
            "total_cards",
            summary.card_count,
            "cards.json summary.cards",
        ),
        (
            "actionable_cards",
            summary.open_actionable_gaps,
            "cards.json summary.open_actionable_gaps",
        ),
        (
            "new_cards",
            summary.movement.new_gaps,
            "cards.json summary.new_gaps",
        ),
        (
            "worsened_cards",
            summary.movement.worsened_gaps,
            "cards.json summary.worsened_gaps",
        ),
        (
            "improved_cards",
            summary.movement.improved_gaps,
            "cards.json summary.improved_gaps",
        ),
        (
            "resolved_cards",
            summary.movement.resolved_gaps,
            "cards.json summary.resolved_gaps",
        ),
        (
            "inherited_cards",
            summary.movement.inherited_gaps,
            "cards.json summary.inherited_gaps",
        ),
    ] {
        require_usefulness_card_inventory_count(&telemetry, field, expected, source)?;
    }

    let comment_plan = super::parse_json_file(&dir.join("comment-plan.json"))?;
    for (field, pointer, source) in [
        (
            "selected_count",
            "/summary/selected_count",
            "comment-plan.json summary.selected_count",
        ),
        (
            "not_selected_count",
            "/summary/not_selected_count",
            "comment-plan.json summary.not_selected_count",
        ),
    ] {
        let expected = super::json_usize_at(&comment_plan, pointer, "comment-plan.json")?;
        require_usefulness_comment_selection_count(&telemetry, field, expected, source)?;
    }
    let not_selected_histograms = usefulness_not_selected_histograms(&comment_plan)?;
    require_usefulness_histogram(
        &telemetry,
        "/comment_selection/not_selected_reason_histogram",
        "usefulness-telemetry.json comment_selection.not_selected_reason_histogram",
        &not_selected_histograms.reason,
        "comment-plan.json not_selected[].reason_code",
    )?;
    require_usefulness_histogram(
        &telemetry,
        "/comment_selection/not_selected_class_histogram",
        "usefulness-telemetry.json comment_selection.not_selected_class_histogram",
        &not_selected_histograms.class,
        "comment-plan.json not_selected[].reason_code/class",
    )?;

    let readiness_counts = usefulness_readiness_counts(repair_queue_projections)?;
    for (field, expected) in readiness_counts {
        require_usefulness_agent_readiness_count(
            &telemetry,
            field,
            expected,
            "repair-queue.json agent_readiness",
        )?;
    }

    Ok(())
}

fn require_usefulness_card_inventory_count(
    telemetry: &serde_json::Value,
    field: &str,
    expected: usize,
    source: &str,
) -> Result<(), String> {
    require_usefulness_count(
        telemetry,
        &format!("/card_inventory/{field}"),
        &format!("usefulness-telemetry.json card_inventory.{field}"),
        expected,
        source,
    )
}

fn require_usefulness_comment_selection_count(
    telemetry: &serde_json::Value,
    field: &str,
    expected: usize,
    source: &str,
) -> Result<(), String> {
    require_usefulness_count(
        telemetry,
        &format!("/comment_selection/{field}"),
        &format!("usefulness-telemetry.json comment_selection.{field}"),
        expected,
        source,
    )
}

fn require_usefulness_agent_readiness_count(
    telemetry: &serde_json::Value,
    field: &str,
    expected: usize,
    source: &str,
) -> Result<(), String> {
    require_usefulness_count(
        telemetry,
        &format!("/agent_readiness/{field}"),
        &format!("usefulness-telemetry.json agent_readiness.{field}"),
        expected,
        source,
    )
}

fn require_usefulness_count(
    telemetry: &serde_json::Value,
    pointer: &str,
    context: &str,
    expected: usize,
    source: &str,
) -> Result<(), String> {
    let actual = super::json_usize_at(telemetry, pointer, "usefulness-telemetry.json")?;
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "{context} must project {source} `{expected}`; got `{actual}`"
        ))
    }
}

struct UsefulnessNotSelectedHistograms {
    reason: BTreeMap<String, usize>,
    class: BTreeMap<String, usize>,
}

fn usefulness_not_selected_histograms(
    comment_plan: &serde_json::Value,
) -> Result<UsefulnessNotSelectedHistograms, String> {
    let mut reason = BTreeMap::<String, usize>::new();
    let mut class = BTreeMap::<String, usize>::new();
    let Some(not_selected) = comment_plan.get("not_selected") else {
        return Ok(UsefulnessNotSelectedHistograms { reason, class });
    };
    let Some(not_selected) = not_selected.as_array() else {
        return Err("comment-plan.json not_selected must be an array".to_string());
    };
    for entry in not_selected {
        let reason_code = super::require_non_empty_json_str(
            entry,
            "reason_code",
            "comment-plan.json not_selected",
        )?;
        let class_name =
            super::require_non_empty_json_str(entry, "class", "comment-plan.json not_selected")?;
        *reason.entry(reason_code.to_string()).or_insert(0) += 1;
        *class
            .entry(format!("{reason_code}/{class_name}"))
            .or_insert(0) += 1;
    }
    Ok(UsefulnessNotSelectedHistograms { reason, class })
}

fn require_usefulness_histogram(
    telemetry: &serde_json::Value,
    pointer: &str,
    context: &str,
    expected: &BTreeMap<String, usize>,
    source: &str,
) -> Result<(), String> {
    let value = telemetry
        .pointer(pointer)
        .ok_or_else(|| format!("{context} is missing"))?;
    let Some(object) = value.as_object() else {
        return Err(format!("{context} must be an object"));
    };
    let mut actual = BTreeMap::<String, usize>::new();
    for (key, value) in object {
        let Some(count) = value.as_u64() else {
            return Err(format!("{context}.{key} must be an integer count"));
        };
        let count = usize::try_from(count)
            .map_err(|err| format!("{context}.{key} count is out of range: {err}"))?;
        actual.insert(key.clone(), count);
    }
    if &actual == expected {
        Ok(())
    } else {
        Err(format!(
            "{context} must project {source} `{expected:?}`; got `{actual:?}`"
        ))
    }
}

fn usefulness_readiness_counts(
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
) -> Result<BTreeMap<&'static str, usize>, String> {
    let mut counts = BTreeMap::from([
        ("ready", 0usize),
        ("requires_witness_receipt", 0usize),
        ("needs_human", 0usize),
        ("unsupported", 0usize),
    ]);
    for projection in repair_queue_projections.values() {
        let field = match projection.readiness_state.as_str() {
            "ready_for_agent" => "ready",
            "requires_witness_receipt" => "requires_witness_receipt",
            "requires_human_review" => "needs_human",
            "unsupported" => "unsupported",
            other => {
                return Err(format!(
                    "repair-queue.json agent_readiness.state `{other}` cannot be projected into usefulness-telemetry.json"
                ));
            }
        };
        if let Some(count) = counts.get_mut(field) {
            *count += 1;
        }
    }
    Ok(counts)
}

fn check_manual_candidates_artifact(dir: &Path) -> Result<ManualCandidateIndexProjection, String> {
    let path = dir.join("manual-candidates.json");
    let value = super::parse_json_file(&path)?;
    super::require_json_str(
        &value,
        "schema_version",
        "manual-candidates/v1",
        "manual-candidates.json",
    )?;
    super::require_json_str(&value, "tool", "unsafe-review", "manual-candidates.json")?;
    super::require_json_str(
        &value,
        "mode",
        "manual_candidate_index",
        "manual-candidates.json",
    )?;
    super::require_json_str(&value, "source", "first_pr", "manual-candidates.json")?;
    super::require_non_empty_json_str(&value, "tool_version", "manual-candidates.json")?;

    let candidates = super::json_array_at(&value, "/candidates", "manual-candidates.json")?;
    let summary_count = super::json_usize_at(
        &value,
        "/summary/manual_candidates",
        "manual-candidates.json",
    )?;
    if summary_count != candidates.len() {
        return Err(format!(
            "manual-candidates.json summary.manual_candidates is {summary_count}, but candidates array has {}",
            candidates.len()
        ));
    }
    let analyzer_discovered = super::json_usize_at(
        &value,
        "/summary/analyzer_discovered",
        "manual-candidates.json",
    )?;
    if analyzer_discovered != 0 {
        return Err("manual-candidates.json summary.analyzer_discovered must stay 0".to_string());
    }

    let relationship = value
        .get("reviewcard_artifact_relationship")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| {
            "manual-candidates.json is missing reviewcard_artifact_relationship object".to_string()
        })?;
    for artifact in [
        "cards.json",
        "cards.sarif",
        "comment-plan.json",
        "lsp.json",
        "repair-queue.json",
        "policy-report.json",
        "policy-report.md",
    ] {
        let Some(text) = relationship
            .get(artifact)
            .and_then(serde_json::Value::as_str)
        else {
            return Err(format!(
                "manual-candidates.json relationship is missing `{artifact}`"
            ));
        };
        if !super::text_contains_ignore_ascii_case(text, "ReviewCard-only") {
            return Err(format!(
                "manual-candidates.json relationship `{artifact}` must say ReviewCard-only"
            ));
        }
    }
    check_manual_candidate_reviewcard_applicability(&value, "manual-candidates.json")?;

    let boundary =
        super::require_non_empty_json_str(&value, "trust_boundary", "manual-candidates.json")?;
    super::require_boundary_text(boundary, "manual-candidates.json")?;
    for expected in [
        "manual/advisory",
        "not analyzer-discovered",
        "not policy gating",
        "did not run witnesses",
        "post comments",
        "edit source",
        "run an agent",
        "enforce blocking policy",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "manual-candidates.json trust_boundary must include `{expected}`"
            ));
        }
    }
    require_site_execution_boundary_text(boundary, "manual-candidates.json trust_boundary")?;

    let mut candidate_ids = BTreeSet::new();
    let mut candidate_projections = Vec::new();
    for candidate in candidates {
        let projection = check_manual_candidate_artifact_entry(candidate)?;
        if !candidate_ids.insert(projection.id.clone()) {
            return Err(format!(
                "manual-candidates.json repeats candidate id `{}`",
                projection.id
            ));
        }
        candidate_projections.push(projection);
    }
    let summary_evidence_refs = super::json_usize_at(
        &value,
        "/summary/external_evidence_refs",
        "manual-candidates.json",
    )?;
    let actual_evidence_refs = candidate_projections
        .iter()
        .map(|projection| projection.evidence_refs)
        .sum::<usize>();
    if summary_evidence_refs != actual_evidence_refs {
        return Err(format!(
            "manual-candidates.json summary.external_evidence_refs is {summary_evidence_refs}, but candidates contain {actual_evidence_refs} evidence reference(s)"
        ));
    }
    let operation_families = manual_candidate_operation_family_counts(&candidate_projections);
    let evidence_kinds = manual_candidate_evidence_kind_counts(&candidate_projections);
    require_summary_count_map(
        &value,
        "/summary/operation_families",
        &operation_families,
        "manual-candidates.json summary.operation_families",
    )?;
    require_summary_count_map(
        &value,
        "/summary/evidence_kinds",
        &evidence_kinds,
        "manual-candidates.json summary.evidence_kinds",
    )?;
    let first_id = candidate_projections
        .first()
        .map(|projection| projection.id.clone());

    Ok(ManualCandidateIndexProjection {
        ids: candidate_ids,
        count: candidate_projections.len(),
        first_id,
        candidates: candidate_projections,
        operation_families,
        evidence_kinds,
    })
}

fn check_manual_repair_queue_artifact(
    dir: &Path,
    manual_candidates: &ManualCandidateIndexProjection,
) -> Result<ManualRepairQueueProjection, String> {
    let path = dir.join("manual-repair-queue.json");
    let value = super::parse_json_file(&path)?;
    super::require_json_str(
        &value,
        "schema_version",
        "manual-repair-queue/v1",
        "manual-repair-queue.json",
    )?;
    super::require_json_str(&value, "tool", "unsafe-review", "manual-repair-queue.json")?;
    super::require_json_str(
        &value,
        "mode",
        "manual_candidate_repair_queue",
        "manual-repair-queue.json",
    )?;
    super::require_json_str(
        &value,
        "source",
        "manual_candidate",
        "manual-repair-queue.json",
    )?;
    super::require_json_str(&value, "policy", "advisory", "manual-repair-queue.json")?;
    let boundary =
        super::require_non_empty_json_str(&value, "trust_boundary", "manual-repair-queue.json")?;
    for expected in [
        "Copy-only manual candidate repair queue",
        "not analyzer-discovered ReviewCards",
        "not an automatic repair queue",
        "not proof of memory safety",
        "not UB-free status",
        "not Miri-clean status",
        "not policy gating",
        "not repair success",
        "did not run agents",
        "did not run witnesses",
        "did not edit source",
        "did not post comments",
        "did not enforce blocking policy",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "manual-repair-queue.json trust_boundary must include `{expected}`"
            ));
        }
    }
    require_site_execution_boundary_text(boundary, "manual-repair-queue.json trust_boundary")?;

    let summary_count = super::json_usize_at(
        &value,
        "/summary/manual_candidates",
        "manual-repair-queue.json",
    )?;
    if summary_count != manual_candidates.count {
        return Err(format!(
            "manual-repair-queue.json summary.manual_candidates is {summary_count}, but manual-candidates.json has {}",
            manual_candidates.count
        ));
    }
    let queued_count = super::json_usize_at(
        &value,
        "/summary/queued_candidates",
        "manual-repair-queue.json",
    )?;
    if queued_count != manual_candidates.count {
        return Err(format!(
            "manual-repair-queue.json summary.queued_candidates is {queued_count}, but manual-candidates.json has {}",
            manual_candidates.count
        ));
    }
    let analyzer_discovered = super::json_usize_at(
        &value,
        "/summary/analyzer_discovered",
        "manual-repair-queue.json",
    )?;
    if analyzer_discovered != 0 {
        return Err("manual-repair-queue.json summary.analyzer_discovered must stay 0".to_string());
    }
    let evidence_refs = super::json_usize_at(
        &value,
        "/summary/external_evidence_refs",
        "manual-repair-queue.json",
    )?;
    let expected_evidence_refs = manual_candidates
        .candidates
        .iter()
        .map(|candidate| candidate.evidence_refs)
        .sum::<usize>();
    if evidence_refs != expected_evidence_refs {
        return Err(format!(
            "manual-repair-queue.json summary.external_evidence_refs is {evidence_refs}, but manual-candidates.json has {expected_evidence_refs}"
        ));
    }
    require_summary_count_map(
        &value,
        "/summary/operation_families",
        &manual_candidates.operation_families,
        "manual-repair-queue.json summary.operation_families",
    )?;
    require_summary_count_map(
        &value,
        "/summary/evidence_kinds",
        &manual_candidates.evidence_kinds,
        "manual-repair-queue.json summary.evidence_kinds",
    )?;
    require_summary_count_map(
        &value,
        "/summary/proof_modes",
        &manual_candidate_proof_mode_counts(manual_candidates),
        "manual-repair-queue.json summary.proof_modes",
    )?;
    require_summary_count_map(
        &value,
        "/summary/stable_byte_source_classes",
        &manual_candidate_stable_byte_class_counts(manual_candidates),
        "manual-repair-queue.json summary.stable_byte_source_classes",
    )?;
    require_summary_count_map(
        &value,
        "/summary/ledger_states",
        &manual_candidate_ledger_state_counts(manual_candidates),
        "manual-repair-queue.json summary.ledger_states",
    )?;
    require_manual_repair_guidance_count(
        &value,
        "with_fix_options",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| !candidate.fix_options.is_empty())
            .count(),
    )?;
    require_manual_repair_guidance_count(
        &value,
        "with_test_targets",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| !candidate.test_targets.is_empty())
            .count(),
    )?;
    require_manual_repair_guidance_count(
        &value,
        "with_do_not_touch",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| !candidate.do_not_touch.is_empty())
            .count(),
    )?;
    require_manual_repair_guidance_count(
        &value,
        "with_oracle_map",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.oracle_map.is_some())
            .count(),
    )?;
    require_manual_repair_guidance_count(
        &value,
        "with_proof_mode",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.proof_mode.is_some())
            .count(),
    )?;
    require_manual_repair_guidance_count(
        &value,
        "with_fix_boundary",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.fix_boundary.is_some())
            .count(),
    )?;
    require_manual_repair_guidance_count(
        &value,
        "with_pr_aperture",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.pr_aperture.is_some())
            .count(),
    )?;

    let queue = super::json_array_at(&value, "/queue", "manual-repair-queue.json")?;
    if queue.len() != manual_candidates.count {
        return Err(format!(
            "manual-repair-queue.json queue has {} entrie(s), expected {}",
            queue.len(),
            manual_candidates.count
        ));
    }
    check_manual_repair_queue_stable_byte_seed_summary(&value, queue)?;
    let mut entries = Vec::new();
    for (index, (entry, expected)) in queue.iter().zip(&manual_candidates.candidates).enumerate() {
        entries.push(check_manual_repair_queue_entry(entry, expected, index)?);
    }

    Ok(ManualRepairQueueProjection { entries })
}

fn manual_candidate_proof_mode_counts(
    manual_candidates: &ManualCandidateIndexProjection,
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for candidate in &manual_candidates.candidates {
        if let Some(proof_mode) = &candidate.proof_mode {
            *counts.entry(proof_mode.kind.clone()).or_insert(0) += 1;
        }
    }
    counts
}

fn manual_candidate_stable_byte_class_counts(
    manual_candidates: &ManualCandidateIndexProjection,
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for candidate in &manual_candidates.candidates {
        if let Some(class) = &candidate.stable_byte_source_class {
            *counts.entry(class.clone()).or_insert(0) += 1;
        }
    }
    counts
}

fn manual_candidate_ledger_state_counts(
    manual_candidates: &ManualCandidateIndexProjection,
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for candidate in &manual_candidates.candidates {
        if let Some(ledger_state) = &candidate.stable_byte_ledger_state {
            *counts.entry(ledger_state.clone()).or_insert(0) += 1;
        }
    }
    counts
}

fn require_manual_repair_guidance_count(
    value: &serde_json::Value,
    field: &str,
    expected: usize,
) -> Result<(), String> {
    let pointer = format!("/summary/{field}");
    let actual = super::json_usize_at(value, &pointer, "manual-repair-queue.json")?;
    if actual != expected {
        return Err(format!(
            "manual-repair-queue.json summary.{field} is {actual}, expected {expected}"
        ));
    }
    Ok(())
}

fn check_manual_repair_queue_stable_byte_seed_summary(
    value: &serde_json::Value,
    queue: &[serde_json::Value],
) -> Result<(), String> {
    let context = "manual-repair-queue.json summary.stable_byte_seed_source";
    let with_seed = super::json_usize_at(
        value,
        "/summary/with_stable_byte_seed",
        "manual-repair-queue.json",
    )?;
    let queue_seed_count = queue
        .iter()
        .filter(|entry| entry.get("stable_byte_seed").is_some())
        .count();
    if with_seed != queue_seed_count {
        return Err(format!(
            "manual-repair-queue.json summary.with_stable_byte_seed is {with_seed}, but queue contains {queue_seed_count} stable_byte_seed entrie(s)"
        ));
    }
    let seed_source = value
        .pointer("/summary/stable_byte_seed_source")
        .ok_or_else(|| {
            "manual-repair-queue.json summary is missing stable_byte_seed_source".to_string()
        })?;
    if !seed_source.is_object() {
        return Err(format!("{context} must be an object"));
    }
    let included = seed_source
        .get("included")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| format!("{context}.included must be a boolean"))?;
    let limitation = super::require_non_empty_json_str(seed_source, "limitation", context)?;
    for expected in [
        "advisory workflow metadata",
        "not analyzer discovery",
        "not witness execution",
        "not proof",
        "not policy readiness",
        "not a ReviewCard truth",
    ] {
        if !super::text_contains_ignore_ascii_case(limitation, expected) {
            return Err(format!("{context}.limitation must include `{expected}`"));
        }
    }
    if !included {
        if with_seed > 0 {
            return Err(format!(
                "manual-repair-queue.json summary.with_stable_byte_seed is {with_seed}, but stable_byte_seed_source is not included"
            ));
        }
        return Ok(());
    }
    super::require_non_empty_json_str(seed_source, "path", context)?;
    let rows = super::json_usize_at(seed_source, "/rows", context)?;
    let matched = super::json_usize_at(seed_source, "/matched_manual_candidates", context)?;
    if matched != with_seed {
        return Err(format!(
            "{context} matched_manual_candidates is {matched}, but summary.with_stable_byte_seed is {with_seed}"
        ));
    }
    if rows < matched {
        return Err(format!(
            "{context} rows {rows} must be >= matched_manual_candidates {matched}"
        ));
    }
    let relationship = super::require_non_empty_json_str(seed_source, "relationship", context)?;
    for expected in ["manual-repair-queue entries", "manual candidate ID"] {
        if !relationship.contains(expected) {
            return Err(format!("{context}.relationship must include `{expected}`"));
        }
    }
    Ok(())
}

fn check_manual_repair_queue_entry(
    entry: &serde_json::Value,
    expected: &ManualCandidateProjection,
    index: usize,
) -> Result<ManualRepairQueueEntryProjection, String> {
    let context = format!("manual-repair-queue.json queue[{index}]");
    require_projected_str(entry, "id", &expected.id, &context)?;
    require_projected_str(entry, "title", &expected.title, &context)?;
    require_projected_str(entry, "location_text", &expected.location_text, &context)?;
    require_projected_str(
        entry,
        "operation_family",
        &expected.operation_family,
        &context,
    )?;
    require_projected_str(
        entry,
        "unsafe_operation",
        &expected.unsafe_operation,
        &context,
    )?;
    require_projected_str(entry, "safe_caller", &expected.safe_caller, &context)?;
    require_projected_str(entry, "invariant_at_risk", &expected.invariant, &context)?;
    super::require_json_str(entry, "source", "manual", &context)?;
    if entry.get("manual_candidate") != Some(&serde_json::Value::Bool(true)) {
        return Err(format!("{context} manual_candidate must be true"));
    }
    if entry.get("analyzer_discovered") != Some(&serde_json::Value::Bool(false)) {
        return Err(format!("{context} analyzer_discovered must be false"));
    }
    let evidence_refs = super::json_usize_at(entry, "/external_evidence_refs", &context)?;
    if evidence_refs != expected.evidence_refs {
        return Err(format!(
            "{context} external_evidence_refs is {evidence_refs}, expected {}",
            expected.evidence_refs
        ));
    }
    require_projected_optional_string_array(entry, "fix_options", &expected.fix_options, &context)?;
    require_projected_optional_string_array(
        entry,
        "test_targets",
        &expected.test_targets,
        &context,
    )?;
    require_projected_optional_string_array(
        entry,
        "do_not_touch",
        &expected.do_not_touch,
        &context,
    )?;
    require_projected_optional_proof_mode(entry, "proof_mode", &expected.proof_mode, &context)?;
    require_projected_optional_str(entry, "fix_boundary", &expected.fix_boundary, &context)?;
    require_projected_optional_str(entry, "pr_aperture", &expected.pr_aperture, &context)?;
    require_projected_optional_json_value(entry, "oracle_map", &expected.oracle_map, &context)?;
    if let Some(seed) = entry.get("stable_byte_seed") {
        check_review_kit_stable_byte_seed(seed, expected, &context)?;
    }
    let handoff = entry
        .get("implementer_handoff")
        .ok_or_else(|| format!("{context} is missing implementer_handoff"))?;
    if handoff != &expected.implementer_handoff {
        return Err(format!(
            "{context} implementer_handoff must match manual-candidates.json candidate `{}` implementer_handoff",
            expected.id
        ));
    }
    require_manual_command(
        entry,
        "explain",
        "unsafe-review explain",
        &expected.id,
        &context,
    )?;
    require_manual_command(
        entry,
        "context_json",
        "unsafe-review context",
        &expected.id,
        &context,
    )?;
    require_manual_command(
        entry,
        "witness_plan",
        "unsafe-review candidate witness-plan",
        &expected.id,
        &context,
    )?;
    let bucket = super::require_non_empty_json_str(entry, "bucket", &context)?;
    require_expected_value(
        bucket,
        "manual_candidate_handoff",
        &format!("{context} bucket"),
    )?;
    let bucket_reason = super::require_non_empty_json_str(entry, "bucket_reason", &context)?;
    require_expected_value(
        bucket_reason,
        "manual_candidate_copy_only",
        &format!("{context} bucket_reason"),
    )?;
    let agent_handoff = entry
        .get("agent_handoff")
        .ok_or_else(|| format!("{context} is missing agent_handoff"))?;
    super::require_json_str(agent_handoff, "state", "copy_ready", &context)?;
    if agent_handoff.get("automatic") != Some(&serde_json::Value::Bool(false)) {
        return Err(format!("{context} agent_handoff.automatic must be false"));
    }
    let reasons = require_non_empty_string_array(agent_handoff, "reasons", &context)?;
    for expected_text in [
        "manual candidate includes file:line",
        "separate from ReviewCard repair-queue.json",
    ] {
        if !reasons.iter().any(|reason| reason.contains(expected_text)) {
            return Err(format!(
                "{context} agent_handoff.reasons must include `{expected_text}`"
            ));
        }
    }
    let boundary = super::require_non_empty_json_str(entry, "trust_boundary", &context)?;
    for expected_text in [
        "not analyzer-discovered",
        "not automatic repair",
        "not witness execution",
        "not source editing",
        "not proof",
        "not policy gating",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected_text) {
            return Err(format!(
                "{context} trust_boundary must include `{expected_text}`"
            ));
        }
    }
    Ok(ManualRepairQueueEntryProjection {
        id: expected.id.clone(),
        bucket: bucket.to_string(),
        bucket_reason: bucket_reason.to_string(),
        agent_handoff: agent_handoff.clone(),
        trust_boundary: boundary.to_string(),
    })
}

fn check_tokmd_packets_artifact(
    dir: &Path,
    manual_candidates: &ManualCandidateIndexProjection,
    manual_repair_queue: &ManualRepairQueueProjection,
) -> Result<(), String> {
    let path = dir.join("tokmd-packets.json");
    let value = super::parse_json_file(&path)?;
    let comment_plan = super::parse_json_file(&dir.join("comment-plan.json"))?;
    let comment_plan_projection = tokmd_comment_plan_projection(&comment_plan)?;
    super::require_json_str(&value, "schema", "tokmd.packets/v1", "tokmd-packets.json")?;
    super::require_json_str(
        &value,
        "schema_version",
        "tokmd-packets/v1",
        "tokmd-packets.json",
    )?;
    super::require_json_str(&value, "tool", "unsafe-review", "tokmd-packets.json")?;
    super::require_json_str(&value, "mode", "tokmd_packet_bundle", "tokmd-packets.json")?;
    super::require_json_str(&value, "source", "first_pr", "tokmd-packets.json")?;
    super::require_json_str(&value, "policy", "advisory", "tokmd-packets.json")?;
    super::require_non_empty_json_str(&value, "tool_version", "tokmd-packets.json")?;

    let renderer = value
        .get("renderer")
        .ok_or_else(|| "tokmd-packets.json is missing renderer".to_string())?;
    if renderer
        .get("tokmd_run")
        .and_then(serde_json::Value::as_bool)
        != Some(false)
    {
        return Err("tokmd-packets.json renderer.tokmd_run must be false".to_string());
    }
    require_projected_static_string_array(
        renderer,
        "available_presets",
        TOKMD_PACKET_PRESETS,
        "tokmd-packets.json renderer",
    )?;
    let status =
        super::require_non_empty_json_str(renderer, "presets_status", "tokmd-packets.json")?;
    if !super::text_contains_ignore_ascii_case(status, "did not render tokmd output") {
        return Err(
            "tokmd-packets.json renderer.presets_status must say tokmd output was not rendered"
                .to_string(),
        );
    }

    require_tokmd_summary_count(
        &value,
        "manual_candidates",
        manual_candidates.count,
        "tokmd-packets.json",
    )?;
    require_tokmd_summary_count(
        &value,
        "packets",
        manual_candidates.count,
        "tokmd-packets.json",
    )?;
    require_tokmd_summary_count(&value, "analyzer_discovered", 0, "tokmd-packets.json")?;
    let evidence_refs = manual_candidates
        .candidates
        .iter()
        .map(|candidate| candidate.evidence_refs)
        .sum::<usize>();
    require_tokmd_summary_count(
        &value,
        "external_evidence_refs",
        evidence_refs,
        "tokmd-packets.json",
    )?;
    require_summary_count_map(
        &value,
        "/summary/operation_families",
        &manual_candidates.operation_families,
        "tokmd-packets.json summary.operation_families",
    )?;
    require_summary_count_map(
        &value,
        "/summary/evidence_kinds",
        &manual_candidates.evidence_kinds,
        "tokmd-packets.json summary.evidence_kinds",
    )?;
    require_tokmd_summary_count(
        &value,
        "with_proof_mode",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.proof_mode.is_some())
            .count(),
        "tokmd-packets.json",
    )?;
    require_tokmd_summary_count(
        &value,
        "with_fix_boundary",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.fix_boundary.is_some())
            .count(),
        "tokmd-packets.json",
    )?;
    require_tokmd_summary_count(
        &value,
        "with_pr_aperture",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.pr_aperture.is_some())
            .count(),
        "tokmd-packets.json",
    )?;
    require_tokmd_summary_count(
        &value,
        "with_oracle_map",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.oracle_map.is_some())
            .count(),
        "tokmd-packets.json",
    )?;
    require_tokmd_summary_count(
        &value,
        "with_stable_byte_source_class",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.stable_byte_source_class().is_some())
            .count(),
        "tokmd-packets.json",
    )?;
    let with_stable_byte_seed = super::json_usize_at(
        &value,
        "/summary/with_stable_byte_seed",
        "tokmd-packets.json",
    )?;
    check_tokmd_packet_inputs(&value, with_stable_byte_seed, &comment_plan_projection)?;

    let packets = super::json_array_at(&value, "/packets", "tokmd-packets.json")?;
    if packets.len() != manual_candidates.count {
        return Err(format!(
            "tokmd-packets.json packets has {} entrie(s), expected {}",
            packets.len(),
            manual_candidates.count
        ));
    }
    let packet_seed_count = packets
        .iter()
        .filter(|packet| packet.get("stable_byte_seed").is_some())
        .count();
    if packet_seed_count != with_stable_byte_seed {
        return Err(format!(
            "tokmd-packets.json summary.with_stable_byte_seed is {with_stable_byte_seed}, expected {packet_seed_count}"
        ));
    }
    if manual_repair_queue.entries.len() != manual_candidates.count {
        return Err(format!(
            "manual-repair-queue.json queue has {} entrie(s), expected {}",
            manual_repair_queue.entries.len(),
            manual_candidates.count
        ));
    }
    for (index, ((entry, expected), expected_repair)) in packets
        .iter()
        .zip(&manual_candidates.candidates)
        .zip(&manual_repair_queue.entries)
        .enumerate()
    {
        check_tokmd_packet_entry(entry, expected, expected_repair, index)?;
    }

    let boundary =
        super::require_non_empty_json_str(&value, "trust_boundary", "tokmd-packets.json")?;
    for expected in [
        "formatting inputs only",
        "not analyzer-discovered ReviewCards",
        "not policy inputs",
        "not a proof of UB",
        "not a proof of memory safety",
        "not UB-free status",
        "not Miri-clean status",
        "not repair success",
        "not policy readiness",
        "did not run tokmd",
        "witnesses",
        "post comments",
        "edit source",
        "enforce blocking policy",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "tokmd-packets.json trust_boundary must include `{expected}`"
            ));
        }
    }
    require_site_execution_boundary_text(boundary, "tokmd-packets.json trust_boundary")?;
    Ok(())
}

fn require_tokmd_summary_count(
    value: &serde_json::Value,
    field: &str,
    expected: usize,
    context: &str,
) -> Result<(), String> {
    let pointer = format!("/summary/{field}");
    let actual = super::json_usize_at(value, &pointer, context)?;
    if actual != expected {
        return Err(format!(
            "{context} summary.{field} is {actual}, expected {expected}"
        ));
    }
    Ok(())
}

fn check_tokmd_packet_inputs(
    value: &serde_json::Value,
    with_stable_byte_seed: usize,
    comment_plan: &TokmdCommentPlanProjection,
) -> Result<(), String> {
    for field in ["manual-candidates.json", "manual-repair-queue.json"] {
        let input = value
            .pointer(&format!("/inputs/{field}"))
            .ok_or_else(|| format!("tokmd-packets.json inputs is missing `{field}`"))?;
        if input.get("included").and_then(serde_json::Value::as_bool) != Some(true) {
            return Err(format!(
                "tokmd-packets.json inputs.{field}.included must be true"
            ));
        }
        super::require_non_empty_json_str(input, "relationship", "tokmd-packets.json inputs")?;
    }
    for field in [
        "cards.json",
        "witness-plan.md",
        "receipt-audit.md",
        "repair-queue.json",
    ] {
        let input = value
            .pointer(&format!("/inputs/{field}"))
            .ok_or_else(|| format!("tokmd-packets.json inputs is missing `{field}`"))?;
        if input.get("included").and_then(serde_json::Value::as_bool) != Some(false) {
            return Err(format!(
                "tokmd-packets.json inputs.{field}.included must be false"
            ));
        }
        super::require_non_empty_json_str(input, "limitation", "tokmd-packets.json inputs")?;
    }
    check_tokmd_comment_plan_input(value, comment_plan)?;
    let seed_input = value
        .pointer("/inputs/stable-byte seed ledger")
        .ok_or_else(|| {
            "tokmd-packets.json inputs is missing `stable-byte seed ledger`".to_string()
        })?;
    let seed_included = seed_input
        .get("included")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| {
            "tokmd-packets.json inputs.stable-byte seed ledger.included must be a bool".to_string()
        })?;
    let limitation =
        super::require_non_empty_json_str(seed_input, "limitation", "tokmd-packets.json inputs")?;
    if seed_included {
        super::require_non_empty_json_str(
            seed_input,
            "path",
            "tokmd-packets.json inputs.stable-byte seed ledger",
        )?;
        super::require_non_empty_json_str(
            seed_input,
            "relationship",
            "tokmd-packets.json inputs.stable-byte seed ledger",
        )?;
        let matched = super::json_usize_at(
            seed_input,
            "/matched_manual_candidates",
            "tokmd-packets.json inputs.stable-byte seed ledger",
        )?;
        if matched != with_stable_byte_seed {
            return Err(format!(
                "tokmd-packets.json inputs.stable-byte seed ledger matched_manual_candidates is {matched}, expected {with_stable_byte_seed}"
            ));
        }
        let rows = super::json_usize_at(
            seed_input,
            "/rows",
            "tokmd-packets.json inputs.stable-byte seed ledger",
        )?;
        if rows < matched {
            return Err(format!(
                "tokmd-packets.json inputs.stable-byte seed ledger rows is {rows}, expected at least {matched}"
            ));
        }
        for expected in [
            "advisory workflow metadata",
            "not analyzer-discovered",
            "not proof",
            "not policy-ready",
            "not rendered tokmd output",
        ] {
            if !super::text_contains_ignore_ascii_case(limitation, expected) {
                return Err(format!(
                    "tokmd-packets.json inputs.stable-byte seed ledger limitation must include `{expected}`"
                ));
            }
        }
    } else if !super::text_contains_ignore_ascii_case(
        limitation,
        "packet-local stable_byte.ledger_state",
    ) {
        return Err(
            "tokmd-packets.json inputs.stable-byte seed ledger limitation must mention packet-local stable_byte.ledger_state when the ledger is absent".to_string(),
        );
    }
    Ok(())
}

struct TokmdCommentPlanProjection {
    selected_count: usize,
    not_selected_count: usize,
    budget: usize,
    reason: String,
    reason_code: String,
    selected_reason_codes: BTreeMap<String, usize>,
    not_selected_reason_codes: BTreeMap<String, usize>,
}

fn tokmd_comment_plan_projection(
    comment_plan: &serde_json::Value,
) -> Result<TokmdCommentPlanProjection, String> {
    let selected_count =
        super::json_usize_at(comment_plan, "/summary/selected_count", "comment-plan.json")?;
    let not_selected_count = super::json_usize_at(
        comment_plan,
        "/summary/not_selected_count",
        "comment-plan.json",
    )?;
    let budget = super::json_usize_at(comment_plan, "/summary/budget", "comment-plan.json")?;
    let summary = comment_plan
        .get("summary")
        .ok_or_else(|| "comment-plan.json is missing summary".to_string())?;
    let reason = super::require_non_empty_json_str(summary, "reason", "comment-plan.json summary")?
        .to_string();
    let reason_code =
        super::require_non_empty_json_str(summary, "reason_code", "comment-plan.json summary")?
            .to_string();
    Ok(TokmdCommentPlanProjection {
        selected_count,
        not_selected_count,
        budget,
        reason,
        reason_code,
        selected_reason_codes: tokmd_comment_plan_reason_counts(
            comment_plan,
            "/comments",
            "selection_reason_code",
            "comment-plan.json comments",
        )?,
        not_selected_reason_codes: tokmd_comment_plan_reason_counts(
            comment_plan,
            "/not_selected",
            "reason_code",
            "comment-plan.json not_selected",
        )?,
    })
}

fn tokmd_comment_plan_reason_counts(
    comment_plan: &serde_json::Value,
    pointer: &str,
    field: &str,
    context: &str,
) -> Result<BTreeMap<String, usize>, String> {
    let Some(entries) = comment_plan.pointer(pointer) else {
        return Ok(BTreeMap::new());
    };
    let Some(entries) = entries.as_array() else {
        return Err(format!("{context} must be an array"));
    };
    let mut counts = BTreeMap::new();
    for entry in entries {
        let value = super::require_non_empty_json_str(entry, field, context)?;
        *counts.entry(value.to_string()).or_insert(0) += 1;
    }
    Ok(counts)
}

fn check_tokmd_comment_plan_input(
    value: &serde_json::Value,
    comment_plan: &TokmdCommentPlanProjection,
) -> Result<(), String> {
    let input = value
        .pointer("/inputs/comment-plan.json")
        .ok_or_else(|| "tokmd-packets.json inputs is missing `comment-plan.json`".to_string())?;
    if input.get("included").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err(
            "tokmd-packets.json inputs.comment-plan.json.included must be true".to_string(),
        );
    }
    let relationship =
        super::require_non_empty_json_str(input, "relationship", "tokmd-packets.json inputs")?;
    for expected in [
        "ReviewCard-only",
        "review budget",
        "manual candidates are not selected",
    ] {
        if !super::text_contains_ignore_ascii_case(relationship, expected) {
            return Err(format!(
                "tokmd-packets.json inputs.comment-plan.json.relationship must include `{expected}`"
            ));
        }
    }
    let context = "tokmd-packets.json inputs.comment-plan.json";
    let selected = super::json_usize_at(input, "/summary/selected_count", context)?;
    if selected != comment_plan.selected_count {
        return Err(format!(
            "{context} summary.selected_count is {selected}, expected {}",
            comment_plan.selected_count
        ));
    }
    let not_selected = super::json_usize_at(input, "/summary/not_selected_count", context)?;
    if not_selected != comment_plan.not_selected_count {
        return Err(format!(
            "{context} summary.not_selected_count is {not_selected}, expected {}",
            comment_plan.not_selected_count
        ));
    }
    let budget = super::json_usize_at(input, "/summary/budget", context)?;
    if budget != comment_plan.budget {
        return Err(format!(
            "{context} summary.budget is {budget}, expected {}",
            comment_plan.budget
        ));
    }
    let summary = input
        .get("summary")
        .ok_or_else(|| format!("{context} is missing summary"))?;
    let reason = super::require_non_empty_json_str(summary, "reason", context)?;
    require_expected_value(
        reason,
        &comment_plan.reason,
        &format!("{context} summary.reason"),
    )?;
    let reason_code = super::require_non_empty_json_str(summary, "reason_code", context)?;
    require_expected_value(
        reason_code,
        &comment_plan.reason_code,
        &format!("{context} summary.reason_code"),
    )?;
    require_summary_count_map(
        input,
        "/selected_reason_codes",
        &comment_plan.selected_reason_codes,
        "tokmd-packets.json inputs.comment-plan.json selected_reason_codes",
    )?;
    require_summary_count_map(
        input,
        "/not_selected_reason_codes",
        &comment_plan.not_selected_reason_codes,
        "tokmd-packets.json inputs.comment-plan.json not_selected_reason_codes",
    )?;
    let boundary =
        super::require_non_empty_json_str(input, "trust_boundary", "tokmd-packets.json inputs")?;
    for expected in [
        "plan-only",
        "did not post comments",
        "manual candidates",
        "did not run witnesses",
        "policy decisions",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "tokmd-packets.json inputs.comment-plan.json.trust_boundary must include `{expected}`"
            ));
        }
    }
    Ok(())
}

fn check_tokmd_packet_entry(
    entry: &serde_json::Value,
    expected: &ManualCandidateProjection,
    expected_repair: &ManualRepairQueueEntryProjection,
    index: usize,
) -> Result<(), String> {
    let context = format!("tokmd-packets.json packets[{index}]");
    require_projected_str(entry, "id", &expected.id, &context)?;
    require_projected_str(entry, "title", &expected.title, &context)?;
    super::require_json_str(entry, "source", "manual", &context)?;
    super::require_json_str(entry, "packet_kind", "manual_candidate", &context)?;
    if entry.get("manual_candidate") != Some(&serde_json::Value::Bool(true)) {
        return Err(format!("{context} manual_candidate must be true"));
    }
    if entry.get("analyzer_discovered") != Some(&serde_json::Value::Bool(false)) {
        return Err(format!("{context} analyzer_discovered must be false"));
    }
    require_projected_static_string_array(entry, "tokmd_presets", TOKMD_PACKET_PRESETS, &context)?;
    require_projected_optional_str(
        entry,
        "stable_byte_source_class",
        &expected.stable_byte_source_class(),
        &context,
    )?;
    require_projected_optional_str(
        entry,
        "ledger_state",
        &expected.stable_byte_ledger_state,
        &context,
    )?;
    check_tokmd_ledger_state_limitation(entry, expected, &context)?;
    require_projected_optional_json_value(entry, "stable_byte", &expected.stable_byte, &context)?;
    if let Some(seed) = entry.get("stable_byte_seed") {
        check_tokmd_stable_byte_seed(seed, expected, &context)?;
    }

    let target = entry
        .get("target")
        .ok_or_else(|| format!("{context} is missing target"))?;
    require_manual_candidate_target_projection(target, expected, &context)?;

    let route = entry
        .get("route")
        .ok_or_else(|| format!("{context} is missing route"))?;
    require_projected_str(route, "safe_caller", &expected.safe_caller, &context)?;
    require_projected_str(
        route,
        "unsafe_operation",
        &expected.unsafe_operation,
        &context,
    )?;
    require_projected_str(
        route,
        "operation_family",
        &expected.operation_family,
        &context,
    )?;
    require_projected_str(entry, "invariant_at_risk", &expected.invariant, &context)?;

    let evidence = super::json_array_at(entry, "/external_evidence", &context)?;
    if evidence.len() != expected.evidence.len() {
        return Err(format!(
            "{context} external_evidence has {} entrie(s), expected {}",
            evidence.len(),
            expected.evidence.len()
        ));
    }
    for (evidence_index, (actual, expected_evidence)) in
        evidence.iter().zip(&expected.evidence).enumerate()
    {
        let evidence_context = format!("{context} external_evidence[{evidence_index}]");
        require_projected_str(actual, "kind", &expected_evidence.kind, &evidence_context)?;
        require_projected_optional_str(actual, "path", &expected_evidence.path, &evidence_context)?;
        require_projected_optional_str(
            actual,
            "summary",
            &expected_evidence.summary,
            &evidence_context,
        )?;
        require_projected_optional_str(
            actual,
            "command",
            &expected_evidence.command,
            &evidence_context,
        )?;
        require_projected_optional_str(
            actual,
            "limitation",
            &expected_evidence.limitation,
            &evidence_context,
        )?;
    }

    require_projected_optional_string_array(entry, "fix_options", &expected.fix_options, &context)?;
    require_projected_optional_string_array(
        entry,
        "test_targets",
        &expected.test_targets,
        &context,
    )?;
    require_projected_optional_string_array(
        entry,
        "do_not_touch",
        &expected.do_not_touch,
        &context,
    )?;
    require_projected_optional_proof_mode(entry, "proof_mode", &expected.proof_mode, &context)?;
    require_projected_optional_str(entry, "fix_boundary", &expected.fix_boundary, &context)?;
    require_projected_optional_str(entry, "pr_aperture", &expected.pr_aperture, &context)?;
    require_projected_optional_json_value(entry, "oracle_map", &expected.oracle_map, &context)?;
    let handoff = entry
        .get("implementer_handoff")
        .ok_or_else(|| format!("{context} is missing implementer_handoff"))?;
    if handoff != &expected.implementer_handoff {
        return Err(format!(
            "{context} implementer_handoff must match manual-candidates.json candidate `{}` implementer_handoff",
            expected.id
        ));
    }
    let repair_item = entry
        .get("manual_repair_queue_item")
        .ok_or_else(|| format!("{context} is missing manual_repair_queue_item"))?;
    check_tokmd_manual_repair_queue_item(repair_item, expected_repair, &context)?;
    check_tokmd_preset_inputs(entry, expected, expected_repair, &context)?;
    let commands = entry
        .get("commands")
        .ok_or_else(|| format!("{context} is missing commands"))?;
    require_manual_command(
        commands,
        "explain",
        "unsafe-review explain",
        &expected.id,
        &context,
    )?;
    require_manual_command(
        commands,
        "context_json",
        "unsafe-review context",
        &expected.id,
        &context,
    )?;
    require_manual_command(
        commands,
        "witness_plan",
        "unsafe-review candidate witness-plan",
        &expected.id,
        &context,
    )?;
    let missing_inputs = require_non_empty_string_array(entry, "missing_inputs", &context)?;
    for expected_input in ["ReviewCard projection", "receipt audit JSON"] {
        if !missing_inputs.iter().any(|input| input == expected_input) {
            return Err(format!(
                "{context} missing_inputs must include `{expected_input}`"
            ));
        }
    }
    let has_missing_stable_byte_ledger = missing_inputs
        .iter()
        .any(|input| input == "stable-byte ledger state");
    if expected.stable_byte_ledger_state.is_some() && has_missing_stable_byte_ledger {
        return Err(format!(
            "{context} missing_inputs must not include `stable-byte ledger state` when packet-local ledger_state is present"
        ));
    }
    if expected.stable_byte_ledger_state.is_none() && !has_missing_stable_byte_ledger {
        return Err(format!(
            "{context} missing_inputs must include `stable-byte ledger state` when packet-local ledger_state is absent"
        ));
    }
    let has_missing_stable_byte_seed_row = missing_inputs
        .iter()
        .any(|input| input == "stable-byte seed row");
    if entry.get("stable_byte_seed").is_some() && has_missing_stable_byte_seed_row {
        return Err(format!(
            "{context} missing_inputs must not include `stable-byte seed row` when stable_byte_seed is present"
        ));
    }
    let boundary = super::require_non_empty_json_str(entry, "trust_boundary", &context)?;
    for expected_text in [
        "not analyzer-discovered",
        "not tokmd output",
        "not automatic repair",
        "not witness execution",
        "not source editing",
        "not proof",
        "not policy gating",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected_text) {
            return Err(format!(
                "{context} trust_boundary must include `{expected_text}`"
            ));
        }
    }
    Ok(())
}

fn check_tokmd_ledger_state_limitation(
    entry: &serde_json::Value,
    expected: &ManualCandidateProjection,
    context: &str,
) -> Result<(), String> {
    let ledger_limitation =
        super::require_non_empty_json_str(entry, "ledger_state_limitation", context)?;
    let has_stable_byte_seed = entry.get("stable_byte_seed").is_some();
    if has_stable_byte_seed
        && super::text_contains_ignore_ascii_case(
            ledger_limitation,
            "external seed ledger rows are not imported",
        )
    {
        return Err(format!(
            "{context} ledger_state_limitation must not say external seed ledger rows are not imported when stable_byte_seed is projected"
        ));
    }
    let expected_ledger_limitation = if has_stable_byte_seed {
        "joined seed row"
    } else if expected.stable_byte_ledger_state.is_some() {
        "packet-local manual candidate metadata"
    } else {
        "future seed JSON export"
    };
    if !super::text_contains_ignore_ascii_case(ledger_limitation, expected_ledger_limitation) {
        return Err(format!(
            "{context} ledger_state_limitation must mention `{expected_ledger_limitation}`"
        ));
    }
    if has_stable_byte_seed
        && expected.stable_byte_ledger_state.is_some()
        && !super::text_contains_ignore_ascii_case(
            ledger_limitation,
            "packet-local manual candidate metadata",
        )
    {
        return Err(format!(
            "{context} ledger_state_limitation must mention `packet-local manual candidate metadata` when packet-local ledger_state is present"
        ));
    }
    Ok(())
}

fn check_tokmd_preset_inputs(
    entry: &serde_json::Value,
    expected: &ManualCandidateProjection,
    expected_repair: &ManualRepairQueueEntryProjection,
    context: &str,
) -> Result<(), String> {
    let inputs = entry
        .get("preset_inputs")
        .ok_or_else(|| format!("{context} is missing preset_inputs"))?;
    for preset in TOKMD_PACKET_PRESETS {
        let preset_value = inputs
            .get(preset)
            .ok_or_else(|| format!("{context} preset_inputs is missing `{preset}`"))?;
        super::require_non_empty_json_str(
            preset_value,
            "audience",
            &format!("{context} preset_inputs.{preset}"),
        )?;
        require_projected_str(
            preset_value,
            "candidate_id",
            &expected.id,
            &format!("{context} preset_inputs.{preset}"),
        )?;
    }

    let handoff = &inputs["bun-ub-handoff"];
    let handoff_context = format!("{context} preset_inputs.bun-ub-handoff");
    require_projected_optional_str(
        handoff,
        "stable_byte_family",
        &expected.stable_byte_source_class(),
        &handoff_context,
    )?;
    require_projected_str(
        handoff,
        "invariant_at_risk",
        &expected.invariant,
        &handoff_context,
    )?;
    require_projected_str(
        handoff,
        "safe_js_caller_route",
        &expected.safe_caller,
        &handoff_context,
    )?;
    require_tokmd_rust_native_seam(handoff, expected, &handoff_context)?;
    let handoff_target = handoff
        .get("target")
        .ok_or_else(|| format!("{handoff_context} is missing target"))?;
    require_manual_candidate_target_projection(handoff_target, expected, &handoff_context)?;
    require_projected_optional_proof_mode(
        handoff,
        "proof_mode",
        &expected.proof_mode,
        &handoff_context,
    )?;
    require_tokmd_required_proof_action(handoff, expected, &handoff_context)?;
    require_tokmd_evidence_projection(handoff, expected, &handoff_context)?;
    require_projected_optional_str(
        handoff,
        "fix_boundary",
        &expected.fix_boundary,
        &handoff_context,
    )?;
    require_projected_optional_str(
        handoff,
        "pr_aperture",
        &expected.pr_aperture,
        &handoff_context,
    )?;
    require_projected_optional_string_array(
        handoff,
        "test_or_witness_targets",
        &expected.test_targets,
        &handoff_context,
    )?;
    require_projected_optional_string_array(
        handoff,
        "do_not_touch",
        &expected.do_not_touch,
        &handoff_context,
    )?;
    require_projected_optional_str(
        handoff,
        "ledger_state",
        &expected.stable_byte_ledger_state,
        &handoff_context,
    )?;
    super::require_non_empty_json_str(handoff, "next_action", &handoff_context)?;
    require_tokmd_stop_line_projection(handoff, expected, &handoff_context)?;

    let pr_body = &inputs["bun-ub-pr-body"];
    let pr_body_context = format!("{context} preset_inputs.bun-ub-pr-body");
    require_projected_str(
        pr_body,
        "problem_statement",
        &expected.title,
        &pr_body_context,
    )?;
    require_projected_str(
        pr_body,
        "risk_statement",
        &expected.invariant,
        &pr_body_context,
    )?;
    require_projected_optional_json_value(
        pr_body,
        "compatibility_oracle",
        &expected.oracle_map,
        &pr_body_context,
    )?;
    require_projected_optional_string_array(
        pr_body,
        "tests",
        &expected.test_targets,
        &pr_body_context,
    )?;
    require_projected_optional_string_array(
        pr_body,
        "non_goals",
        &expected.do_not_touch,
        &pr_body_context,
    )?;
    require_tokmd_claims_not_made(pr_body, &pr_body_context)?;

    let ledger = &inputs["bun-ub-ledger-note"];
    let ledger_context = format!("{context} preset_inputs.bun-ub-ledger-note");
    require_projected_optional_str(
        ledger,
        "current_ledger_state",
        &expected.stable_byte_ledger_state,
        &ledger_context,
    )?;
    let transition =
        super::require_non_empty_json_str(ledger, "state_transition", &ledger_context)?;
    if !super::text_contains_ignore_ascii_case(transition, "not requested") {
        return Err(format!(
            "{ledger_context} state_transition must say no transition was requested"
        ));
    }
    require_tokmd_evidence_projection(ledger, expected, &ledger_context)?;
    require_projected_optional_string_array(
        ledger,
        "remaining_outside_aperture",
        &expected.do_not_touch,
        &ledger_context,
    )?;
    let ledger_boundary =
        super::require_non_empty_json_str(ledger, "trust_boundary", &ledger_context)?;
    for expected_text in ["workflow metadata", "not proof", "policy readiness"] {
        if !super::text_contains_ignore_ascii_case(ledger_boundary, expected_text) {
            return Err(format!(
                "{ledger_context} trust_boundary must include `{expected_text}`"
            ));
        }
    }

    let review_map = &inputs["bun-ub-review-map"];
    let review_map_context = format!("{context} preset_inputs.bun-ub-review-map");
    require_projected_str(
        review_map,
        "safe_js_caller_route",
        &expected.safe_caller,
        &review_map_context,
    )?;
    require_projected_optional_json_value(
        review_map,
        "oracle_map",
        &expected.oracle_map,
        &review_map_context,
    )?;
    let comment_plan = review_map
        .get("comment_plan")
        .ok_or_else(|| format!("{review_map_context} is missing comment_plan"))?;
    let relationship =
        super::require_non_empty_json_str(comment_plan, "relationship", &review_map_context)?;
    for expected_text in ["ReviewCard-only", "manual candidates are not selected"] {
        if !super::text_contains_ignore_ascii_case(relationship, expected_text) {
            return Err(format!(
                "{review_map_context} comment_plan.relationship must include `{expected_text}`"
            ));
        }
    }
    let repair_queue = review_map
        .get("repair_queue")
        .ok_or_else(|| format!("{review_map_context} is missing repair_queue"))?;
    check_tokmd_manual_repair_queue_item(repair_queue, expected_repair, &review_map_context)?;
    let no_posting = super::require_non_empty_json_str(
        review_map,
        "explicit_no_posting_boundary",
        &review_map_context,
    )?;
    if !super::text_contains_ignore_ascii_case(no_posting, "did not post comments") {
        return Err(format!(
            "{review_map_context} explicit_no_posting_boundary must say comments were not posted"
        ));
    }

    let next_pick = &inputs["bun-ub-next-pick"];
    let next_pick_context = format!("{context} preset_inputs.bun-ub-next-pick");
    require_projected_optional_proof_mode(
        next_pick,
        "proof_mode",
        &expected.proof_mode,
        &next_pick_context,
    )?;
    require_tokmd_required_proof_action(next_pick, expected, &next_pick_context)?;
    require_projected_optional_string_array(
        next_pick,
        "non_goals",
        &expected.do_not_touch,
        &next_pick_context,
    )?;
    super::require_non_empty_json_str(next_pick, "next_action", &next_pick_context)?;
    let next_boundary =
        super::require_non_empty_json_str(next_pick, "trust_boundary", &next_pick_context)?;
    for expected_text in ["routing metadata", "does not rank", "claim proof"] {
        if !super::text_contains_ignore_ascii_case(next_boundary, expected_text) {
            return Err(format!(
                "{next_pick_context} trust_boundary must include `{expected_text}`"
            ));
        }
    }

    let boundary = super::require_non_empty_json_str(inputs, "trust_boundary", context)?;
    for expected_text in [
        "copy-only formatting inputs",
        "did not run tokmd",
        "post comments",
        "execute witnesses",
        "edit source",
        "prove UB",
        "policy decisions",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected_text) {
            return Err(format!(
                "{context} preset_inputs.trust_boundary must include `{expected_text}`"
            ));
        }
    }
    Ok(())
}

fn require_site_execution_boundary_text(text: &str, context: &str) -> Result<(), String> {
    if ["not site-execution proof", "not a site-execution claim"]
        .iter()
        .any(|expected| super::text_contains_ignore_ascii_case(text, expected))
    {
        return Ok(());
    }
    Err(format!(
        "{context} must include site-execution boundary wording"
    ))
}

fn require_tokmd_rust_native_seam(
    value: &serde_json::Value,
    expected: &ManualCandidateProjection,
    context: &str,
) -> Result<(), String> {
    let actual = super::require_non_empty_json_str(value, "rust_native_seam", context)?;
    if actual == expected.location_text {
        return Ok(());
    }
    if let Some(stable_byte) = &expected.stable_byte
        && let Some(sink) = stable_byte.get("sink").and_then(serde_json::Value::as_str)
        && actual == sink
    {
        return Ok(());
    }
    Err(format!(
        "{context} rust_native_seam must match stable_byte.sink or location_text"
    ))
}

fn require_tokmd_required_proof_action(
    value: &serde_json::Value,
    expected: &ManualCandidateProjection,
    context: &str,
) -> Result<(), String> {
    let action = super::require_non_empty_json_str(value, "required_proof_action", context)?;
    let expected_text = match expected
        .proof_mode
        .as_ref()
        .map(|proof_mode| proof_mode.kind.as_str())
    {
        Some("observable-red-green") => "system-Bun red",
        Some("mutation-plus-miri") => "Miri/model",
        Some("source-route-only") => "source inspection alone",
        Some("helper-gated") => "helper semantics",
        _ => "proof mode",
    };
    if !super::text_contains_ignore_ascii_case(action, expected_text) {
        return Err(format!(
            "{context} required_proof_action must include `{expected_text}`"
        ));
    }
    Ok(())
}

fn require_tokmd_stop_line_projection(
    handoff: &serde_json::Value,
    expected: &ManualCandidateProjection,
    context: &str,
) -> Result<(), String> {
    let expected_stop_line = expected
        .pr_aperture
        .as_ref()
        .map(|aperture| format!("stop at PR aperture: {aperture}"))
        .unwrap_or_else(|| "stop before broadening into unrelated unsafe sites".to_string());
    require_projected_str(handoff, "stop_line", &expected_stop_line, context)
}

fn require_tokmd_evidence_projection(
    value: &serde_json::Value,
    expected: &ManualCandidateProjection,
    context: &str,
) -> Result<(), String> {
    let evidence = super::json_array_at(value, "/current_evidence", context)
        .or_else(|_| super::json_array_at(value, "/evidence_or_receipt", context))?;
    if evidence.len() != expected.evidence.len() {
        return Err(format!(
            "{context} evidence projection has {} entrie(s), expected {}",
            evidence.len(),
            expected.evidence.len()
        ));
    }
    for (index, (actual, expected_evidence)) in evidence.iter().zip(&expected.evidence).enumerate()
    {
        let evidence_context = format!("{context} evidence[{index}]");
        require_projected_str(actual, "kind", &expected_evidence.kind, &evidence_context)?;
        require_projected_optional_str(actual, "path", &expected_evidence.path, &evidence_context)?;
        require_projected_optional_str(
            actual,
            "summary",
            &expected_evidence.summary,
            &evidence_context,
        )?;
        require_projected_optional_str(
            actual,
            "command",
            &expected_evidence.command,
            &evidence_context,
        )?;
        require_projected_optional_str(
            actual,
            "limitation",
            &expected_evidence.limitation,
            &evidence_context,
        )?;
    }
    Ok(())
}

fn require_tokmd_claims_not_made(value: &serde_json::Value, context: &str) -> Result<(), String> {
    let claims = require_non_empty_string_array(value, "claims_not_made", context)?;
    for expected_claim in [
        "not proof of UB",
        "not proof of memory safety",
        "not UB-free status",
        "not Miri-clean status",
        "not site-execution proof",
        "not calibrated precision or recall",
        "not policy readiness",
        "not automatic repair",
    ] {
        if !claims.iter().any(|claim| claim == expected_claim) {
            return Err(format!(
                "{context} claims_not_made must include `{expected_claim}`"
            ));
        }
    }
    Ok(())
}

fn check_tokmd_stable_byte_seed(
    seed: &serde_json::Value,
    expected: &ManualCandidateProjection,
    context: &str,
) -> Result<(), String> {
    let context = format!("{context} stable_byte_seed");
    for field in [
        "source",
        "seed_id",
        "ledger_state",
        "candidate_family",
        "surface",
        "manual_candidate",
        "safe_js_caller",
        "rust_native_sink",
        "proof_mode",
        "suggested_first_pr",
        "manual_candidate_pr_aperture",
        "owner_lane",
    ] {
        super::require_non_empty_json_str(seed, field, &context)?;
    }
    require_non_empty_string_array(seed, "triage_labels", &context)?;
    require_projected_optional_str(
        seed,
        "candidate_family",
        &expected.stable_byte_source_class(),
        &context,
    )?;
    require_projected_optional_str(
        seed,
        "ledger_state",
        &expected.stable_byte_ledger_state,
        &context,
    )?;
    require_stable_byte_seed_projection(seed, "safe_js_caller", expected, "source", &context)?;
    require_stable_byte_seed_projection(seed, "rust_native_sink", expected, "sink", &context)?;
    require_projected_optional_str(
        seed,
        "manual_candidate_pr_aperture",
        &expected.pr_aperture,
        &context,
    )?;
    if let Some(proof_mode) = &expected.proof_mode {
        require_projected_str(seed, "proof_mode", &proof_mode.kind, &context)?;
    }
    let consistency = seed
        .get("candidate_consistency")
        .ok_or_else(|| format!("{context} is missing candidate_consistency"))?;
    for field in [
        "stable_byte_class_matches_manual_candidate",
        "proof_mode_matches_manual_candidate",
        "ledger_state_matches_manual_candidate",
        "safe_js_caller_matches_manual_candidate",
        "rust_native_sink_matches_manual_candidate",
        "suggested_first_pr_has_manual_candidate_pr_aperture",
    ] {
        if consistency.get(field).and_then(serde_json::Value::as_bool) != Some(true) {
            return Err(format!(
                "{context} candidate_consistency.{field} must be true"
            ));
        }
    }
    let boundary = super::require_non_empty_json_str(seed, "trust_boundary", &context)?;
    for expected_text in [
        "advisory workflow metadata",
        "not analyzer discovery",
        "not witness execution",
        "not proof",
        "not policy readiness",
        "not rendered tokmd output",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected_text) {
            return Err(format!(
                "{context} trust_boundary must include `{expected_text}`"
            ));
        }
    }
    Ok(())
}

fn check_tokmd_manual_repair_queue_item(
    item: &serde_json::Value,
    expected: &ManualRepairQueueEntryProjection,
    context: &str,
) -> Result<(), String> {
    let context = format!("{context} manual_repair_queue_item");
    super::require_json_str(item, "artifact", "manual-repair-queue.json", &context)?;
    require_projected_str(item, "id", &expected.id, &context)?;
    require_projected_str(item, "bucket", &expected.bucket, &context)?;
    require_projected_str(item, "bucket_reason", &expected.bucket_reason, &context)?;
    let agent_handoff = item
        .get("agent_handoff")
        .ok_or_else(|| format!("{context} is missing agent_handoff"))?;
    if agent_handoff != &expected.agent_handoff {
        return Err(format!(
            "{context} agent_handoff must match manual-repair-queue.json entry `{}` agent_handoff",
            expected.id
        ));
    }
    require_projected_str(item, "trust_boundary", &expected.trust_boundary, &context)?;
    Ok(())
}

fn require_projected_static_string_array(
    value: &serde_json::Value,
    field: &str,
    expected: &[&str],
    context: &str,
) -> Result<(), String> {
    let actual = require_non_empty_string_array(value, field, context)?;
    if actual != expected {
        return Err(format!(
            "{context} {field} is {actual:?}, expected {expected:?}"
        ));
    }
    Ok(())
}

fn require_stable_byte_seed_projection(
    seed: &serde_json::Value,
    seed_field: &str,
    expected: &ManualCandidateProjection,
    stable_byte_field: &str,
    context: &str,
) -> Result<(), String> {
    let actual = super::require_non_empty_json_str(seed, seed_field, context)?;
    let expected_value = expected_stable_byte_field(expected, stable_byte_field, context)?;
    if actual != expected_value {
        return Err(format!(
            "{context} {seed_field} `{actual}` must match manual-candidates.json candidate stable_byte.{stable_byte_field} `{expected_value}`"
        ));
    }
    Ok(())
}

fn expected_stable_byte_field<'a>(
    expected: &'a ManualCandidateProjection,
    field: &str,
    context: &str,
) -> Result<&'a str, String> {
    let stable_byte = expected.stable_byte.as_ref().ok_or_else(|| {
        format!(
            "{context} stable_byte_seed requires manual-candidates.json candidate `{}` stable_byte.{field}",
            expected.id
        )
    })?;
    stable_byte
        .get(field)
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            format!(
                "{context} stable_byte_seed requires manual-candidates.json candidate `{}` stable_byte.{field}",
                expected.id
            )
        })
}

fn stable_byte_source_class_from_title(title: &str) -> Option<&'static str> {
    STABLE_BYTE_SOURCE_CLASSES
        .iter()
        .copied()
        .find(|class| title.contains(class))
}

impl ManualCandidateProjection {
    fn stable_byte_source_class(&self) -> Option<String> {
        self.stable_byte_source_class
            .clone()
            .or_else(|| stable_byte_source_class_from_title(&self.title).map(str::to_string))
    }
}

fn require_manual_command(
    value: &serde_json::Value,
    field: &str,
    prefix: &str,
    expected_id: &str,
    context: &str,
) -> Result<(), String> {
    let command = super::require_non_empty_json_str(value, field, context)?;
    if !command.starts_with(prefix) || !command.contains(expected_id) {
        return Err(format!(
            "{context} {field} must start with `{prefix}` and reference `{expected_id}`"
        ));
    }
    if field == "context_json" && !command.contains("--json") {
        return Err(format!("{context} context_json must include `--json`"));
    }
    Ok(())
}

fn manual_candidate_operation_family_counts(
    candidates: &[ManualCandidateProjection],
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for candidate in candidates {
        *counts
            .entry(candidate.operation_family.clone())
            .or_insert(0) += 1;
    }
    counts
}

fn manual_candidate_evidence_kind_counts(
    candidates: &[ManualCandidateProjection],
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for candidate in candidates {
        for evidence in &candidate.evidence {
            *counts.entry(evidence.kind.clone()).or_insert(0) += 1;
        }
    }
    counts
}

fn require_summary_count_map(
    value: &serde_json::Value,
    pointer: &str,
    expected: &BTreeMap<String, usize>,
    context: &str,
) -> Result<(), String> {
    let object = value
        .pointer(pointer)
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| format!("{context} must be an object"))?;
    let mut actual = BTreeMap::new();
    for (key, value) in object {
        let Some(count) = value.as_u64() else {
            return Err(format!("{context}.{key} must be a non-negative integer"));
        };
        actual.insert(key.clone(), count as usize);
    }
    if &actual != expected {
        return Err(format!("{context} is {actual:?}, expected {expected:?}"));
    }
    Ok(())
}

fn render_count_map(counts: &BTreeMap<String, usize>) -> String {
    if counts.is_empty() {
        return "none".to_string();
    }
    counts
        .iter()
        .map(|(key, count)| format!("{key}: {count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn check_manual_candidate_artifact_entry(
    candidate: &serde_json::Value,
) -> Result<ManualCandidateProjection, String> {
    super::require_json_str(
        candidate,
        "schema_version",
        "manual-candidate/v1",
        "manual-candidates.json candidate",
    )?;
    let id =
        super::require_non_empty_json_str(candidate, "id", "manual-candidates.json candidate")?
            .to_string();
    let title =
        super::require_non_empty_json_str(candidate, "title", "manual-candidates.json candidate")?
            .to_string();
    super::require_json_str(
        candidate,
        "source",
        "manual",
        "manual-candidates.json candidate",
    )?;
    if candidate.get("manual_candidate") != Some(&serde_json::Value::Bool(true)) {
        return Err("manual-candidates.json candidate manual_candidate must be true".to_string());
    }
    if candidate.get("analyzer_discovered") != Some(&serde_json::Value::Bool(false)) {
        return Err(
            "manual-candidates.json candidate analyzer_discovered must be false".to_string(),
        );
    }
    let operation_family = super::require_non_empty_json_str(
        candidate,
        "operation_family",
        "manual-candidates.json candidate",
    )?
    .to_string();
    let unsafe_operation = super::require_non_empty_json_str(
        candidate,
        "unsafe_operation",
        "manual-candidates.json candidate",
    )?
    .to_string();
    let invariant = super::require_non_empty_json_str(
        candidate,
        "invariant",
        "manual-candidates.json candidate",
    )?
    .to_string();
    let safe_caller = super::require_non_empty_json_str(
        candidate,
        "safe_caller",
        "manual-candidates.json candidate",
    )?
    .to_string();
    let proof_mode = optional_manual_candidate_proof_mode(
        candidate,
        "proof_mode",
        "manual-candidates.json candidate",
    )?;
    let fix_boundary = optional_non_empty_json_string(
        candidate,
        "fix_boundary",
        "manual-candidates.json candidate",
    )?;
    let pr_aperture = optional_non_empty_json_string(
        candidate,
        "pr_aperture",
        "manual-candidates.json candidate",
    )?;
    let oracle_map = optional_manual_candidate_oracle_map(
        candidate,
        "oracle_map",
        "manual-candidates.json candidate",
    )?;
    let stable_byte = candidate.get("stable_byte").cloned();
    let stable_byte_source_class = stable_byte
        .as_ref()
        .and_then(|value| value.get("class"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let stable_byte_ledger_state = stable_byte
        .as_ref()
        .and_then(|value| value.get("ledger_state"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let location = candidate
        .get("location")
        .ok_or_else(|| "manual-candidates.json candidate is missing location".to_string())?;
    let location_file = super::require_non_empty_json_str(
        location,
        "file",
        "manual-candidates.json candidate location",
    )?
    .to_string();
    let location_line = super::json_usize_at(
        location,
        "/line",
        "manual-candidates.json candidate location",
    )?;
    if location_line == 0 {
        return Err("manual-candidates.json candidate location.line must be 1-based".to_string());
    }
    let location_text = super::require_non_empty_json_str(
        candidate,
        "location_text",
        "manual-candidates.json candidate",
    )?
    .to_string();
    let expected_location_text = format!("{location_file}:{location_line}");
    require_expected_value(
        &location_text,
        &expected_location_text,
        "manual-candidates.json candidate location_text",
    )?;
    super::require_non_empty_json_str(
        candidate,
        "explain_command",
        "manual-candidates.json candidate",
    )?;
    super::require_non_empty_json_str(
        candidate,
        "context_command",
        "manual-candidates.json candidate",
    )?;
    super::require_non_empty_json_str(
        candidate,
        "witness_plan_command",
        "manual-candidates.json candidate",
    )?;
    let fix_options = require_optional_string_array(
        candidate,
        "fix_options",
        "manual-candidates.json candidate",
    )?;
    let test_targets = require_optional_string_array(
        candidate,
        "test_targets",
        "manual-candidates.json candidate",
    )?;
    let do_not_touch = require_optional_string_array(
        candidate,
        "do_not_touch",
        "manual-candidates.json candidate",
    )?;
    let handoff = candidate.get("implementer_handoff").ok_or_else(|| {
        "manual-candidates.json candidate is missing implementer_handoff".to_string()
    })?;
    if !handoff.is_object() {
        return Err(
            "manual-candidates.json candidate implementer_handoff must be an object".to_string(),
        );
    }
    let evidence = check_manual_candidate_evidence(candidate)?;
    let projection = ManualCandidateProjection {
        id,
        title,
        location_text,
        location_file,
        location_line,
        operation_family,
        unsafe_operation,
        invariant,
        safe_caller,
        proof_mode,
        fix_boundary,
        pr_aperture,
        oracle_map,
        stable_byte,
        stable_byte_source_class,
        stable_byte_ledger_state,
        evidence_refs: evidence.len(),
        evidence,
        fix_options,
        test_targets,
        do_not_touch,
        implementer_handoff: handoff.clone(),
    };
    check_manual_candidate_implementer_handoff(
        &projection.implementer_handoff,
        &projection,
        "manual-candidates.json candidate implementer_handoff",
    )?;
    let boundary = super::require_non_empty_json_str(
        candidate,
        "trust_boundary",
        "manual-candidates.json candidate",
    )?;
    if !super::text_contains_ignore_ascii_case(boundary, "not analyzer-discovered") {
        return Err(
            "manual-candidates.json candidate trust_boundary must say not analyzer-discovered"
                .to_string(),
        );
    }
    Ok(projection)
}

fn check_manual_candidate_evidence(
    candidate: &serde_json::Value,
) -> Result<Vec<ManualCandidateEvidenceProjection>, String> {
    super::json_array_at(candidate, "/evidence", "manual-candidates.json candidate")?
        .iter()
        .enumerate()
        .map(|(index, evidence)| {
            let context = format!("manual-candidates.json candidate evidence[{index}]");
            Ok(ManualCandidateEvidenceProjection {
                kind: super::require_non_empty_json_str(evidence, "kind", &context)?.to_string(),
                path: optional_non_empty_json_string(evidence, "path", &context)?,
                summary: optional_non_empty_json_string(evidence, "summary", &context)?,
                command: optional_non_empty_json_string(evidence, "command", &context)?,
                limitation: optional_non_empty_json_string(evidence, "limitation", &context)?,
            })
        })
        .collect()
}

fn check_manual_candidate_implementer_handoff(
    handoff: &serde_json::Value,
    expected: &ManualCandidateProjection,
    context: &str,
) -> Result<(), String> {
    let target = handoff
        .get("target")
        .ok_or_else(|| format!("{context} is missing target"))?;
    require_manual_candidate_target_projection(target, expected, context)?;

    let route = handoff
        .get("route")
        .ok_or_else(|| format!("{context} is missing route"))?;
    require_projected_str(route, "safe_caller", &expected.safe_caller, context)?;
    require_projected_str(
        route,
        "unsafe_operation",
        &expected.unsafe_operation,
        context,
    )?;
    require_projected_str(
        route,
        "operation_family",
        &expected.operation_family,
        context,
    )?;
    require_projected_str(handoff, "invariant_at_risk", &expected.invariant, context)?;

    let evidence = super::json_array_at(handoff, "/external_evidence", context)?;
    if evidence.len() != expected.evidence.len() {
        return Err(format!(
            "{context} external_evidence has {} entrie(s), expected {}",
            evidence.len(),
            expected.evidence.len()
        ));
    }
    for (index, (actual, expected)) in evidence.iter().zip(&expected.evidence).enumerate() {
        let evidence_context = format!("{context} external_evidence[{index}]");
        require_projected_str(actual, "kind", &expected.kind, &evidence_context)?;
        require_projected_optional_str(actual, "path", &expected.path, &evidence_context)?;
        require_projected_optional_str(actual, "summary", &expected.summary, &evidence_context)?;
        require_projected_optional_str(actual, "command", &expected.command, &evidence_context)?;
        require_projected_optional_str(
            actual,
            "limitation",
            &expected.limitation,
            &evidence_context,
        )?;
    }

    require_projected_optional_string_array(
        handoff,
        "fix_options",
        &expected.fix_options,
        context,
    )?;
    require_projected_optional_string_array(
        handoff,
        "test_targets",
        &expected.test_targets,
        context,
    )?;
    require_projected_optional_string_array(
        handoff,
        "do_not_touch",
        &expected.do_not_touch,
        context,
    )?;
    require_projected_optional_proof_mode(handoff, "proof_mode", &expected.proof_mode, context)?;
    require_projected_optional_str(handoff, "fix_boundary", &expected.fix_boundary, context)?;
    require_projected_optional_str(handoff, "pr_aperture", &expected.pr_aperture, context)?;
    require_projected_optional_json_value(handoff, "oracle_map", &expected.oracle_map, context)?;
    require_non_empty_string_array(handoff, "suggested_next_steps", context)?;
    let non_goals = require_non_empty_string_array(handoff, "non_goals", context)?;
    for expected_text in [
        "not treat this as analyzer-discovered",
        "not claim proof",
        "not broaden the task",
    ] {
        if !non_goals.iter().any(|item| item.contains(expected_text)) {
            return Err(format!(
                "{context} non_goals must include `{expected_text}`"
            ));
        }
    }
    for expected_text in &expected.do_not_touch {
        if !non_goals.iter().any(|item| item == expected_text) {
            return Err(format!(
                "{context} non_goals must include candidate do_not_touch entry `{expected_text}`"
            ));
        }
    }
    let stop_condition = super::require_non_empty_json_str(handoff, "stop_condition", context)?;
    for expected_text in [
        "stop before source edits",
        "route no longer matches this manual candidate",
        "unrelated unsafe sites",
    ] {
        if !super::text_contains_ignore_ascii_case(stop_condition, expected_text) {
            return Err(format!(
                "{context} stop_condition must include `{expected_text}`"
            ));
        }
    }
    Ok(())
}

fn require_manual_candidate_target_projection(
    target: &serde_json::Value,
    expected: &ManualCandidateProjection,
    context: &str,
) -> Result<(), String> {
    require_projected_str(target, "file", &expected.location_file, context)?;
    let line = super::json_usize_at(target, "/line", context)?;
    if line != expected.location_line {
        return Err(format!(
            "{context} target.line is {line}, expected {}",
            expected.location_line
        ));
    }
    require_projected_str(target, "location_text", &expected.location_text, context)?;
    Ok(())
}

fn optional_non_empty_json_string(
    value: &serde_json::Value,
    field: &str,
    context: &str,
) -> Result<Option<String>, String> {
    match value.get(field) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) if !text.trim().is_empty() => Ok(Some(text.clone())),
        Some(serde_json::Value::String(_)) => Err(format!("{context} {field} must not be empty")),
        Some(_) => Err(format!("{context} {field} must be a string")),
    }
}

fn optional_manual_candidate_proof_mode(
    value: &serde_json::Value,
    field: &str,
    context: &str,
) -> Result<Option<ManualCandidateProofModeProjection>, String> {
    let Some(value) = value.get(field) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    if !value.is_object() {
        return Err(format!("{context} {field} must be an object when present"));
    }
    let context = format!("{context} {field}");
    Ok(Some(ManualCandidateProofModeProjection {
        kind: super::require_non_empty_json_str(value, "kind", &context)?.to_string(),
        system_bun_expected: super::require_non_empty_json_str(
            value,
            "system_bun_expected",
            &context,
        )?
        .to_string(),
        mutation_required: json_bool_at(value, "/mutation_required", &context)?,
        miri_required: json_bool_at(value, "/miri_required", &context)?,
    }))
}

fn optional_manual_candidate_oracle_map(
    value: &serde_json::Value,
    field: &str,
    context: &str,
) -> Result<Option<serde_json::Value>, String> {
    let Some(value) = value.get(field) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    if !value.is_object() {
        return Err(format!("{context} {field} must be an object when present"));
    }
    let context = format!("{context} {field}");
    for required in [
        "rust_seam",
        "oracle_language",
        "oracle_path",
        "oracle_kind",
        "coverage_confidence",
        "limitation",
    ] {
        super::require_non_empty_json_str(value, required, &context)?;
    }
    let limitation = super::require_non_empty_json_str(value, "limitation", &context)?;
    for required in [
        "not witness execution",
        "site-execution proof",
        "memory-safety proof",
    ] {
        if !super::text_contains_ignore_ascii_case(limitation, required) {
            return Err(format!("{context} limitation must include `{required}`"));
        }
    }
    Ok(Some(value.clone()))
}

fn json_bool_at(value: &serde_json::Value, pointer: &str, context: &str) -> Result<bool, String> {
    value
        .pointer(pointer)
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| format!("{context} {pointer} must be a boolean"))
}

fn require_projected_optional_proof_mode(
    value: &serde_json::Value,
    field: &str,
    expected: &Option<ManualCandidateProofModeProjection>,
    context: &str,
) -> Result<(), String> {
    let actual = optional_manual_candidate_proof_mode(value, field, context)?;
    if &actual != expected {
        return Err(format!(
            "{context} {field} must match manual-candidates.json candidate {field}"
        ));
    }
    Ok(())
}

fn require_projected_optional_str(
    value: &serde_json::Value,
    field: &str,
    expected: &Option<String>,
    context: &str,
) -> Result<(), String> {
    match expected {
        Some(expected) => require_projected_str(value, field, expected, context),
        None => match value.get(field) {
            None | Some(serde_json::Value::Null) => Ok(()),
            Some(actual) => Err(format!(
                "{context} {field} must be null or omitted, got `{actual}`"
            )),
        },
    }
}

fn require_projected_optional_json_value(
    value: &serde_json::Value,
    field: &str,
    expected: &Option<serde_json::Value>,
    context: &str,
) -> Result<(), String> {
    match expected {
        Some(expected) => match value.get(field) {
            Some(actual) if actual == expected => Ok(()),
            Some(_) => Err(format!(
                "{context} {field} must match manual-candidates.json candidate {field}"
            )),
            None => Err(format!("{context} is missing {field}")),
        },
        None => match value.get(field) {
            None | Some(serde_json::Value::Null) => Ok(()),
            Some(_) => Err(format!("{context} {field} must be null or absent")),
        },
    }
}

fn require_non_empty_string_array(
    value: &serde_json::Value,
    field: &str,
    context: &str,
) -> Result<Vec<String>, String> {
    let items = value
        .get(field)
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| format!("{context} {field} must be an array"))?;
    if items.is_empty() {
        return Err(format!("{context} {field} must not be empty"));
    }
    items
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string)
                .ok_or_else(|| format!("{context} {field} entries must be non-empty strings"))
        })
        .collect()
}

fn require_optional_string_array(
    value: &serde_json::Value,
    field: &str,
    context: &str,
) -> Result<Vec<String>, String> {
    let Some(items) = value.get(field) else {
        return Ok(Vec::new());
    };
    let Some(items) = items.as_array() else {
        return Err(format!("{context} {field} must be an array when present"));
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string)
                .ok_or_else(|| format!("{context} {field} entries must be non-empty strings"))
        })
        .collect()
}

fn require_projected_optional_string_array(
    value: &serde_json::Value,
    field: &str,
    expected: &[String],
    context: &str,
) -> Result<(), String> {
    let actual = require_optional_string_array(value, field, context)?;
    if actual != expected {
        return Err(format!(
            "{context} {field} must match manual-candidates.json candidate {field}"
        ));
    }
    Ok(())
}

fn check_review_kit_artifact_identities(dir: &Path) -> Result<(), String> {
    let review_kit = super::parse_json_file(&dir.join("review-kit.json"))?;
    require_supported_review_kit_tool_version(&review_kit)?;
    let Some(artifacts) = review_kit.get("artifacts") else {
        return Err(artifact_identity_error(
            "review-kit.json",
            "artifacts",
            "array containing the exact 18 first-pr artifact identities",
            "missing",
        ));
    };
    let Some(artifacts) = artifacts.as_array() else {
        return Err(artifact_identity_error(
            "review-kit.json",
            "artifacts",
            "array containing the exact 18 first-pr artifact identities",
            &json_identity_actual(artifacts),
        ));
    };
    let mut seen = BTreeSet::new();
    for entry in artifacts {
        let artifact_path = require_artifact_identity_string(
            entry,
            "review-kit.json artifacts[]",
            "path",
            "known first-pr artifact path",
        )?;
        check_review_kit_artifact_path(artifact_path)?;
        let identity = first_pr_artifact_identity(artifact_path).ok_or_else(|| {
            artifact_identity_error(
                artifact_path,
                "path",
                "known first-pr artifact path",
                artifact_path,
            )
        })?;
        if !seen.insert(artifact_path.to_string()) {
            return Err(artifact_identity_error(
                artifact_path,
                "path",
                "unique first-pr artifact path",
                artifact_path,
            ));
        }
        if !dir.join(artifact_path).is_file() {
            return Err(artifact_identity_error(
                artifact_path,
                "file",
                "regular file",
                "missing",
            ));
        }
        require_artifact_identity_value(entry, identity, "kind", identity.kind)?;
        require_artifact_identity_value(entry, identity, "format", identity.format)?;
        check_review_kit_artifact_schema_version(entry, identity)?;
        check_artifact_payload_schema_version(dir, identity)?;
    }

    let expected = FIRST_PR_ARTIFACT_IDENTITIES
        .iter()
        .map(|artifact| artifact.path.to_string())
        .collect::<BTreeSet<_>>();
    if seen != expected {
        return Err(artifact_identity_error(
            "review-kit.json",
            "artifacts",
            "exact 18 first-pr artifact paths",
            &format!("{:?}", seen),
        ));
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "verifier mirrors the review-kit.json manifest surface; a parameter struct would only restate the artifact schema"
)]
fn check_review_kit_manifest(
    dir: &Path,
    scope: &str,
    changed_files: usize,
    changed_rust_files: usize,
    changed_non_rust_files: usize,
    card_count: usize,
    open_actionable_gaps: usize,
    card_ids: &BTreeSet<String>,
    card_order: &[String],
    card_projections: &BTreeMap<String, CardProjection>,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
    manual_candidates: &ManualCandidateIndexProjection,
    manual_repair_queue: &ManualRepairQueueProjection,
) -> Result<(), String> {
    let path = dir.join("review-kit.json");
    let review_kit = super::parse_json_file(&path)?;
    super::require_json_str(&review_kit, "schema_version", "0.1", "review-kit.json")?;
    super::require_json_str(&review_kit, "tool", "unsafe-review", "review-kit.json")?;
    super::require_json_str(
        &review_kit,
        "mode",
        "review_kit_manifest",
        "review-kit.json",
    )?;
    super::require_json_str(&review_kit, "source", "first_pr", "review-kit.json")?;
    super::require_json_str(&review_kit, "policy", "advisory", "review-kit.json")?;
    super::require_json_str(&review_kit, "scope", scope, "review-kit.json")?;
    require_review_kit_summary_count(
        &review_kit,
        "changed_files",
        changed_files,
        "cards.json summary.changed_files",
    )?;
    require_review_kit_summary_count(
        &review_kit,
        "changed_rust_files",
        changed_rust_files,
        "cards.json summary.changed_rust_files",
    )?;
    require_review_kit_summary_count(
        &review_kit,
        "changed_non_rust_files",
        changed_non_rust_files,
        "cards.json summary.changed_non_rust_files",
    )?;
    let summary_cards = super::json_usize_at(&review_kit, "/summary/cards", "review-kit.json")?;
    if summary_cards != card_count {
        return Err(format!(
            "review-kit.json summary.cards is {summary_cards}, but cards.json has {card_count}"
        ));
    }
    let summary_open = super::json_usize_at(
        &review_kit,
        "/summary/open_actionable_gaps",
        "review-kit.json",
    )?;
    if summary_open != open_actionable_gaps {
        return Err(format!(
            "review-kit.json summary.open_actionable_gaps is {summary_open}, but cards.json has {open_actionable_gaps}"
        ));
    }

    let top_card_id = match review_kit.get("top_card_id") {
        Some(serde_json::Value::String(card_id)) => {
            if !card_ids.contains(card_id) {
                return Err(format!(
                    "review-kit.json top_card_id `{card_id}` is not present in cards.json"
                ));
            }
            Some(card_id.clone())
        }
        Some(serde_json::Value::Null) if card_count == 0 => None,
        Some(serde_json::Value::Null) => {
            return Err(
                "review-kit.json top_card_id must name a card when cards exist".to_string(),
            );
        }
        _ => return Err("review-kit.json top_card_id must be a string or null".to_string()),
    };

    let boundary = review_kit
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "review-kit.json is missing trust_boundary".to_string())?;
    super::require_boundary_text(boundary, "review-kit.json")?;
    for expected in [
        "not Miri-clean status",
        "did not run witnesses",
        "post comments",
        "edit source",
        "run an agent",
        "enforce blocking policy",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "review-kit.json trust_boundary must include `{expected}`"
            ));
        }
    }
    require_site_execution_boundary_text(boundary, "review-kit.json trust_boundary")?;

    check_review_kit_handoff(
        &review_kit,
        top_card_id.as_deref(),
        card_count,
        card_order,
        card_projections,
        repair_queue_projections,
        manual_candidates,
        manual_repair_queue,
    )?;

    Ok(())
}

fn require_review_kit_summary_count(
    review_kit: &serde_json::Value,
    field: &str,
    expected: usize,
    source: &str,
) -> Result<(), String> {
    let pointer = format!("/summary/{field}");
    let actual = super::json_usize_at(review_kit, &pointer, "review-kit.json")?;
    if actual != expected {
        return Err(format!(
            "review-kit.json summary.{field} is {actual}, but {source} is {expected}"
        ));
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "verifier mirrors the review-kit.json handoff surface; a parameter struct would only restate the artifact schema"
)]
fn check_review_kit_handoff(
    review_kit: &serde_json::Value,
    top_card_id: Option<&str>,
    card_count: usize,
    card_order: &[String],
    card_projections: &BTreeMap<String, CardProjection>,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
    manual_candidates: &ManualCandidateIndexProjection,
    manual_repair_queue: &ManualRepairQueueProjection,
) -> Result<(), String> {
    let handoff = review_kit
        .get("handoff")
        .ok_or_else(|| "review-kit.json is missing handoff".to_string())?;
    if !handoff.is_object() {
        return Err("review-kit.json handoff must be an object".to_string());
    }

    require_expected_value(
        super::require_non_empty_json_str(handoff, "reviewer_summary", "review-kit.json handoff")?,
        "pr-summary.md",
        "review-kit.json handoff reviewer_summary",
    )?;

    let receipt_command = super::require_non_empty_json_str(
        handoff,
        "receipt_audit_markdown",
        "review-kit.json handoff",
    )?;
    if !receipt_command.starts_with("unsafe-review receipt audit ") {
        return Err(
            "review-kit.json handoff receipt_audit_markdown must start with `unsafe-review receipt audit`"
                .to_string(),
        );
    }
    if !receipt_command.contains("--format markdown") {
        return Err(
            "review-kit.json handoff receipt_audit_markdown must include `--format markdown`"
                .to_string(),
        );
    }

    check_review_kit_top_card_handoff(handoff, top_card_id, card_count)?;
    check_review_kit_review_card_handoff(
        handoff,
        card_count,
        card_order,
        card_projections,
        repair_queue_projections,
    )?;
    check_review_kit_manual_candidate_handoff(handoff, manual_candidates)?;
    check_review_kit_repair_queue_front_panel(
        handoff,
        card_count,
        repair_queue_projections,
        manual_candidates,
        manual_repair_queue,
    )?;

    let boundary =
        super::require_non_empty_json_str(handoff, "trust_boundary", "review-kit.json handoff")?;
    for expected in [
        "did not run witnesses",
        "run agents",
        "post comments",
        "edit source",
        "blocking policy",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "review-kit.json handoff trust_boundary must include `{expected}`"
            ));
        }
    }

    Ok(())
}

fn check_review_kit_repair_queue_front_panel(
    handoff: &serde_json::Value,
    card_count: usize,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
    manual_candidates: &ManualCandidateIndexProjection,
    manual_repair_queue: &ManualRepairQueueProjection,
) -> Result<(), String> {
    let context = "review-kit.json handoff repair_queues";
    let repair_queues = handoff
        .get("repair_queues")
        .ok_or_else(|| format!("{context} is missing"))?;
    if !repair_queues.is_object() {
        return Err(format!("{context} must be an object"));
    }

    let review_card = repair_queues
        .get("review_card")
        .ok_or_else(|| format!("{context} is missing review_card"))?;
    if !review_card.is_object() {
        return Err(format!("{context}.review_card must be an object"));
    }
    super::require_json_str(
        review_card,
        "artifact",
        "repair-queue.json",
        "review-kit.json handoff repair_queues.review_card",
    )?;
    super::require_json_str(
        review_card,
        "source",
        "review_card",
        "review-kit.json handoff repair_queues.review_card",
    )?;
    let review_card_cards = super::json_usize_at(
        review_card,
        "/cards",
        "review-kit.json handoff repair_queues.review_card",
    )?;
    if review_card_cards != card_count {
        return Err(format!(
            "{context}.review_card.cards is {review_card_cards}, but cards.json has {card_count}"
        ));
    }
    let unique_cards = super::json_usize_at(
        review_card,
        "/unique_repair_queue_cards",
        "review-kit.json handoff repair_queues.review_card",
    )?;
    if unique_cards != repair_queue_projections.len() {
        return Err(format!(
            "{context}.review_card.unique_repair_queue_cards is {unique_cards}, but repair-queue.json has {} unique card(s)",
            repair_queue_projections.len()
        ));
    }
    let agent_ready_cards = super::json_usize_at(
        review_card,
        "/agent_ready_cards",
        "review-kit.json handoff repair_queues.review_card",
    )?;
    let expected_agent_ready = repair_queue_projections
        .values()
        .filter(|projection| projection.readiness_ready)
        .count();
    if agent_ready_cards != expected_agent_ready {
        return Err(format!(
            "{context}.review_card.agent_ready_cards is {agent_ready_cards}, but repair-queue.json has {expected_agent_ready} agent-ready card(s)"
        ));
    }
    let bucket_counts = review_card
        .get("bucket_counts")
        .ok_or_else(|| format!("{context}.review_card is missing bucket_counts"))?;
    if !bucket_counts.is_object() {
        return Err(format!(
            "{context}.review_card.bucket_counts must be an object"
        ));
    }
    let expected_bucket_counts =
        review_kit_expected_repair_queue_bucket_counts(repair_queue_projections);
    for bucket in REPAIR_QUEUE_BUCKETS {
        let actual = super::json_usize_at(
            bucket_counts,
            &format!("/{bucket}"),
            "review-kit.json handoff repair_queues.review_card.bucket_counts",
        )?;
        let expected = expected_bucket_counts.get(bucket).copied().unwrap_or(0);
        if actual != expected {
            return Err(format!(
                "{context}.review_card.bucket_counts.{bucket} is {actual}, but repair-queue.json has {expected}"
            ));
        }
    }

    let manual = repair_queues
        .get("manual_candidate")
        .ok_or_else(|| format!("{context} is missing manual_candidate"))?;
    if !manual.is_object() {
        return Err(format!("{context}.manual_candidate must be an object"));
    }
    super::require_json_str(
        manual,
        "artifact",
        "manual-repair-queue.json",
        "review-kit.json handoff repair_queues.manual_candidate",
    )?;
    super::require_json_str(
        manual,
        "source",
        "manual_candidate",
        "review-kit.json handoff repair_queues.manual_candidate",
    )?;
    let manual_count = super::json_usize_at(
        manual,
        "/manual_candidates",
        "review-kit.json handoff repair_queues.manual_candidate",
    )?;
    if manual_count != manual_candidates.count {
        return Err(format!(
            "{context}.manual_candidate.manual_candidates is {manual_count}, but manual-candidates.json has {}",
            manual_candidates.count
        ));
    }
    let queued_candidates = super::json_usize_at(
        manual,
        "/queued_candidates",
        "review-kit.json handoff repair_queues.manual_candidate",
    )?;
    if queued_candidates != manual_repair_queue.entries.len() {
        return Err(format!(
            "{context}.manual_candidate.queued_candidates is {queued_candidates}, but manual-repair-queue.json has {} queue entrie(s)",
            manual_repair_queue.entries.len()
        ));
    }
    super::require_json_str(
        manual,
        "bucket",
        MANUAL_REPAIR_QUEUE_BUCKET,
        "review-kit.json handoff repair_queues.manual_candidate",
    )?;
    super::require_json_str(
        manual,
        "bucket_reason",
        MANUAL_REPAIR_QUEUE_BUCKET_REASON,
        "review-kit.json handoff repair_queues.manual_candidate",
    )?;
    super::require_json_str(
        manual,
        "agent_handoff_state",
        "copy_ready",
        "review-kit.json handoff repair_queues.manual_candidate",
    )?;
    if manual.get("automatic").and_then(serde_json::Value::as_bool) != Some(false) {
        return Err(format!(
            "{context}.manual_candidate.automatic must be false"
        ));
    }

    let separation = super::require_non_empty_json_str(repair_queues, "separation", context)?;
    for expected in ["stay separate", "source ledgers", "side by side"] {
        if !super::text_contains_ignore_ascii_case(separation, expected) {
            return Err(format!("{context}.separation must include `{expected}`"));
        }
    }
    let boundary = super::require_non_empty_json_str(repair_queues, "trust_boundary", context)?;
    for expected in [
        "does not merge manual candidates",
        "repair-queue.json",
        "does not run agents",
        "does not run witnesses",
        "does not edit source",
        "does not post comments",
        "not proof",
        "repair success",
        "policy readiness",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "{context} trust_boundary must include `{expected}`"
            ));
        }
    }
    Ok(())
}

fn review_kit_expected_repair_queue_bucket_counts(
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
) -> BTreeMap<String, usize> {
    let mut counts = REPAIR_QUEUE_BUCKETS
        .iter()
        .map(|bucket| ((*bucket).to_string(), 0usize))
        .collect::<BTreeMap<_, _>>();
    for projection in repair_queue_projections.values() {
        for bucket in &projection.buckets {
            if let Some(count) = counts.get_mut(bucket) {
                *count += 1;
            }
        }
    }
    counts
}

fn check_review_kit_review_card_handoff(
    handoff: &serde_json::Value,
    card_count: usize,
    card_order: &[String],
    card_projections: &BTreeMap<String, CardProjection>,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
) -> Result<(), String> {
    let review_cards = handoff
        .get("review_cards")
        .ok_or_else(|| "review-kit.json handoff is missing review_cards".to_string())?;
    if !review_cards.is_object() {
        return Err("review-kit.json handoff review_cards must be an object".to_string());
    }
    require_expected_value(
        super::require_non_empty_json_str(
            review_cards,
            "artifact",
            "review-kit.json handoff review_cards",
        )?,
        "cards.json",
        "review-kit.json handoff review_cards artifact",
    )?;
    require_expected_value(
        super::require_non_empty_json_str(
            review_cards,
            "repair_queue_artifact",
            "review-kit.json handoff review_cards",
        )?,
        "repair-queue.json",
        "review-kit.json handoff review_cards repair_queue_artifact",
    )?;
    let count = super::json_usize_at(
        review_cards,
        "/review_cards",
        "review-kit.json handoff review_cards",
    )?;
    if count != card_count {
        return Err(format!(
            "review-kit.json handoff review_cards.review_cards is {count}, but cards.json has {card_count}"
        ));
    }
    let limit = super::json_usize_at(
        review_cards,
        "/card_queue_limit",
        "review-kit.json handoff review_cards",
    )?;
    if limit != REVIEW_CARD_REVIEW_KIT_QUEUE_LIMIT {
        return Err(format!(
            "review-kit.json handoff review_cards card_queue_limit is {limit}, expected {REVIEW_CARD_REVIEW_KIT_QUEUE_LIMIT}"
        ));
    }
    let queue = super::json_array_at(
        review_cards,
        "/card_queue",
        "review-kit.json handoff review_cards",
    )?;
    let expected_queue_len = card_count.min(limit);
    if queue.len() != expected_queue_len {
        return Err(format!(
            "review-kit.json handoff review_cards card_queue has {} entries, expected {expected_queue_len}",
            queue.len()
        ));
    }
    let omitted = super::json_usize_at(
        review_cards,
        "/omitted_cards",
        "review-kit.json handoff review_cards",
    )?;
    let expected_omitted = card_count.saturating_sub(queue.len());
    if omitted != expected_omitted {
        return Err(format!(
            "review-kit.json handoff review_cards omitted_cards is {omitted}, expected {expected_omitted}"
        ));
    }
    for (index, entry) in queue.iter().enumerate() {
        let expected_id = card_order
            .get(index)
            .ok_or_else(|| format!("cards.json has no card at index {index}"))?;
        check_review_kit_review_card_queue_entry(
            entry,
            expected_id,
            card_projections,
            repair_queue_projections,
            index,
        )?;
    }
    let boundary = super::require_non_empty_json_str(
        review_cards,
        "trust_boundary",
        "review-kit.json handoff review_cards",
    )?;
    super::require_boundary_text(boundary, "review-kit.json handoff review_cards")?;
    for expected in [
        "cards.json",
        "repair-queue.json",
        "does not run agents",
        "run witnesses",
        "edit source",
        "post comments",
        "suppress cards",
        "resolve cards",
        "enforce blocking policy",
        "not a proof",
        "repair success",
        "policy readiness",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "review-kit.json handoff review_cards trust_boundary must include `{expected}`"
            ));
        }
    }
    Ok(())
}

fn check_review_kit_review_card_queue_entry(
    entry: &serde_json::Value,
    expected_id: &str,
    card_projections: &BTreeMap<String, CardProjection>,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
    index: usize,
) -> Result<(), String> {
    let context = format!("review-kit.json handoff review_cards card_queue[{index}]");
    let card_id = super::require_non_empty_json_str(entry, "card_id", &context)?;
    if card_id != expected_id {
        return Err(format!(
            "{context} card_id `{card_id}` must match cards.json card `{expected_id}`"
        ));
    }
    let card = card_projections
        .get(card_id)
        .ok_or_else(|| format!("{context} references unknown card id `{card_id}`"))?;
    super::require_json_str(entry, "source", "review_card", &context)?;
    if entry.get("manual_candidate").is_some() || entry.get("analyzer_discovered").is_some() {
        return Err(format!(
            "{context} must not include manual candidate marker fields"
        ));
    }
    require_projected_str(entry, "class", &card.class_name, &context)?;
    require_projected_str(entry, "priority", &card.priority, &context)?;
    require_projected_str(entry, "confidence", &card.confidence, &context)?;
    require_projected_str(entry, "path", &card.path, &context)?;
    require_projected_u64(entry, "line", card.line, &context)?;
    require_expected_value(
        super::require_non_empty_json_str(entry, "location_text", &context)?,
        &format!("{}:{}", card.path, card.line),
        &format!("{context} location_text"),
    )?;
    require_projected_str(entry, "operation_family", &card.operation_family, &context)?;
    require_projected_str(entry, "operation", &card.operation, &context)?;
    require_projected_str(entry, "next_action", &card.next_action, &context)?;
    require_projected_string_array(entry, "missing_evidence", &card.missing, &context)?;
    require_projected_string_array(entry, "verify_commands", &card.verify_commands, &context)?;
    require_projected_witness_routes(entry, &card.witness_routes, &context)?;

    let repair = repair_queue_projections
        .get(card_id)
        .ok_or_else(|| format!("{context} card `{card_id}` is missing from repair-queue.json"))?;
    require_projected_string_array(entry, "repair_queue_buckets", &repair.buckets, &context)?;
    let expected_bucket_reasons = repair
        .buckets
        .iter()
        .map(|bucket| expected_repair_queue_bucket_reason(bucket).to_string())
        .collect::<Vec<_>>();
    require_projected_string_array(
        entry,
        "repair_queue_bucket_reasons",
        &expected_bucket_reasons,
        &context,
    )?;
    check_review_kit_review_card_readiness(entry, repair, &context)?;
    for (field, command) in [
        ("explain", "unsafe-review explain "),
        ("context_json", "unsafe-review context "),
    ] {
        let text = super::require_non_empty_json_str(entry, field, &context)?;
        if !text.starts_with(command) || !text.contains(card_id) {
            return Err(format!("{context} {field} must reference `{card_id}`"));
        }
        if field == "context_json" && !text.contains("--json") {
            return Err(format!("{context} context_json must include `--json`"));
        }
    }
    let boundary =
        super::require_non_empty_json_str(entry, "trust_boundary", &format!("{context} entry"))?;
    super::require_boundary_text(boundary, &context)?;
    for expected in [
        "cards.json",
        "repair-queue.json",
        "did not run agents",
        "run witnesses",
        "edit source",
        "post comments",
        "suppress cards",
        "resolve cards",
        "enforce blocking policy",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "{context} trust_boundary must include `{expected}`"
            ));
        }
    }
    Ok(())
}

fn check_review_kit_review_card_readiness(
    entry: &serde_json::Value,
    repair: &RepairQueueProjection,
    context: &str,
) -> Result<(), String> {
    let readiness = entry
        .get("agent_readiness")
        .ok_or_else(|| format!("{context} is missing agent_readiness"))?;
    if !readiness.is_object() {
        return Err(format!("{context} agent_readiness must be an object"));
    }
    let Some(ready) = readiness.get("ready").and_then(serde_json::Value::as_bool) else {
        return Err(format!("{context} agent_readiness.ready must be a boolean"));
    };
    if ready != repair.readiness_ready {
        return Err(format!(
            "{context} agent_readiness.ready must project repair-queue.json value `{}`; got `{ready}`",
            repair.readiness_ready
        ));
    }
    require_expected_value(
        super::require_non_empty_json_str(readiness, "state", context)?,
        &repair.readiness_state,
        &format!("{context} agent_readiness.state"),
    )?;
    require_projected_string_array(
        readiness,
        "reasons",
        &repair.readiness_reasons,
        &format!("{context} agent_readiness"),
    )
}

fn check_review_kit_manual_candidate_handoff(
    handoff: &serde_json::Value,
    manual_candidates: &ManualCandidateIndexProjection,
) -> Result<(), String> {
    let manual = handoff
        .get("manual_candidates")
        .ok_or_else(|| "review-kit.json handoff is missing manual_candidates".to_string())?;
    if !manual.is_object() {
        return Err("review-kit.json handoff manual_candidates must be an object".to_string());
    }
    require_expected_value(
        super::require_non_empty_json_str(
            manual,
            "artifact",
            "review-kit.json handoff manual_candidates",
        )?,
        "manual-candidates.json",
        "review-kit.json handoff manual_candidates artifact",
    )?;
    let count = super::json_usize_at(
        manual,
        "/manual_candidates",
        "review-kit.json handoff manual_candidates",
    )?;
    if count != manual_candidates.count {
        return Err(format!(
            "review-kit.json handoff manual_candidates.manual_candidates is {count}, but manual-candidates.json has {}",
            manual_candidates.count
        ));
    }
    let analyzer_discovered = super::json_usize_at(
        manual,
        "/analyzer_discovered",
        "review-kit.json handoff manual_candidates",
    )?;
    if analyzer_discovered != 0 {
        return Err(
            "review-kit.json handoff manual_candidates analyzer_discovered must stay 0".to_string(),
        );
    }
    require_summary_count_map(
        manual,
        "/operation_families",
        &manual_candidates.operation_families,
        "review-kit.json handoff manual_candidates.operation_families",
    )?;
    require_summary_count_map(
        manual,
        "/evidence_kinds",
        &manual_candidates.evidence_kinds,
        "review-kit.json handoff manual_candidates.evidence_kinds",
    )?;
    require_summary_count_map(
        manual,
        "/proof_modes",
        &manual_candidate_proof_mode_counts(manual_candidates),
        "review-kit.json handoff manual_candidates.proof_modes",
    )?;
    require_summary_count_map(
        manual,
        "/stable_byte_source_classes",
        &manual_candidate_stable_byte_class_counts(manual_candidates),
        "review-kit.json handoff manual_candidates.stable_byte_source_classes",
    )?;
    require_summary_count_map(
        manual,
        "/ledger_states",
        &manual_candidate_ledger_state_counts(manual_candidates),
        "review-kit.json handoff manual_candidates.ledger_states",
    )?;
    require_review_kit_manual_guidance_count(
        manual,
        "with_fix_options",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| !candidate.fix_options.is_empty())
            .count(),
    )?;
    require_review_kit_manual_guidance_count(
        manual,
        "with_test_targets",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| !candidate.test_targets.is_empty())
            .count(),
    )?;
    require_review_kit_manual_guidance_count(
        manual,
        "with_do_not_touch",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| !candidate.do_not_touch.is_empty())
            .count(),
    )?;
    require_review_kit_manual_guidance_count(
        manual,
        "with_oracle_map",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.oracle_map.is_some())
            .count(),
    )?;
    require_review_kit_manual_guidance_count(
        manual,
        "with_proof_mode",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.proof_mode.is_some())
            .count(),
    )?;
    require_review_kit_manual_guidance_count(
        manual,
        "with_fix_boundary",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.fix_boundary.is_some())
            .count(),
    )?;
    require_review_kit_manual_guidance_count(
        manual,
        "with_pr_aperture",
        manual_candidates
            .candidates
            .iter()
            .filter(|candidate| candidate.pr_aperture.is_some())
            .count(),
    )?;
    check_review_kit_stable_byte_seed_summary(manual, manual_candidates)?;
    check_manual_candidate_reviewcard_applicability(
        manual,
        "review-kit.json handoff manual_candidates",
    )?;
    check_review_kit_first_manual_candidate_handoff(manual, manual_candidates)?;
    check_review_kit_manual_candidate_queue_handoff(manual, manual_candidates)?;
    let boundary = super::require_non_empty_json_str(
        manual,
        "trust_boundary",
        "review-kit.json handoff manual_candidates",
    )?;
    for expected in [
        "manual/advisory",
        "not analyzer-discovered ReviewCards",
        "not policy inputs",
        "not witness execution",
        "do not import ReviewCard witness evidence",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "review-kit.json handoff manual_candidates trust_boundary must include `{expected}`"
            ));
        }
    }
    Ok(())
}

fn check_review_kit_stable_byte_seed_summary(
    manual: &serde_json::Value,
    manual_candidates: &ManualCandidateIndexProjection,
) -> Result<(), String> {
    let context = "review-kit.json handoff manual_candidates";
    let Some(with_seed_value) = manual.get("with_stable_byte_seed") else {
        return Ok(());
    };
    let Some(with_seed_u64) = with_seed_value.as_u64() else {
        return Err(format!(
            "{context}.with_stable_byte_seed must be an unsigned integer"
        ));
    };
    let with_seed = usize::try_from(with_seed_u64)
        .map_err(|err| format!("{context}.with_stable_byte_seed is too large: {err}"))?;
    if with_seed > manual_candidates.count {
        return Err(format!(
            "{context}.with_stable_byte_seed is {with_seed}, but manual-candidates.json has {} candidate(s)",
            manual_candidates.count
        ));
    }
    let queue_seed_count = manual
        .get("candidate_queue")
        .and_then(serde_json::Value::as_array)
        .map(|queue| {
            queue
                .iter()
                .filter(|entry| entry.get("stable_byte_seed").is_some())
                .count()
        })
        .unwrap_or(0);
    if with_seed < queue_seed_count {
        return Err(format!(
            "{context}.with_stable_byte_seed is {with_seed}, but candidate_queue contains {queue_seed_count} stable_byte_seed entrie(s)"
        ));
    }
    let source = manual
        .get("stable_byte_seed_source")
        .ok_or_else(|| format!("{context} is missing stable_byte_seed_source"))?;
    if !source.is_object() {
        return Err(format!(
            "{context}.stable_byte_seed_source must be an object"
        ));
    }
    let included = source
        .get("included")
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(|| format!("{context}.stable_byte_seed_source.included must be a boolean"))?;
    let limitation = super::require_non_empty_json_str(
        source,
        "limitation",
        "review-kit.json handoff manual_candidates stable_byte_seed_source",
    )?;
    if included {
        super::require_non_empty_json_str(
            source,
            "path",
            "review-kit.json handoff manual_candidates stable_byte_seed_source",
        )?;
        super::require_non_empty_json_str(
            source,
            "relationship",
            "review-kit.json handoff manual_candidates stable_byte_seed_source",
        )?;
        let rows = super::json_usize_at(
            source,
            "/rows",
            "review-kit.json handoff manual_candidates stable_byte_seed_source",
        )?;
        let matched = super::json_usize_at(
            source,
            "/matched_manual_candidates",
            "review-kit.json handoff manual_candidates stable_byte_seed_source",
        )?;
        if matched != with_seed {
            return Err(format!(
                "{context}.stable_byte_seed_source matched {matched} manual candidate(s), but with_stable_byte_seed is {with_seed}"
            ));
        }
        if rows < matched {
            return Err(format!(
                "{context}.stable_byte_seed_source rows {rows} must be >= matched_manual_candidates {matched}"
            ));
        }
    } else if with_seed != 0 {
        return Err(format!(
            "{context}.with_stable_byte_seed is {with_seed}, but stable_byte_seed_source is not included"
        ));
    }
    for expected in [
        "advisory workflow metadata",
        "not analyzer discovery",
        "not witness execution",
        "not proof",
        "not policy readiness",
        "not a ReviewCard truth",
    ] {
        if !super::text_contains_ignore_ascii_case(limitation, expected) {
            return Err(format!(
                "{context}.stable_byte_seed_source limitation must include `{expected}`"
            ));
        }
    }
    Ok(())
}

fn require_review_kit_manual_guidance_count(
    manual: &serde_json::Value,
    field: &str,
    expected: usize,
) -> Result<(), String> {
    let pointer = format!("/{field}");
    let actual = super::json_usize_at(
        manual,
        &pointer,
        "review-kit.json handoff manual_candidates",
    )?;
    if actual != expected {
        return Err(format!(
            "review-kit.json handoff manual_candidates.{field} is {actual}, expected {expected}"
        ));
    }
    Ok(())
}

fn check_manual_candidate_reviewcard_applicability(
    value: &serde_json::Value,
    context: &str,
) -> Result<(), String> {
    let applicability = value
        .get("reviewcard_artifact_applicability")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| format!("{context} is missing reviewcard_artifact_applicability object"))?;
    for (artifact, decision) in [
        ("cards.json", "reviewcard_only"),
        ("cards.sarif", "reviewcard_only"),
        ("comment-plan.json", "reviewcard_only"),
        ("lsp.json", "reviewcard_only"),
        ("repair-queue.json", "reviewcard_only"),
        ("policy-report.json", "reviewcard_only"),
        ("policy-report.md", "reviewcard_only"),
    ] {
        let entry = applicability.get(artifact).ok_or_else(|| {
            format!("{context} reviewcard_artifact_applicability is missing `{artifact}`")
        })?;
        if !entry.is_object() {
            return Err(format!(
                "{context} reviewcard_artifact_applicability `{artifact}` must be an object"
            ));
        }
        let entry_context = format!("{context} reviewcard_artifact_applicability.{artifact}");
        super::require_json_str(entry, "decision", decision, &entry_context)?;
        if entry
            .get("applies_to_manual_candidates")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        {
            return Err(format!(
                "{entry_context} applies_to_manual_candidates must be false"
            ));
        }
        if entry
            .get("manual_candidate_markers_allowed")
            .and_then(serde_json::Value::as_bool)
            != Some(false)
        {
            return Err(format!(
                "{entry_context} manual_candidate_markers_allowed must be false"
            ));
        }
        let reason = super::require_non_empty_json_str(entry, "reason", &entry_context)?;
        if !super::text_contains_ignore_ascii_case(reason, "manual candidates") {
            return Err(format!(
                "{entry_context} reason must explain manual candidate applicability"
            ));
        }
    }
    Ok(())
}

fn check_review_kit_manual_candidate_queue_handoff(
    manual: &serde_json::Value,
    manual_candidates: &ManualCandidateIndexProjection,
) -> Result<(), String> {
    let limit = super::json_usize_at(
        manual,
        "/candidate_queue_limit",
        "review-kit.json handoff manual_candidates",
    )?;
    if limit != MANUAL_CANDIDATE_REVIEW_KIT_QUEUE_LIMIT {
        return Err(format!(
            "review-kit.json handoff manual_candidates candidate_queue_limit is {limit}, expected {MANUAL_CANDIDATE_REVIEW_KIT_QUEUE_LIMIT}"
        ));
    }
    let queue = super::json_array_at(
        manual,
        "/candidate_queue",
        "review-kit.json handoff manual_candidates",
    )?;
    let expected_queue_len = manual_candidates.count.min(limit);
    if queue.len() != expected_queue_len {
        return Err(format!(
            "review-kit.json handoff manual_candidates candidate_queue has {} entries, expected {expected_queue_len}",
            queue.len()
        ));
    }
    let omitted = super::json_usize_at(
        manual,
        "/omitted_candidates",
        "review-kit.json handoff manual_candidates",
    )?;
    let expected_omitted = manual_candidates.count.saturating_sub(queue.len());
    if omitted != expected_omitted {
        return Err(format!(
            "review-kit.json handoff manual_candidates omitted_candidates is {omitted}, expected {expected_omitted}"
        ));
    }
    for (index, entry) in queue.iter().enumerate() {
        let expected = &manual_candidates.candidates[index];
        check_review_kit_manual_candidate_queue_entry(entry, expected, index)?;
    }
    Ok(())
}

fn check_review_kit_manual_candidate_queue_entry(
    entry: &serde_json::Value,
    expected: &ManualCandidateProjection,
    index: usize,
) -> Result<(), String> {
    let context = format!("review-kit.json handoff manual_candidates candidate_queue[{index}]");
    let id = super::require_non_empty_json_str(entry, "id", &context)?;
    if id != expected.id {
        return Err(format!(
            "{context} id `{id}` must match manual-candidates.json candidate `{}`",
            expected.id
        ));
    }
    super::require_json_str(entry, "source", "manual", &context)?;
    if entry.get("manual_candidate") != Some(&serde_json::Value::Bool(true)) {
        return Err(format!("{context} manual_candidate must be true"));
    }
    if entry.get("analyzer_discovered") != Some(&serde_json::Value::Bool(false)) {
        return Err(format!("{context} analyzer_discovered must be false"));
    }
    super::require_non_empty_json_str(entry, "title", &context)?;
    require_expected_value(
        super::require_non_empty_json_str(entry, "location_text", &context)?,
        &expected.location_text,
        &format!("{context} location_text"),
    )?;
    require_expected_value(
        super::require_non_empty_json_str(entry, "title", &context)?,
        &expected.title,
        &format!("{context} title"),
    )?;
    require_expected_value(
        super::require_non_empty_json_str(entry, "operation_family", &context)?,
        &expected.operation_family,
        &format!("{context} operation_family"),
    )?;
    let evidence_refs = super::json_usize_at(entry, "/evidence_refs", &context)?;
    if evidence_refs != expected.evidence_refs {
        return Err(format!(
            "{context} evidence_refs is {evidence_refs}, expected {}",
            expected.evidence_refs
        ));
    }
    let handoff = entry
        .get("implementer_handoff")
        .ok_or_else(|| format!("{context} is missing implementer_handoff"))?;
    if !handoff.is_object() {
        return Err(format!("{context} implementer_handoff must be an object"));
    }
    if handoff != &expected.implementer_handoff {
        return Err(format!(
            "{context} implementer_handoff must match manual-candidates.json candidate `{}` implementer_handoff",
            expected.id
        ));
    }
    for (field, command) in [
        ("explain", "unsafe-review explain "),
        ("context_json", "unsafe-review context "),
        ("witness_plan", "unsafe-review candidate witness-plan "),
    ] {
        let text = super::require_non_empty_json_str(entry, field, &context)?;
        if !text.starts_with(command) || !text.contains(id) {
            return Err(format!("{context} {field} must reference `{id}`"));
        }
    }
    if let Some(seed) = entry.get("stable_byte_seed") {
        check_review_kit_stable_byte_seed(seed, expected, &context)?;
    }
    Ok(())
}

fn check_review_kit_stable_byte_seed(
    seed: &serde_json::Value,
    expected: &ManualCandidateProjection,
    context: &str,
) -> Result<(), String> {
    let context = format!("{context} stable_byte_seed");
    for field in [
        "source",
        "seed_id",
        "ledger_state",
        "candidate_family",
        "surface",
        "manual_candidate",
        "safe_js_caller",
        "rust_native_sink",
        "proof_mode",
        "suggested_first_pr",
        "manual_candidate_pr_aperture",
        "owner_lane",
    ] {
        super::require_non_empty_json_str(seed, field, &context)?;
    }
    require_non_empty_string_array(seed, "triage_labels", &context)?;
    require_projected_optional_str(
        seed,
        "candidate_family",
        &expected.stable_byte_source_class(),
        &context,
    )?;
    require_projected_optional_str(
        seed,
        "ledger_state",
        &expected.stable_byte_ledger_state,
        &context,
    )?;
    require_stable_byte_seed_projection(seed, "safe_js_caller", expected, "source", &context)?;
    require_stable_byte_seed_projection(seed, "rust_native_sink", expected, "sink", &context)?;
    require_projected_optional_str(
        seed,
        "manual_candidate_pr_aperture",
        &expected.pr_aperture,
        &context,
    )?;
    if let Some(proof_mode) = &expected.proof_mode {
        require_projected_str(seed, "proof_mode", &proof_mode.kind, &context)?;
    }
    let consistency = seed
        .get("candidate_consistency")
        .ok_or_else(|| format!("{context} is missing candidate_consistency"))?;
    for field in [
        "stable_byte_class_matches_manual_candidate",
        "proof_mode_matches_manual_candidate",
        "ledger_state_matches_manual_candidate",
        "safe_js_caller_matches_manual_candidate",
        "rust_native_sink_matches_manual_candidate",
        "suggested_first_pr_has_manual_candidate_pr_aperture",
    ] {
        if consistency.get(field).and_then(serde_json::Value::as_bool) != Some(true) {
            return Err(format!(
                "{context} candidate_consistency.{field} must be true"
            ));
        }
    }
    let boundary = super::require_non_empty_json_str(seed, "trust_boundary", &context)?;
    for expected_text in [
        "advisory workflow metadata",
        "not analyzer discovery",
        "not witness execution",
        "not proof",
        "not policy readiness",
        "not a ReviewCard truth",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected_text) {
            return Err(format!(
                "{context} trust_boundary must include `{expected_text}`"
            ));
        }
    }
    Ok(())
}

fn check_review_kit_first_manual_candidate_handoff(
    manual: &serde_json::Value,
    manual_candidates: &ManualCandidateIndexProjection,
) -> Result<(), String> {
    let Some(first_candidate) = manual.get("first_candidate") else {
        return Err(
            "review-kit.json handoff manual_candidates is missing first_candidate".to_string(),
        );
    };
    if manual_candidates.count == 0 {
        if first_candidate.is_null() {
            return Ok(());
        }
        return Err(
            "review-kit.json handoff manual_candidates first_candidate must be null when count is 0"
                .to_string(),
        );
    }
    if !first_candidate.is_object() {
        return Err(
            "review-kit.json handoff manual_candidates first_candidate must be an object when candidates exist"
                .to_string(),
        );
    }
    let id = super::require_non_empty_json_str(
        first_candidate,
        "id",
        "review-kit.json handoff manual_candidates first_candidate",
    )?;
    if !manual_candidates.ids.contains(id) {
        return Err(format!(
            "review-kit.json handoff manual_candidates first_candidate id `{id}` is not present in manual-candidates.json"
        ));
    }
    let Some(expected_first_id) = manual_candidates.first_id.as_deref() else {
        return Err(
            "review-kit.json handoff manual_candidates has a first_candidate but manual-candidates.json has no first candidate"
                .to_string(),
        );
    };
    if id != expected_first_id {
        return Err(format!(
            "review-kit.json handoff manual_candidates first_candidate id `{id}` must match first manual-candidates.json candidate `{expected_first_id}`"
        ));
    }
    super::require_json_str(
        first_candidate,
        "source",
        "manual",
        "review-kit.json handoff manual_candidates first_candidate",
    )?;
    if first_candidate.get("manual_candidate") != Some(&serde_json::Value::Bool(true)) {
        return Err(
            "review-kit.json handoff manual_candidates first_candidate manual_candidate must be true"
                .to_string(),
        );
    }
    if first_candidate.get("analyzer_discovered") != Some(&serde_json::Value::Bool(false)) {
        return Err(
            "review-kit.json handoff manual_candidates first_candidate analyzer_discovered must be false"
                .to_string(),
        );
    }
    let expected = manual_candidates
        .candidates
        .first()
        .ok_or_else(|| "manual-candidates.json has no first candidate".to_string())?;
    let handoff = first_candidate.get("implementer_handoff").ok_or_else(|| {
        "review-kit.json handoff manual_candidates first_candidate is missing implementer_handoff"
            .to_string()
    })?;
    if !handoff.is_object() {
        return Err(
            "review-kit.json handoff manual_candidates first_candidate implementer_handoff must be an object"
                .to_string(),
        );
    }
    if handoff != &expected.implementer_handoff {
        return Err(format!(
            "review-kit.json handoff manual_candidates first_candidate implementer_handoff must match manual-candidates.json candidate `{}` implementer_handoff",
            expected.id
        ));
    }
    for (field, command) in [
        ("explain", "unsafe-review explain "),
        ("context_json", "unsafe-review context "),
        ("witness_plan", "unsafe-review candidate witness-plan "),
    ] {
        let text = super::require_non_empty_json_str(
            first_candidate,
            field,
            "review-kit.json handoff manual_candidates first_candidate",
        )?;
        if !text.starts_with(command) || !text.contains(id) {
            return Err(format!(
                "review-kit.json handoff manual_candidates first_candidate {field} must reference `{id}`"
            ));
        }
    }
    Ok(())
}

fn check_review_kit_top_card_handoff(
    handoff: &serde_json::Value,
    top_card_id: Option<&str>,
    card_count: usize,
) -> Result<(), String> {
    let Some(top_card) = handoff.get("top_card") else {
        return Err("review-kit.json handoff is missing top_card".to_string());
    };
    if card_count == 0 {
        if top_card.is_null() {
            return Ok(());
        }
        return Err(
            "review-kit.json handoff top_card must be null when no cards exist".to_string(),
        );
    }

    if !top_card.is_object() {
        return Err(
            "review-kit.json handoff top_card must be an object when cards exist".to_string(),
        );
    }
    let handoff_card_id =
        super::require_non_empty_json_str(top_card, "card_id", "review-kit.json handoff top_card")?;
    if Some(handoff_card_id) != top_card_id {
        return Err(format!(
            "review-kit.json handoff top_card card_id `{handoff_card_id}` does not match top_card_id `{}`",
            top_card_id.unwrap_or("<missing>")
        ));
    }

    let explain =
        super::require_non_empty_json_str(top_card, "explain", "review-kit.json handoff top_card")?;
    if !explain.starts_with("unsafe-review explain ") || !explain.contains(handoff_card_id) {
        return Err(format!(
            "review-kit.json handoff top_card explain must reference `{handoff_card_id}`"
        ));
    }

    let context_json = super::require_non_empty_json_str(
        top_card,
        "context_json",
        "review-kit.json handoff top_card",
    )?;
    if !context_json.starts_with("unsafe-review context ")
        || !context_json.contains(handoff_card_id)
        || !context_json.contains("--json")
    {
        return Err(format!(
            "review-kit.json handoff top_card context_json must reference `{handoff_card_id}` and include `--json`"
        ));
    }

    Ok(())
}

fn check_review_kit_artifact_path(path: &str) -> Result<(), String> {
    let artifact = Path::new(path);
    if artifact.is_absolute() {
        return Err(artifact_identity_error(
            path,
            "path",
            "relative bundle-local path",
            path,
        ));
    }
    if artifact.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(artifact_identity_error(
            path,
            "path",
            "relative bundle-local path without escape components",
            path,
        ));
    }
    Ok(())
}

fn first_pr_artifact_identity(path: &str) -> Option<&'static ArtifactIdentity> {
    FIRST_PR_ARTIFACT_IDENTITIES
        .iter()
        .find(|identity| identity.path == path)
}

fn require_artifact_identity_string<'a>(
    value: &'a serde_json::Value,
    artifact: &str,
    field: &str,
    expected: &str,
) -> Result<&'a str, String> {
    let Some(actual) = value.get(field) else {
        return Err(artifact_identity_error(
            artifact, field, expected, "missing",
        ));
    };
    let Some(actual) = actual.as_str() else {
        return Err(artifact_identity_error(
            artifact,
            field,
            expected,
            &json_identity_actual(actual),
        ));
    };
    if actual.trim().is_empty() {
        return Err(artifact_identity_error(artifact, field, expected, "empty"));
    }
    Ok(actual)
}

fn require_artifact_identity_value(
    entry: &serde_json::Value,
    identity: &ArtifactIdentity,
    field: &str,
    expected: &str,
) -> Result<(), String> {
    let actual = require_artifact_identity_string(entry, identity.path, field, expected)?;
    if actual == expected {
        Ok(())
    } else {
        Err(artifact_identity_error(
            identity.path,
            field,
            expected,
            actual,
        ))
    }
}

fn check_review_kit_artifact_schema_version(
    entry: &serde_json::Value,
    identity: &ArtifactIdentity,
) -> Result<(), String> {
    match identity.schema_version {
        Some(expected) => {
            require_artifact_identity_value(entry, identity, "schema_version", expected)
        }
        None => match entry.get("schema_version") {
            Some(serde_json::Value::Null) => Ok(()),
            Some(actual) => Err(artifact_identity_error(
                identity.path,
                "schema_version",
                "null",
                &json_identity_actual(actual),
            )),
            None => Err(artifact_identity_error(
                identity.path,
                "schema_version",
                "null",
                "missing",
            )),
        },
    }
}

fn check_artifact_payload_schema_version(
    dir: &Path,
    identity: &ArtifactIdentity,
) -> Result<(), String> {
    let Some(expected) = identity.schema_version else {
        return Ok(());
    };
    let payload = super::parse_json_file(&dir.join(identity.path))?;
    let field = if identity.format == "sarif" {
        "version"
    } else {
        "schema_version"
    };
    let Some(actual) = payload.get(field) else {
        return Err(artifact_identity_error(
            identity.path,
            field,
            expected,
            "missing",
        ));
    };
    let Some(actual) = actual.as_str() else {
        return Err(artifact_identity_error(
            identity.path,
            field,
            expected,
            &json_identity_actual(actual),
        ));
    };
    if actual == expected {
        Ok(())
    } else {
        Err(artifact_identity_error(
            identity.path,
            field,
            expected,
            actual,
        ))
    }
}

fn require_supported_review_kit_tool_version(review_kit: &serde_json::Value) -> Result<(), String> {
    let expected = ">=0.3.8 semantic version";
    let actual =
        require_artifact_identity_string(review_kit, "review-kit.json", "tool_version", expected)?;
    let Some(version) = parse_semver_core(actual) else {
        return Err(artifact_identity_error(
            "review-kit.json",
            "tool_version",
            expected,
            actual,
        ));
    };
    let core = (version.0, version.1, version.2);
    if core > MINIMUM_FIRST_PR_PRODUCER_VERSION
        || (core == MINIMUM_FIRST_PR_PRODUCER_VERSION && !version.3)
    {
        Ok(())
    } else {
        Err(artifact_identity_error(
            "review-kit.json",
            "tool_version",
            expected,
            actual,
        ))
    }
}

fn parse_semver_core(value: &str) -> Option<(u64, u64, u64, bool)> {
    let (core_and_prerelease, build) = value
        .split_once('+')
        .map_or((value, None), |(core, build)| (core, Some(build)));
    if build.is_some_and(|build| !valid_semver_identifiers(build, false))
        || core_and_prerelease.contains('+')
    {
        return None;
    }
    let (core, prerelease) = core_and_prerelease
        .split_once('-')
        .map_or((core_and_prerelease, None), |(core, prerelease)| {
            (core, Some(prerelease))
        });
    if prerelease.is_some_and(|prerelease| !valid_semver_identifiers(prerelease, true)) {
        return None;
    }
    let mut parts = core.split('.');
    let major = parse_semver_numeric(parts.next()?)?;
    let minor = parse_semver_numeric(parts.next()?)?;
    let patch = parse_semver_numeric(parts.next()?)?;
    if parts.next().is_some() {
        None
    } else {
        Some((major, minor, patch, prerelease.is_some()))
    }
}

fn parse_semver_numeric(value: &str) -> Option<u64> {
    if value.is_empty()
        || !value.bytes().all(|byte| byte.is_ascii_digit())
        || (value.len() > 1 && value.starts_with('0'))
    {
        None
    } else {
        value.parse().ok()
    }
}

fn valid_semver_identifiers(value: &str, reject_numeric_leading_zero: bool) -> bool {
    !value.is_empty()
        && value.split('.').all(|identifier| {
            !identifier.is_empty()
                && identifier
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                && !(reject_numeric_leading_zero
                    && identifier.len() > 1
                    && identifier.starts_with('0')
                    && identifier.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

fn json_identity_actual(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_string(),
        serde_json::Value::Bool(_) => "boolean".to_string(),
        serde_json::Value::Number(_) => "number".to_string(),
        serde_json::Value::String(value) => value.clone(),
        serde_json::Value::Array(_) => "array".to_string(),
        serde_json::Value::Object(_) => "object".to_string(),
    }
}

fn artifact_identity_error(artifact: &str, field: &str, expected: &str, actual: &str) -> String {
    format!(
        "artifact identity mismatch: artifact=`{artifact}` field=`{field}` expected=`{expected}` actual=`{actual}`"
    )
}

fn require_text_mentions_all_card_ids(
    text: &str,
    path: &Path,
    card_ids: &BTreeSet<String>,
) -> Result<(), String> {
    for card_id in card_ids {
        if !text.contains(card_id) {
            return Err(format!(
                "{} must mention ReviewCard id `{card_id}`",
                path.display()
            ));
        }
    }
    Ok(())
}

fn require_text_mentions_only_known_card_ids(
    text: &str,
    path: &Path,
    card_ids: &BTreeSet<String>,
) -> Result<(), String> {
    for card_id in markdown_review_card_ids(text) {
        if !card_ids.contains(&card_id) {
            return Err(format!(
                "{} mentions unknown ReviewCard id `{card_id}`",
                path.display()
            ));
        }
    }
    Ok(())
}

fn markdown_review_card_ids(text: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find('`') {
            let after_start = &rest[start + 1..];
            let Some(end) = after_start.find('`') else {
                break;
            };
            let candidate = &after_start[..end];
            if looks_like_markdown_card_id(candidate) {
                ids.insert(candidate.to_string());
            }
            rest = &after_start[end + 1..];
        }
    }
    ids
}

fn looks_like_markdown_card_id(value: &str) -> bool {
    (value.starts_with("UR-") || value.starts_with("card-"))
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
}

fn require_markdown_top_card_projection(
    text: &str,
    path: &Path,
    card_projections: &BTreeMap<String, CardProjection>,
) -> Result<(), String> {
    if card_projections.is_empty() {
        return Ok(());
    }

    let card_id = markdown_top_card_id(text, path)?;
    let mut top_card_class = None;
    let mut top_card_location = None;
    let mut top_card_operation = None;
    let mut top_card_operation_family = None;
    let mut top_card_proof_path = None;
    let mut top_card_hypothesis = None;
    let mut top_card_build_this_first = None;
    let mut top_card_missing_evidence = None;
    let mut top_card_primary_route = None;
    let mut top_card_next_action = None;
    let mut top_card_confirmation_step = None;
    let mut top_card_explain_command = None;
    let mut top_card_agent_context_command = None;

    let top_card_text = markdown_top_card_section(text);
    for line in top_card_text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("- Class: `") {
            let Some((class_name, _)) = rest.split_once('`') else {
                continue;
            };
            top_card_class = Some(class_name.to_string());
        } else if let Some(location) = trimmed.strip_prefix("- Location: ") {
            top_card_location = Some(location.to_string());
        } else if let Some(rest) = trimmed.strip_prefix("- Operation: `") {
            // Operation text can quote bindings with its own backticks.
            let Some(operation) = rest.strip_suffix('`') else {
                continue;
            };
            top_card_operation = Some(operation.to_string());
        } else if let Some(rest) = trimmed.strip_prefix("- Operation family: `") {
            let Some((operation_family, _)) = rest.split_once('`') else {
                continue;
            };
            top_card_operation_family = Some(operation_family.to_string());
        } else if let Some(rest) = trimmed.strip_prefix("- Proof path: `") {
            let Some((proof_path, _)) = rest.split_once('`') else {
                continue;
            };
            top_card_proof_path = Some(proof_path.to_string());
        } else if let Some(hypothesis) = trimmed.strip_prefix("- Hypothesis to confirm: ") {
            top_card_hypothesis = Some(hypothesis.to_string());
        } else if let Some(build_this_first) = trimmed.strip_prefix("- Build/run this first: ") {
            top_card_build_this_first = Some(build_this_first.to_string());
        } else if let Some(missing_evidence) = trimmed
            .strip_prefix("- Missing evidence: ")
            .or_else(|| trimmed.strip_prefix("- Missing/weak evidence: "))
        {
            top_card_missing_evidence = Some(missing_evidence.to_string());
        } else if let Some(rest) = trimmed
            .strip_prefix("- Primary route: `")
            .or_else(|| trimmed.strip_prefix("- Witness route: `"))
        {
            let Some((route_kind, after_kind)) = rest.split_once('`') else {
                continue;
            };
            let Some(route_reason) = after_kind.strip_prefix(" because ") else {
                continue;
            };
            top_card_primary_route = Some((route_kind.to_string(), route_reason.to_string()));
        } else if let Some(next_action) = trimmed
            .strip_prefix("- Next action: ")
            .or_else(|| trimmed.strip_prefix("- Next reviewer action: "))
        {
            top_card_next_action = Some(next_action.to_string());
        } else if let Some(confirmation_step) = trimmed.strip_prefix("- Confirmation step: ") {
            top_card_confirmation_step = Some(confirmation_step.to_string());
        } else if let Some(rest) = trimmed.strip_prefix("- Explain: `") {
            let Some((command, _)) = rest.split_once('`') else {
                continue;
            };
            top_card_explain_command = Some(command.to_string());
        } else if let Some(rest) = trimmed.strip_prefix("- Agent context: `") {
            let Some((command, _)) = rest.split_once('`') else {
                continue;
            };
            top_card_agent_context_command = Some(command.to_string());
        }
    }

    let card = card_projections.get(&card_id).ok_or_else(|| {
        format!(
            "{} top card id `{card_id}` is not present in cards.json",
            path.display()
        )
    })?;

    if path.ends_with("pr-summary.md") {
        require_summary_confirmation(top_card_text, card, path, "reviewer cockpit")?;
    }

    let Some(actual_class) = top_card_class else {
        return Err(format!(
            "{} must include a top ReviewCard class line",
            path.display()
        ));
    };
    require_expected_value(
        &actual_class,
        &card.class_name,
        &format!("{} top card `{card_id}` class", path.display()),
    )?;

    let Some(actual_location) = top_card_location else {
        return Err(format!(
            "{} must include a top ReviewCard location line",
            path.display()
        ));
    };
    let compact = path.ends_with("github-summary.md") && top_card_build_this_first.is_none();
    let expected_path = if compact {
        unsafe_review_core::github_summary_preview(&card.path, "path")
    } else {
        card.path.clone()
    };
    let expected_location = format!("{}:{}", expected_path, card.line);
    require_expected_value(
        &actual_location,
        &expected_location,
        &format!("{} top card `{card_id}` location", path.display()),
    )?;

    let Some(actual_operation) = top_card_operation else {
        return Err(format!(
            "{} must include a top ReviewCard operation line",
            path.display()
        ));
    };
    let expected_operation = if compact {
        unsafe_review_core::github_summary_preview(
            &collapse_whitespace(&card.operation),
            "operation",
        )
    } else {
        card.operation.clone()
    };
    require_expected_value(
        &actual_operation,
        &expected_operation,
        &format!("{} top card `{card_id}` operation", path.display()),
    )?;

    let Some(actual_operation_family) = top_card_operation_family else {
        return Err(format!(
            "{} must include a top ReviewCard operation family line",
            path.display()
        ));
    };
    require_expected_value(
        &actual_operation_family,
        &card.operation_family,
        &format!("{} top card `{card_id}` operation family", path.display()),
    )?;

    let Some(actual_proof_path) = top_card_proof_path else {
        return Err(format!(
            "{} must include a top ReviewCard proof path line",
            path.display()
        ));
    };
    require_expected_value(
        &actual_proof_path,
        &card.proof_path,
        &format!("{} top card `{card_id}` proof path", path.display()),
    )?;

    let Some(actual_hypothesis) = top_card_hypothesis else {
        return Err(format!(
            "{} must include a top ReviewCard hypothesis-to-confirm line",
            path.display()
        ));
    };
    if let Some(build) = top_card_build_this_first {
        require_top_card_hypothesis_text(&actual_hypothesis, path, &card_id, card)?;
        require_top_card_build_this_first_text(&build, path, &card_id, card)?;
        require_top_card_minimal_repro_text(top_card_text, path, &card_id, card)?;
    } else if path.ends_with("github-summary.md") {
        // Only the GitHub fragment can refer to the full recipe. The
        // reviewer cockpit must still pass every projection check above.
        require_expected_value(
            &actual_hypothesis,
            &format!(
                "static `{}` ReviewCard. Confirm with external evidence before claiming observed runtime behavior.",
                card.class_name
            ),
            &format!("{} compact top card hypothesis", path.display()),
        )?;
        super::require_text_contains(
            top_card_text,
            &format!(
                "- Minimal repro cue: See `pr-summary.md` for build steps and limitations for `{card_id}`."
            ),
            path,
        )?;
        let full_path = path.with_file_name("pr-summary.md");
        let full = super::read_to_string(&full_path)?;
        require_expected_value(
            &markdown_top_card_id(&full, &full_path)?,
            &card_id,
            "pr-summary.md top card referenced by github-summary.md",
        )?;
    } else {
        return Err(format!(
            "{} must include a top ReviewCard build/run-this-first line",
            path.display()
        ));
    }

    let Some(actual_missing_evidence) = top_card_missing_evidence else {
        return Err(format!(
            "{} must include a top ReviewCard missing evidence line",
            path.display()
        ));
    };
    require_expected_value(
        &actual_missing_evidence,
        &expected_missing_summary(card),
        &format!("{} top card `{card_id}` missing evidence", path.display()),
    )?;

    if let Some(expected_route) = card.witness_routes.first() {
        let Some((actual_route_kind, actual_route_reason)) = top_card_primary_route else {
            return Err(format!(
                "{} must include a top ReviewCard primary route line",
                path.display()
            ));
        };
        require_expected_value(
            &actual_route_kind,
            &expected_route.kind,
            &format!("{} top card `{card_id}` primary route kind", path.display()),
        )?;
        require_expected_value(
            &actual_route_reason,
            &expected_route.reason,
            &format!(
                "{} top card `{card_id}` primary route reason",
                path.display()
            ),
        )?;
        if let Some(command) = &expected_route.command {
            require_top_card_primary_route_command(
                top_card_text,
                path,
                &card_id,
                &expected_route.kind,
                &expected_route.reason,
                command,
            )?;
        }
    }

    let Some(actual_next_action) = top_card_next_action else {
        return Err(format!(
            "{} must include a top ReviewCard next action line",
            path.display()
        ));
    };
    require_expected_value(
        &actual_next_action,
        &card.next_action,
        &format!("{} top card `{card_id}` next action", path.display()),
    )?;

    let Some(actual_confirmation_step) = top_card_confirmation_step else {
        return Err(format!(
            "{} must include a top ReviewCard confirmation step line",
            path.display()
        ));
    };
    require_top_card_confirmation_step_text(&actual_confirmation_step, path, &card_id, card)?;

    let Some(actual_explain_command) = top_card_explain_command else {
        return Err(format!(
            "{} must include a top ReviewCard explain command line",
            path.display()
        ));
    };
    require_expected_value(
        &actual_explain_command,
        &format!("unsafe-review explain {card_id}"),
        &format!("{} top card `{card_id}` explain command", path.display()),
    )?;

    let Some(actual_agent_context_command) = top_card_agent_context_command else {
        return Err(format!(
            "{} must include a top ReviewCard agent context command line",
            path.display()
        ));
    };
    require_expected_value(
        &actual_agent_context_command,
        &format!("unsafe-review context {card_id} --json"),
        &format!(
            "{} top card `{card_id}` agent context command",
            path.display()
        ),
    )
}

fn require_top_card_build_this_first_text(
    actual: &str,
    path: &Path,
    card_id: &str,
    card: &CardProjection,
) -> Result<(), String> {
    let expected = expected_comment_build_this_first(card);
    require_expected_value(
        actual,
        &expected.summary,
        &format!(
            "{} top card `{card_id}` build/run-this-first",
            path.display()
        ),
    )
}

fn require_top_card_minimal_repro_text(
    text: &str,
    path: &Path,
    card_id: &str,
    card: &CardProjection,
) -> Result<(), String> {
    let expected = expected_comment_minimal_repro(card);
    if !text.contains("- Minimal repro cue:") {
        return Err(format!(
            "{} top card `{card_id}` must include a minimal repro cue",
            path.display()
        ));
    }
    for step in &expected.steps {
        if !text.contains(step) {
            return Err(format!(
                "{} top card `{card_id}` minimal repro cue must include `{step}`",
                path.display()
            ));
        }
    }
    if !text.contains(expected.limitation) {
        return Err(format!(
            "{} top card `{card_id}` minimal repro cue must include limitation `{}`",
            path.display(),
            expected.limitation
        ));
    }
    Ok(())
}

fn require_top_card_hypothesis_text(
    actual: &str,
    path: &Path,
    card_id: &str,
    card: &CardProjection,
) -> Result<(), String> {
    for expected in [
        "static",
        "ReviewCard",
        "confirm with external evidence",
        "observed runtime behavior",
    ] {
        if !actual.contains(expected) {
            return Err(format!(
                "{} top card `{card_id}` hypothesis must include `{expected}`",
                path.display()
            ));
        }
    }
    if !actual.contains(&format!("`{}`", card.class_name)) {
        return Err(format!(
            "{} top card `{card_id}` hypothesis must include class `{}`",
            path.display(),
            card.class_name
        ));
    }
    if !actual.contains(&collapse_whitespace(&card.operation)) {
        return Err(format!(
            "{} top card `{card_id}` hypothesis must include operation `{}`",
            path.display(),
            card.operation
        ));
    }
    Ok(())
}

fn require_top_card_confirmation_step_text(
    actual: &str,
    path: &Path,
    card_id: &str,
    card: &CardProjection,
) -> Result<(), String> {
    if !actual.contains("matching receipt") && !actual.contains("before upgrading confidence") {
        return Err(format!(
            "{} top card `{card_id}` confirmation step must name receipt or confidence-upgrade limits",
            path.display()
        ));
    }
    if let Some(command) = card.verify_commands.first() {
        for expected in ["build/run", "first", "matching receipt"] {
            if !actual.contains(expected) {
                return Err(format!(
                    "{} top card `{card_id}` confirmation step must include `{expected}`",
                    path.display()
                ));
            }
        }
        if !actual.contains(command) {
            return Err(format!(
                "{} top card `{card_id}` confirmation step must include verify command `{command}`",
                path.display()
            ));
        }
    }
    Ok(())
}

fn markdown_top_card_section(text: &str) -> &str {
    let Some((start, heading)) = ["## Top card", "## Reviewer cockpit"]
        .into_iter()
        .find_map(|heading| text.find(heading).map(|start| (start, heading)))
    else {
        return text;
    };
    let section = &text[start..];
    let Some(next_section) = section
        .get(heading.len()..)
        .and_then(|rest| rest.find("\n## ").map(|index| heading.len() + index))
    else {
        return section;
    };
    &section[..next_section]
}

fn expected_missing_summary(card: &CardProjection) -> String {
    if card.missing.is_empty() {
        "No missing evidence recorded".to_string()
    } else {
        card.missing.join("; ")
    }
}

fn require_top_card_primary_route_command(
    text: &str,
    path: &Path,
    card_id: &str,
    route_kind: &str,
    route_reason: &str,
    command: &str,
) -> Result<(), String> {
    let expected = format!(
        "- Primary route: `{route_kind}` because {route_reason}\n\n```bash\n{command}\n```"
    );
    let expected_front_panel = format!(
        "- Witness route: `{route_kind}` because {route_reason}\n  - Suggested command:\n\n```bash\n{command}\n```"
    );
    if text.contains(&expected) || text.contains(&expected_front_panel) {
        Ok(())
    } else {
        Err(format!(
            "{} top card `{card_id}` primary route command must include fenced command `{command}`",
            path.display()
        ))
    }
}

fn reject_manual_candidate_markers(value: &serde_json::Value, context: &str) -> Result<(), String> {
    match value {
        serde_json::Value::Object(object) => {
            for field in ["manual_candidate", "analyzer_discovered"] {
                if object.contains_key(field) {
                    return Err(format!(
                        "{context} must not include `{field}`; manual candidates belong only in manual-candidates.json or the review-kit manual handoff"
                    ));
                }
            }
            if object.get("source").and_then(serde_json::Value::as_str) == Some("manual") {
                return Err(format!(
                    "{context} must not set source = manual; manual candidates belong only in manual-candidates.json or the review-kit manual handoff"
                ));
            }
            for (key, value) in object {
                reject_manual_candidate_markers(value, &format!("{context}/{key}"))?;
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                reject_manual_candidate_markers(item, &format!("{context}/{idx}"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn check_advisory_artifact_set(dir: &Path) -> Result<AdvisoryArtifactSummary, String> {
    let manifest = check_cards_json_artifact(dir)?;
    check_pr_summary_artifact(dir, &manifest)?;
    check_sarif_artifact(dir, &manifest)?;
    let repair_queue_projections = check_repair_queue_artifact(
        dir,
        manifest.changed_files,
        manifest.changed_rust_files,
        manifest.changed_non_rust_files,
        manifest.card_count,
        &manifest.card_ids,
        &manifest.card_projections,
    )?;
    check_comment_plan_artifact(dir, &manifest, &repair_queue_projections)?;

    Ok(AdvisoryArtifactSummary {
        card_ids: manifest.card_ids,
        card_order: manifest.card_order,
        card_projections: manifest.card_projections,
        repair_queue_projections,
        movement: manifest.movement,
        scope: manifest.scope,
        changed_files: manifest.changed_files,
        changed_rust_files: manifest.changed_rust_files,
        changed_non_rust_files: manifest.changed_non_rust_files,
        card_count: manifest.card_count,
        open_actionable_gaps: manifest.open_actionable_gaps,
        high_priority_cards: manifest.high_priority_cards,
    })
}

fn check_cards_json_artifact(dir: &Path) -> Result<AdvisoryArtifactManifest, String> {
    if !dir.is_dir() {
        return Err(format!(
            "advisory artifact directory missing: {}",
            dir.display()
        ));
    }

    let cards = super::parse_json_file(&dir.join("cards.json"))?;
    reject_manual_candidate_markers(&cards, "cards.json")?;
    super::require_json_str(&cards, "schema_version", "0.2", "cards.json")?;
    super::require_json_str(&cards, "tool", "unsafe-review", "cards.json")?;
    super::require_json_str(&cards, "policy", "advisory", "cards.json")?;
    super::require_json_array(&cards, "cards", "cards.json")?;
    let cards_boundary = cards
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "cards.json is missing trust_boundary".to_string())?;
    super::require_boundary_text(cards_boundary, "cards.json")?;
    let scope = super::require_non_empty_json_str(&cards, "scope", "cards.json")?.to_string();
    require_known_advisory_scope(&scope)?;
    let card_ids = super::advisory_card_ids(&cards)?;
    let card_order = advisory_card_order(&cards)?;
    let card_projections = advisory_card_projections(&cards)?;
    let card_count = card_ids.len();
    let changed_files = super::json_usize_at(&cards, "/summary/changed_files", "cards.json")?;
    let changed_rust_files =
        super::json_usize_at(&cards, "/summary/changed_rust_files", "cards.json")?;
    let changed_non_rust_files =
        super::json_usize_at(&cards, "/summary/changed_non_rust_files", "cards.json")?;
    let summary_cards = super::json_usize_at(&cards, "/summary/cards", "cards.json")?;
    let open_actionable_gaps =
        super::json_usize_at(&cards, "/summary/open_actionable_gaps", "cards.json")?;
    let movement = gate_movement_from_cards_summary(&cards)?;
    if summary_cards != card_count {
        return Err(format!(
            "cards.json summary.cards is {summary_cards}, but cards array has {card_count}"
        ));
    }
    let high_priority_cards = card_projections
        .values()
        .filter(|card| card.priority == "high")
        .count();

    Ok(AdvisoryArtifactManifest {
        card_ids,
        card_order,
        card_projections,
        movement,
        scope,
        changed_files,
        changed_rust_files,
        changed_non_rust_files,
        card_count,
        open_actionable_gaps,
        high_priority_cards,
    })
}

fn gate_movement_from_cards_summary(
    cards: &serde_json::Value,
) -> Result<GateMovementProjection, String> {
    Ok(GateMovementProjection {
        new_gaps: super::json_usize_at(cards, "/summary/new_gaps", "cards.json")?,
        worsened_gaps: super::json_usize_at(cards, "/summary/worsened_gaps", "cards.json")?,
        improved_gaps: super::json_usize_at(cards, "/summary/improved_gaps", "cards.json")?,
        resolved_gaps: super::json_usize_at(cards, "/summary/resolved_gaps", "cards.json")?,
        inherited_gaps: super::json_usize_at(cards, "/summary/inherited_gaps", "cards.json")?,
    })
}

fn check_pr_summary_artifact(
    dir: &Path,
    manifest: &AdvisoryArtifactManifest,
) -> Result<(), String> {
    let scope = &manifest.scope;
    let card_count = manifest.card_count;
    let open_actionable_gaps = manifest.open_actionable_gaps;
    let pr_summary_path = dir.join("pr-summary.md");
    let pr_summary = super::read_to_string(&pr_summary_path)?;
    super::require_text_contains(
        &pr_summary,
        &format!("- Scope: `{scope}`"),
        &pr_summary_path,
    )?;
    super::require_text_contains(
        &pr_summary,
        &format!("- Review cards: {card_count}"),
        &pr_summary_path,
    )?;
    super::require_text_contains(
        &pr_summary,
        &format!("- Open actionable gaps: {open_actionable_gaps}"),
        &pr_summary_path,
    )?;
    super::require_text_contains(&pr_summary, "- Policy mode: `advisory`", &pr_summary_path)?;
    super::require_text_contains(
        &pr_summary,
        "static unsafe contract review",
        &pr_summary_path,
    )?;
    super::require_text_contains_any(
        &pr_summary,
        &pr_summary_path,
        &["not a proof of memory safety", "not memory-safety proof"],
    )?;
    super::require_text_contains(&pr_summary, "not UB-free status", &pr_summary_path)?;
    super::require_text_contains_any(
        &pr_summary,
        &pr_summary_path,
        &["not a Miri result", "not Miri-clean status"],
    )?;
    super::require_text_contains(
        &pr_summary,
        "- Receipt audit: `receipt-audit.md` checks saved receipt metadata only; no witness was run.",
        &pr_summary_path,
    )?;
    if card_count == 0 {
        super::require_text_contains(
            &pr_summary,
            "No changed unsafe-review gaps were found.",
            &pr_summary_path,
        )?;
        super::require_text_contains(&pr_summary, "unsafe site executed", &pr_summary_path)?;
    }
    Ok(())
}

fn check_sarif_artifact(dir: &Path, manifest: &AdvisoryArtifactManifest) -> Result<(), String> {
    let scope = manifest.scope.as_str();
    let card_ids = &manifest.card_ids;
    let card_projections = &manifest.card_projections;
    let card_count = manifest.card_count;
    let sarif = super::parse_json_file(&dir.join("cards.sarif"))?;
    reject_manual_candidate_markers(&sarif, "cards.sarif")?;
    super::require_json_str(&sarif, "version", "2.1.0", "cards.sarif")?;
    super::require_json_array(&sarif, "runs", "cards.sarif")?;
    let sarif_rule_ids = sarif_rule_ids(&sarif)?;
    let card_class_names = card_projections
        .values()
        .map(|projection| projection.class_name.as_str())
        .collect::<BTreeSet<_>>();
    for class_name in &card_class_names {
        if !sarif_rule_ids.contains(class_name) {
            return Err(format!(
                "cards.sarif is missing rule id `{class_name}` for cards.json class"
            ));
        }
    }
    for rule_id in &sarif_rule_ids {
        if !card_class_names.contains(rule_id) {
            return Err(format!(
                "cards.sarif declares unused rule id `{rule_id}` not present in cards.json classes"
            ));
        }
    }
    let sarif_results = super::json_array_at(&sarif, "/runs/0/results", "cards.sarif")?;
    if sarif_results.len() != card_count {
        return Err(format!(
            "cards.sarif has {} result(s), but cards.json has {card_count} card(s)",
            sarif_results.len()
        ));
    }
    let mut sarif_card_ids = BTreeSet::new();
    for result in sarif_results {
        let card_id =
            check_sarif_result_projection(result, &sarif_rule_ids, card_ids, card_projections)?;
        if !sarif_card_ids.insert(card_id.to_string()) {
            return Err(format!("cards.sarif results repeat card id `{card_id}`"));
        }
    }
    for card_id in card_ids {
        if !sarif_card_ids.contains(card_id) {
            return Err(format!("cards.sarif results missing card id `{card_id}`"));
        }
    }
    let sarif_boundary = sarif
        .pointer("/runs/0/properties/trustBoundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "cards.sarif is missing /runs/0/properties/trustBoundary".to_string())?;
    super::require_boundary_text(sarif_boundary, "cards.sarif")?;
    let sarif_scope = sarif
        .pointer("/runs/0/properties/scope")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "cards.sarif is missing /runs/0/properties/scope".to_string())?;
    require_expected_value(sarif_scope, scope, "cards.sarif /runs/0/properties/scope")?;
    Ok(())
}

fn check_sarif_result_projection<'a>(
    result: &'a serde_json::Value,
    sarif_rule_ids: &BTreeSet<&str>,
    card_ids: &BTreeSet<String>,
    card_projections: &BTreeMap<String, CardProjection>,
) -> Result<&'a str, String> {
    let Some(card_id) = result
        .pointer("/properties/cardId")
        .and_then(serde_json::Value::as_str)
    else {
        return Err("cards.sarif result is missing properties.cardId".to_string());
    };
    if !card_ids.contains(card_id) {
        return Err(format!(
            "cards.sarif result references unknown card id `{card_id}`"
        ));
    }
    let Some(card_projection) = card_projections.get(card_id) else {
        return Err(format!(
            "cards.sarif result references unknown card id `{card_id}`"
        ));
    };
    let rule_id = super::require_non_empty_json_str(result, "ruleId", "cards.sarif result")?;
    require_expected_value(
        rule_id,
        &card_projection.class_name,
        "cards.sarif result ruleId",
    )?;
    if !sarif_rule_ids.contains(rule_id) {
        return Err(format!(
            "cards.sarif result ruleId `{rule_id}` is not declared in tool.driver.rules"
        ));
    }
    let review_class = review_class_from_name(&card_projection.class_name, "cards.sarif result")?;
    let level = super::require_non_empty_json_str(result, "level", "cards.sarif result")?;
    require_expected_value(
        level,
        review_class.sarif_level(),
        "cards.sarif result level",
    )?;
    require_projected_str(
        result
            .pointer("/properties")
            .ok_or_else(|| "cards.sarif result is missing properties".to_string())?,
        "class",
        &card_projection.class_name,
        "cards.sarif result properties",
    )?;
    let properties = result
        .pointer("/properties")
        .ok_or_else(|| "cards.sarif result is missing properties".to_string())?;
    require_sarif_location_projection(result, card_projection)?;
    require_projected_str(
        properties,
        "priority",
        &card_projection.priority,
        "cards.sarif result properties",
    )?;
    require_projected_str(
        properties,
        "confidence",
        &card_projection.confidence,
        "cards.sarif result properties",
    )?;
    require_projected_str(
        properties,
        "proofPath",
        &card_projection.proof_path,
        "cards.sarif result properties",
    )?;
    require_projected_str(
        properties,
        "operationFamily",
        &card_projection.operation_family,
        "cards.sarif result properties",
    )?;
    require_projected_str(
        properties,
        "operation",
        &card_projection.operation,
        "cards.sarif result properties",
    )?;
    require_projected_str(
        properties,
        "nextAction",
        &card_projection.next_action,
        "cards.sarif result properties",
    )?;
    require_projected_string_array(
        properties,
        "verifyCommands",
        &card_projection.verify_commands,
        "cards.sarif result properties",
    )?;
    require_projected_witness_routes_field(
        properties,
        "witnessRouteDetails",
        &card_projection.witness_routes,
        "cards.sarif result properties",
    )?;
    require_projected_string_array(
        properties,
        "witnessRoutes",
        &witness_route_summaries(&card_projection.witness_routes),
        "cards.sarif result properties",
    )?;
    require_projected_string_array(
        properties,
        "hazards",
        &card_projection.hazards,
        "cards.sarif result properties",
    )?;
    require_projected_string_array(
        properties,
        "missingEvidence",
        &card_projection.missing,
        "cards.sarif result properties",
    )?;
    let result_boundary = properties
        .get("trustBoundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "cards.sarif result properties is missing trustBoundary".to_string())?;
    super::require_boundary_text(result_boundary, "cards.sarif result properties")?;
    super::json_array_at(result, "/properties/verifyCommands", "cards.sarif result")?;
    Ok(card_id)
}

fn check_comment_plan_artifact(
    dir: &Path,
    manifest: &AdvisoryArtifactManifest,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
) -> Result<(), String> {
    let card_ids = &manifest.card_ids;
    let card_projections = &manifest.card_projections;
    let card_count = manifest.card_count;
    let comment_plan_path = dir.join("comment-plan.json");
    let comment_plan = super::parse_json_file(&comment_plan_path)?;
    reject_manual_candidate_markers(&comment_plan, "comment-plan.json")?;
    super::require_json_str(&comment_plan, "schema_version", "0.1", "comment-plan.json")?;
    super::require_json_str(&comment_plan, "mode", "plan_only", "comment-plan.json")?;
    super::require_json_str(&comment_plan, "policy", "advisory", "comment-plan.json")?;
    super::require_json_array(&comment_plan, "comments", "comment-plan.json")?;
    let comments = super::json_array_at(&comment_plan, "/comments", "comment-plan.json")?;
    if comments.len() > 3 {
        return Err(format!(
            "comment-plan.json has {} comment(s), expected at most 3",
            comments.len()
        ));
    }
    let mut comment_card_ids = BTreeSet::new();
    let mut comment_locations = BTreeSet::new();
    let mut comment_budget_keys = BTreeSet::new();
    let mut comment_body_projections = Vec::new();
    for comment in comments {
        let Some(card_id) = comment.get("card_id").and_then(serde_json::Value::as_str) else {
            return Err("comment-plan.json comment is missing card_id".to_string());
        };
        let Some(card_projection) = card_projections.get(card_id) else {
            return Err(format!(
                "comment-plan.json references unknown card id `{card_id}`"
            ));
        };
        if !comment_card_ids.insert(card_id.to_string()) {
            return Err(format!(
                "comment-plan.json repeats card id `{card_id}` in planned comments"
            ));
        }
        let Some(path) = comment.get("path").and_then(serde_json::Value::as_str) else {
            return Err("comment-plan.json comment is missing path".to_string());
        };
        if path.trim().is_empty() {
            return Err("comment-plan.json comment path must not be empty".to_string());
        }
        let Some(line) = comment.get("line").and_then(serde_json::Value::as_u64) else {
            return Err("comment-plan.json comment is missing line".to_string());
        };
        if line == 0 {
            return Err("comment-plan.json comment line must be one-based".to_string());
        }
        let Some(changed_line) = comment
            .get("changed_line")
            .and_then(serde_json::Value::as_bool)
        else {
            return Err("comment-plan.json comment is missing changed_line".to_string());
        };
        if !changed_line {
            return Err(
                "comment-plan.json planned comments must have changed_line=true".to_string(),
            );
        }
        require_comment_card_projection(comment, card_projection, "comment-plan.json comment")?;
        let location_key = (path.to_string(), line);
        if !comment_locations.insert(location_key) {
            return Err(format!(
                "comment-plan.json repeats inline location `{path}:{line}` in planned comments"
            ));
        }
        super::json_array_at(comment, "/witness_routes", "comment-plan.json comment")?;
        super::json_array_at(comment, "/verify_commands", "comment-plan.json comment")?;
        let Some(body) = comment.get("body").and_then(serde_json::Value::as_str) else {
            return Err("comment-plan.json comment is missing body".to_string());
        };
        require_text_mentions_only_known_card_ids(body, &comment_plan_path, card_ids)?;
        require_comment_body_boundary(body)?;
        let body_word_count = body.split_whitespace().count();
        if body_word_count > COMMENT_PLAN_BODY_WORD_LIMIT {
            return Err(format!(
                "comment-plan.json comment body has {body_word_count} word(s), expected at most {COMMENT_PLAN_BODY_WORD_LIMIT}"
            ));
        }
        let class_name =
            super::require_non_empty_json_str(comment, "class", "comment-plan.json comment")?;
        if !should_project_planned_comment(card_projection) {
            return Err(format!(
                "comment-plan.json planned comment `{card_id}` is not eligible under the current inline comment policy"
            ));
        }
        if matches!(
            class_name,
            "static_unknown" | "baseline_known" | "suppressed"
        ) {
            return Err(format!(
                "comment-plan.json comment class `{class_name}` must not be selected for inline comments"
            ));
        }
        super::require_non_empty_json_str(comment, "priority", "comment-plan.json comment")?;
        super::require_non_empty_json_str(comment, "confidence", "comment-plan.json comment")?;
        super::require_non_empty_json_str(comment, "operation", "comment-plan.json comment")?;
        super::require_non_empty_json_str(
            comment,
            "operation_family",
            "comment-plan.json comment",
        )?;
        let budget_key = comment_budget_key(card_projection);
        if !comment_budget_keys.insert(budget_key.clone()) {
            return Err(format!(
                "comment-plan.json repeats operation family and obligation budget key `{budget_key}` in planned comments"
            ));
        }
        let next_action =
            super::require_non_empty_json_str(comment, "next_action", "comment-plan.json comment")?;
        let selection_reason = super::require_non_empty_json_str(
            comment,
            "selection_reason",
            "comment-plan.json comment",
        )?;
        require_allowed_value(
            selection_reason,
            COMMENT_PLAN_SELECTION_REASONS,
            "comment-plan.json comment selection_reason",
        )?;
        require_expected_value(
            selection_reason,
            &expected_selection_reason(card_projection),
            "comment-plan.json comment selection_reason",
        )?;
        let selection_reason_code = super::require_non_empty_json_str(
            comment,
            "selection_reason_code",
            "comment-plan.json comment",
        )?;
        require_allowed_value(
            selection_reason_code,
            COMMENT_PLAN_SELECTION_REASON_CODES,
            "comment-plan.json comment selection_reason_code",
        )?;
        require_expected_value(
            selection_reason_code,
            expected_selection_reason_code(card_projection),
            "comment-plan.json comment selection_reason_code",
        )?;
        // Validate coverage_gap field (SPEC-0032).
        let coverage_gap_value = super::require_non_empty_json_str(
            comment,
            "coverage_gap",
            "comment-plan.json comment",
        )?;
        require_expected_value(
            coverage_gap_value,
            &expected_coverage_gap(card_projection),
            "comment-plan.json comment coverage_gap",
        )?;
        require_coverage_gap_referenced_in_selection_reason(
            coverage_gap_value,
            selection_reason,
            "comment-plan.json comment",
        )?;
        // Validate confirmation_state field (SPEC-0032).
        let confirmation_state_value = super::require_non_empty_json_str(
            comment,
            "confirmation_state",
            "comment-plan.json comment",
        )?;
        require_allowed_value(
            confirmation_state_value,
            CONFIRMATION_STATES,
            "comment-plan.json comment confirmation_state",
        )?;
        // Validate forbidden-claim terms in comment body (SPEC-0032).
        require_no_forbidden_claim_terms(body, "comment-plan.json comment body")?;
        let actionability = super::require_non_empty_json_str(
            comment,
            "actionability",
            "comment-plan.json comment",
        )?;
        require_expected_value(
            actionability,
            expected_actionability(&card_projection.class_name),
            "comment-plan.json comment actionability",
        )?;
        let relevance =
            super::require_non_empty_json_str(comment, "relevance", "comment-plan.json comment")?;
        require_relevance_value(relevance, "comment-plan.json comment")?;
        require_expected_value(
            relevance,
            expected_relevance(card_projection),
            "comment-plan.json comment relevance",
        )?;
        require_comment_plan_repair_projection(
            comment,
            card_id,
            repair_queue_projections,
            "comment-plan.json comment",
        )?;
        let comment_boundary = comment
            .get("trust_boundary")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "comment-plan.json comment is missing trust_boundary".to_string())?;
        super::require_boundary_text(comment_boundary, "comment-plan.json comment")?;
        if !body.contains(next_action) {
            return Err(
                "comment-plan.json comment body must include the structured next_action"
                    .to_string(),
            );
        }
        comment_body_projections.push((comment, body, card_projection));
    }
    let mut not_selected_card_ids = BTreeSet::new();
    let mut changed_card_ids = comment_card_ids.clone();
    let target_feature_repetition_omitted = target_feature_repetition_omitted_ids(card_projections);
    if let Some(not_selected) = comment_plan.get("not_selected") {
        let Some(not_selected) = not_selected.as_array() else {
            return Err("comment-plan.json not_selected must be an array".to_string());
        };
        for card in not_selected {
            if let (Some(card_id), Some(true)) = (
                card.get("card_id").and_then(serde_json::Value::as_str),
                card.get("changed_line")
                    .and_then(serde_json::Value::as_bool),
            ) {
                changed_card_ids.insert(card_id.to_string());
            }
        }
        for card in not_selected {
            let Some(card_id) = card.get("card_id").and_then(serde_json::Value::as_str) else {
                return Err("comment-plan.json not_selected entry is missing card_id".to_string());
            };
            let Some(card_projection) = card_projections.get(card_id) else {
                return Err(format!(
                    "comment-plan.json not_selected references unknown card id `{card_id}`"
                ));
            };
            if comment_card_ids.contains(card_id) {
                return Err(format!(
                    "comment-plan.json not_selected repeats planned comment card id `{card_id}`"
                ));
            }
            if !not_selected_card_ids.insert(card_id.to_string()) {
                return Err(format!(
                    "comment-plan.json not_selected repeats card id `{card_id}`"
                ));
            }
            let Some(path) = card.get("path").and_then(serde_json::Value::as_str) else {
                return Err("comment-plan.json not_selected entry is missing path".to_string());
            };
            if path.trim().is_empty() {
                return Err("comment-plan.json not_selected path must not be empty".to_string());
            }
            let Some(line) = card.get("line").and_then(serde_json::Value::as_u64) else {
                return Err("comment-plan.json not_selected entry is missing line".to_string());
            };
            if line == 0 {
                return Err("comment-plan.json not_selected line must be one-based".to_string());
            }
            let Some(changed_line) = card
                .get("changed_line")
                .and_then(serde_json::Value::as_bool)
            else {
                return Err(
                    "comment-plan.json not_selected entry is missing changed_line".to_string(),
                );
            };
            require_not_selected_card_projection(
                card,
                card_projection,
                "comment-plan.json not_selected",
            )?;
            let actionability = super::require_non_empty_json_str(
                card,
                "actionability",
                "comment-plan.json not_selected",
            )?;
            require_expected_value(
                actionability,
                expected_actionability(&card_projection.class_name),
                "comment-plan.json not_selected actionability",
            )?;
            let relevance = super::require_non_empty_json_str(
                card,
                "relevance",
                "comment-plan.json not_selected",
            )?;
            require_relevance_value(relevance, "comment-plan.json not_selected")?;
            require_expected_value(
                relevance,
                expected_relevance(card_projection),
                "comment-plan.json not_selected relevance",
            )?;
            let reason = super::require_non_empty_json_str(
                card,
                "reason",
                "comment-plan.json not_selected",
            )?;
            require_allowed_value(
                reason,
                COMMENT_PLAN_NON_SELECTION_REASONS,
                "comment-plan.json not_selected reason",
            )?;
            let reason_code = super::require_non_empty_json_str(
                card,
                "reason_code",
                "comment-plan.json not_selected",
            )?;
            require_allowed_value(
                reason_code,
                COMMENT_PLAN_NON_SELECTION_REASON_CODES,
                "comment-plan.json not_selected reason_code",
            )?;
            require_expected_non_selection_reason_pair(
                reason,
                reason_code,
                card_projection,
                NonSelectionReasonContext {
                    planned_count: comments.len(),
                    selected_budget_keys: &comment_budget_keys,
                    changed_line,
                    card_projections,
                    changed_card_ids: &changed_card_ids,
                    target_feature_repetition_omitted: &target_feature_repetition_omitted,
                },
            )?;
            require_comment_plan_repair_projection(
                card,
                card_id,
                repair_queue_projections,
                "comment-plan.json not_selected",
            )?;
        }
    }
    for card_id in card_ids {
        if !comment_card_ids.contains(card_id) && !not_selected_card_ids.contains(card_id) {
            return Err(format!(
                "comment-plan.json must account for ReviewCard id `{card_id}` in comments[] or not_selected[]"
            ));
        }
    }
    for (comment, body, card_projection) in comment_body_projections {
        require_comment_body_card_projection(body, card_projection, "comment-plan.json comment")?;
        require_comment_minimal_repro_projection(
            comment,
            card_projection,
            "comment-plan.json comment",
        )?;
    }
    let comment_boundary = comment_plan
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "comment-plan.json is missing trust_boundary".to_string())?;
    super::require_boundary_text(comment_boundary, "comment-plan.json")?;
    if card_count == 0 {
        let no_changed = comment_plan
            .get("no_changed_gaps")
            .ok_or_else(|| "comment-plan.json is missing no_changed_gaps".to_string())?;
        super::require_json_str(
            no_changed,
            "message",
            "No changed unsafe-review gaps were found.",
            "comment-plan.json no_changed_gaps",
        )?;
        let limitation = super::require_non_empty_json_str(
            no_changed,
            "limitation",
            "comment-plan.json no_changed_gaps",
        )?;
        if !super::text_contains_ignore_ascii_case(limitation, "unsafe site executed") {
            return Err(
                "comment-plan.json no_changed_gaps.limitation must mention unsafe site execution"
                    .to_string(),
            );
        }
    }
    require_comment_plan_summary(&comment_plan, comments.len(), not_selected_card_ids.len())?;
    Ok(())
}

fn require_comment_plan_repair_projection(
    entry: &serde_json::Value,
    card_id: &str,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
    context: &str,
) -> Result<(), String> {
    let repair = repair_queue_projections.get(card_id).ok_or_else(|| {
        format!("comment-plan.json references card `{card_id}` missing from repair-queue.json")
    })?;
    require_projected_string_array(entry, "repair_queue_buckets", &repair.buckets, context)?;
    let expected_bucket_reasons = repair
        .buckets
        .iter()
        .map(|bucket| expected_repair_queue_bucket_reason(bucket).to_string())
        .collect::<Vec<_>>();
    require_projected_string_array(
        entry,
        "repair_queue_bucket_reasons",
        &expected_bucket_reasons,
        context,
    )?;
    let context_command = super::require_non_empty_json_str(entry, "context_command", context)?;
    require_expected_value(
        context_command,
        &format!("unsafe-review context {card_id} --json"),
        &format!("{context} context_command"),
    )?;
    let readiness = entry
        .get("agent_readiness")
        .ok_or_else(|| format!("{context} is missing agent_readiness"))?;
    check_comment_plan_agent_readiness(readiness, repair, context)
}

fn check_comment_plan_agent_readiness(
    readiness: &serde_json::Value,
    repair: &RepairQueueProjection,
    context: &str,
) -> Result<(), String> {
    let Some(ready) = readiness.get("ready").and_then(serde_json::Value::as_bool) else {
        return Err(format!("{context} agent_readiness.ready must be a boolean"));
    };
    if ready != repair.readiness_ready {
        return Err(format!(
            "{context} agent_readiness.ready must project repair-queue.json value `{}`; got `{ready}`",
            repair.readiness_ready
        ));
    }
    let state = super::require_non_empty_json_str(
        readiness,
        "state",
        &format!("{context} agent_readiness"),
    )?;
    require_expected_value(
        state,
        &repair.readiness_state,
        &format!("{context} agent_readiness.state"),
    )?;
    require_projected_string_array(
        readiness,
        "reasons",
        &repair.readiness_reasons,
        &format!("{context} agent_readiness"),
    )
}

fn require_comment_plan_summary(
    comment_plan: &serde_json::Value,
    selected_count: usize,
    not_selected_count: usize,
) -> Result<(), String> {
    let summary = comment_plan
        .get("summary")
        .ok_or_else(|| "comment-plan.json is missing summary".to_string())?;
    if !summary.is_object() {
        return Err("comment-plan.json summary must be an object".to_string());
    }
    let actual_selected =
        super::json_usize_at(comment_plan, "/summary/selected_count", "comment-plan.json")?;
    if actual_selected != selected_count {
        return Err(format!(
            "comment-plan.json summary.selected_count is {actual_selected}, but comments[] has {selected_count} entrie(s)"
        ));
    }
    let actual_not_selected = super::json_usize_at(
        comment_plan,
        "/summary/not_selected_count",
        "comment-plan.json",
    )?;
    if actual_not_selected != not_selected_count {
        return Err(format!(
            "comment-plan.json summary.not_selected_count is {actual_not_selected}, but not_selected[] has {not_selected_count} entrie(s)"
        ));
    }
    let budget = super::json_usize_at(comment_plan, "/summary/budget", "comment-plan.json")?;
    if budget != COMMENT_PLAN_REVIEW_BUDGET {
        return Err(format!(
            "comment-plan.json summary.budget is {budget}, expected {COMMENT_PLAN_REVIEW_BUDGET}"
        ));
    }
    let reason = super::require_non_empty_json_str(summary, "reason", "comment-plan.json summary")?;
    require_expected_value(
        reason,
        COMMENT_PLAN_REVIEW_BUDGET_REASON,
        "comment-plan.json summary reason",
    )?;
    let reason_code =
        super::require_non_empty_json_str(summary, "reason_code", "comment-plan.json summary")?;
    require_expected_value(
        reason_code,
        COMMENT_PLAN_REVIEW_BUDGET_REASON_CODE,
        "comment-plan.json summary reason_code",
    )?;
    Ok(())
}

fn check_repair_queue_artifact(
    dir: &Path,
    changed_files: usize,
    changed_rust_files: usize,
    changed_non_rust_files: usize,
    card_count: usize,
    card_ids: &BTreeSet<String>,
    card_projections: &BTreeMap<String, CardProjection>,
) -> Result<BTreeMap<String, RepairQueueProjection>, String> {
    let path = dir.join("repair-queue.json");
    let repair_queue = super::parse_json_file(&path)?;
    reject_manual_candidate_markers(&repair_queue, "repair-queue.json")?;
    super::require_json_str(&repair_queue, "schema_version", "0.1", "repair-queue.json")?;
    super::require_json_str(
        &repair_queue,
        "mode",
        "aggregate_repair_queue",
        "repair-queue.json",
    )?;
    super::require_json_str(&repair_queue, "tool", "unsafe-review", "repair-queue.json")?;
    super::require_json_str(&repair_queue, "source", "review_card", "repair-queue.json")?;
    super::require_json_str(&repair_queue, "policy", "advisory", "repair-queue.json")?;
    let boundary = repair_queue
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "repair-queue.json is missing trust_boundary".to_string())?;
    check_repair_queue_trust_boundary(boundary, "repair-queue.json")?;

    require_repair_queue_summary_count(
        &repair_queue,
        "changed_files",
        changed_files,
        "cards.json summary.changed_files",
    )?;
    require_repair_queue_summary_count(
        &repair_queue,
        "changed_rust_files",
        changed_rust_files,
        "cards.json summary.changed_rust_files",
    )?;
    require_repair_queue_summary_count(
        &repair_queue,
        "changed_non_rust_files",
        changed_non_rust_files,
        "cards.json summary.changed_non_rust_files",
    )?;
    let summary_cards = super::json_usize_at(&repair_queue, "/summary/cards", "repair-queue.json")?;
    if summary_cards != card_count {
        return Err(format!(
            "repair-queue.json summary.cards is {summary_cards}, but cards.json has {card_count}"
        ));
    }

    let buckets = repair_queue
        .get("buckets")
        .ok_or_else(|| "repair-queue.json is missing buckets".to_string())?;
    if !buckets.is_object() {
        return Err("repair-queue.json buckets must be an object".to_string());
    }
    for bucket in buckets
        .as_object()
        .ok_or_else(|| "repair-queue.json buckets must be an object".to_string())?
        .keys()
    {
        if !REPAIR_QUEUE_BUCKETS.contains(&bucket.as_str()) {
            return Err(format!(
                "repair-queue.json buckets contain unknown bucket `{bucket}`"
            ));
        }
    }

    let mut queued_card_ids = BTreeSet::new();
    let mut repair_queue_projections = BTreeMap::<String, RepairQueueProjection>::new();
    for bucket in REPAIR_QUEUE_BUCKETS {
        let entries = super::json_array_at(
            &repair_queue,
            &format!("/buckets/{bucket}"),
            "repair-queue.json",
        )?;
        let summary_count = super::json_usize_at(
            &repair_queue,
            &format!("/summary/{bucket}"),
            "repair-queue.json",
        )?;
        if summary_count != entries.len() {
            return Err(format!(
                "repair-queue.json summary.{bucket} is {summary_count}, but bucket has {} entrie(s)",
                entries.len()
            ));
        }
        let mut bucket_card_ids = BTreeSet::new();
        for entry in entries {
            let entry_projection =
                check_repair_queue_entry(entry, bucket, card_ids, card_projections)?;
            if !bucket_card_ids.insert(entry_projection.card_id.clone()) {
                return Err(format!(
                    "repair-queue.json bucket `{bucket}` repeats card id `{}`",
                    entry_projection.card_id
                ));
            }
            queued_card_ids.insert(entry_projection.card_id.clone());
            push_repair_queue_projection(&mut repair_queue_projections, bucket, entry_projection)?;
        }
    }
    for card_id in card_ids {
        if !queued_card_ids.contains(card_id) {
            return Err(format!(
                "repair-queue.json does not account for ReviewCard id `{card_id}`"
            ));
        }
    }
    Ok(repair_queue_projections)
}

fn require_repair_queue_summary_count(
    repair_queue: &serde_json::Value,
    field: &str,
    expected: usize,
    source: &str,
) -> Result<(), String> {
    let pointer = format!("/summary/{field}");
    let actual = super::json_usize_at(repair_queue, &pointer, "repair-queue.json")?;
    if actual != expected {
        return Err(format!(
            "repair-queue.json summary.{field} is {actual}, but {source} is {expected}"
        ));
    }
    Ok(())
}

fn check_repair_queue_entry(
    entry: &serde_json::Value,
    bucket: &str,
    card_ids: &BTreeSet<String>,
    card_projections: &BTreeMap<String, CardProjection>,
) -> Result<RepairQueueEntryProjection, String> {
    let card_id = require_known_card_id(entry, "repair-queue.json entry", card_ids)?;
    let card = card_projections
        .get(card_id)
        .ok_or_else(|| format!("repair-queue.json entry references unknown card id `{card_id}`"))?;
    require_projected_str(entry, "class", &card.class_name, "repair-queue.json entry")?;
    require_projected_str(entry, "priority", &card.priority, "repair-queue.json entry")?;
    require_projected_str(
        entry,
        "confidence",
        &card.confidence,
        "repair-queue.json entry",
    )?;
    require_projected_str(
        entry,
        "proof_path",
        &card.proof_path,
        "repair-queue.json entry",
    )?;
    require_projected_str(
        entry,
        "operation_family",
        &card.operation_family,
        "repair-queue.json entry",
    )?;
    require_projected_str(
        entry,
        "operation",
        &card.operation,
        "repair-queue.json entry",
    )?;
    require_projected_str(entry, "path", &card.path, "repair-queue.json entry")?;
    let line = super::json_usize_at(entry, "/line", "repair-queue.json entry")?;
    if line as u64 != card.line {
        return Err(format!(
            "repair-queue.json entry `{card_id}` line must project cards.json line {}; got {line}",
            card.line
        ));
    }
    super::json_array_at(entry, "/missing_evidence", "repair-queue.json entry")?;
    require_projected_string_array(
        entry,
        "missing_evidence",
        &card.missing,
        "repair-queue.json entry",
    )?;
    let reason =
        super::require_non_empty_json_str(entry, "bucket_reason", "repair-queue.json entry")?;
    require_expected_value(
        reason,
        expected_repair_queue_bucket_reason(bucket),
        "repair-queue.json bucket_reason",
    )?;
    let context_command =
        super::require_non_empty_json_str(entry, "context_command", "repair-queue.json entry")?;
    require_expected_value(
        context_command,
        &format!("unsafe-review context {card_id} --json"),
        "repair-queue.json context_command",
    )?;
    check_repair_queue_do_not_do(entry)?;
    let boundary = entry
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "repair-queue.json entry is missing trust_boundary".to_string())?;
    check_repair_queue_trust_boundary(boundary, "repair-queue.json entry")?;
    let readiness = entry
        .get("agent_readiness")
        .ok_or_else(|| "repair-queue.json entry is missing agent_readiness".to_string())?;
    let readiness = check_repair_queue_readiness(readiness, bucket)?;
    Ok(RepairQueueEntryProjection {
        card_id: card_id.to_string(),
        readiness_ready: readiness.ready,
        readiness_state: readiness.state,
        readiness_reasons: readiness.reasons,
    })
}

fn check_repair_queue_do_not_do(entry: &serde_json::Value) -> Result<(), String> {
    let rules = super::json_array_at(entry, "/do_not_do", "repair-queue.json entry")?;
    for rule in rules {
        let Some(text) = rule.as_str() else {
            return Err("repair-queue.json entry do_not_do entries must be strings".to_string());
        };
        if !text.starts_with("do not ") {
            return Err(format!(
                "repair-queue.json entry do_not_do rule must start with `do not`: {text}"
            ));
        }
    }
    let rendered =
        serde_json::to_string(rules).map_err(|err| format!("render do_not_do failed: {err}"))?;
    for expected in [
        "suppress this card",
        "broad suppression",
        "executable guard or discharge evidence",
        "comments or docs",
        "Miri proof",
        "automatic safety repair",
        "ran an agent, ran witnesses, applied source edits, or posted comments",
        "unrelated unsafe code",
        "test mention as proof that the unsafe site executed",
    ] {
        if !rendered.contains(expected) {
            return Err(format!(
                "repair-queue.json entry do_not_do must include boundary `{expected}`"
            ));
        }
    }
    Ok(())
}

fn check_repair_queue_trust_boundary(text: &str, context: &str) -> Result<(), String> {
    super::require_boundary_text(text, context)?;
    for expected in REPAIR_QUEUE_TRUST_BOUNDARY_LIMITS {
        if !super::text_contains_ignore_ascii_case(text, expected) {
            return Err(format!(
                "{context} trust_boundary must include `{expected}`"
            ));
        }
    }
    Ok(())
}

fn push_repair_queue_projection(
    projections: &mut BTreeMap<String, RepairQueueProjection>,
    bucket: &str,
    entry: RepairQueueEntryProjection,
) -> Result<(), String> {
    let projection =
        projections
            .entry(entry.card_id.clone())
            .or_insert_with(|| RepairQueueProjection {
                buckets: Vec::new(),
                readiness_ready: entry.readiness_ready,
                readiness_state: entry.readiness_state.clone(),
                readiness_reasons: entry.readiness_reasons.clone(),
            });
    if projection.readiness_ready != entry.readiness_ready {
        return Err(format!(
            "repair-queue.json card `{}` has inconsistent agent_readiness.ready across buckets",
            entry.card_id
        ));
    }
    if projection.readiness_state != entry.readiness_state {
        return Err(format!(
            "repair-queue.json card `{}` has inconsistent agent_readiness.state across buckets",
            entry.card_id
        ));
    }
    if projection.readiness_reasons != entry.readiness_reasons {
        return Err(format!(
            "repair-queue.json card `{}` has inconsistent agent_readiness.reasons across buckets",
            entry.card_id
        ));
    }
    if !projection
        .buckets
        .iter()
        .any(|candidate| candidate == bucket)
    {
        projection.buckets.push(bucket.to_string());
    }
    Ok(())
}

fn expected_repair_queue_bucket_reason(bucket: &str) -> &'static str {
    match bucket {
        "repairable_by_guard" => "guard_evidence_missing",
        "repairable_by_safety_docs" => "safety_docs_evidence_missing",
        "repairable_by_test" => "reach_evidence_missing",
        "requires_witness_receipt" => "witness_receipt_missing",
        "requires_human_review" => "human_review_required",
        "do_not_auto_repair" => "not_ready_for_automatic_repair",
        _ => "",
    }
}

fn check_repair_queue_readiness(
    readiness: &serde_json::Value,
    bucket: &str,
) -> Result<RepairQueueReadinessProjection, String> {
    let Some(ready) = readiness.get("ready").and_then(serde_json::Value::as_bool) else {
        return Err("repair-queue.json agent_readiness.ready must be a boolean".to_string());
    };
    let state =
        super::require_non_empty_json_str(readiness, "state", "repair-queue.json agent_readiness")?;
    if !REPAIR_QUEUE_READINESS_STATES.contains(&state) {
        return Err(format!(
            "repair-queue.json agent_readiness.state must be `ready_for_agent`, `requires_human_review`, `requires_witness_receipt`, or `unsupported`; got `{state}`"
        ));
    }
    if ready && state != "ready_for_agent" {
        return Err(
            "repair-queue.json agent_readiness.state must be `ready_for_agent` when ready is true"
                .to_string(),
        );
    }
    if !ready && state == "ready_for_agent" {
        return Err(
            "repair-queue.json agent_readiness.state `ready_for_agent` requires ready = true"
                .to_string(),
        );
    }
    let reasons = super::json_array_at(readiness, "/reasons", "repair-queue.json agent_readiness")?;
    if reasons.is_empty() {
        return Err("repair-queue.json agent_readiness.reasons must not be empty".to_string());
    }
    for reason in reasons {
        if !reason.is_string() {
            return Err(
                "repair-queue.json agent_readiness.reasons entries must be strings".to_string(),
            );
        }
    }
    if matches!(bucket, "requires_human_review" | "do_not_auto_repair") && ready {
        return Err(format!(
            "repair-queue.json {bucket} entries must not be agent-ready"
        ));
    }
    let readiness_reasons = reasons
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_string)
        .collect();
    Ok(RepairQueueReadinessProjection {
        ready,
        state: state.to_string(),
        reasons: readiness_reasons,
    })
}

fn require_known_advisory_scope(scope: &str) -> Result<(), String> {
    match scope {
        "diff" | "repo" => Ok(()),
        _ => Err(format!(
            "cards.json scope must be `diff` or `repo`; got `{scope}`"
        )),
    }
}

fn require_known_proof_path(proof_path: &str, context: &str) -> Result<(), String> {
    if KNOWN_PROOF_PATHS.contains(&proof_path) {
        Ok(())
    } else {
        Err(format!(
            "{context} must use a known proof_path; got `{proof_path}`"
        ))
    }
}

/// Verify that the `selection_reason` string references the `coverage_gap`
/// slot name (SPEC-0032: "The `selection_reason` must reference that slot").
fn require_coverage_gap_referenced_in_selection_reason(
    coverage_gap: &str,
    selection_reason: &str,
    context: &str,
) -> Result<(), String> {
    // coverage_gap is "<slot>: <state>"; extract the slot name.
    let slot = coverage_gap.split(':').next().unwrap_or(coverage_gap);
    if !selection_reason.contains(slot) {
        return Err(format!(
            "{context} selection_reason must reference coverage_gap slot `{slot}`; got `{selection_reason}`"
        ));
    }
    Ok(())
}

/// Reject comment bodies that contain forbidden overclaim terms (SPEC-0032).
///
/// The forbidden-claim check is explicit rather than relying solely on
/// boundary-wording presence: even a body that includes the plan boundary can
/// still overclaim if it uses UB-free/Miri-clean/site-execution/proof/calibrated
/// language. Both checks must pass.
///
/// The trust boundary section (from "Trust boundary:" onward) is exempt because
/// it contains the correct negative disclaimers ("not UB-free", "not Miri-clean")
/// that are required, not forbidden. Only the candidate-written sections are
/// checked for overclaim wording.
fn require_no_forbidden_claim_terms(body: &str, context: &str) -> Result<(), String> {
    // Split at the trust boundary marker to exclude the standard disclaimer.
    let claim_body = body.split("Trust boundary:").next().unwrap_or(body);
    for term in FORBIDDEN_CLAIM_TERMS {
        if super::text_contains_ignore_ascii_case(claim_body, term) {
            return Err(format!(
                "{context} must not contain forbidden overclaim term `{term}`"
            ));
        }
    }
    Ok(())
}

fn require_comment_body_boundary(body: &str) -> Result<(), String> {
    for expected in [
        "artifact-only inline comment candidate",
        "unsafe-review did not post this comment",
        "run witnesses",
        "make a policy decision",
    ] {
        if !body.contains(expected) {
            return Err(format!(
                "comment-plan.json comment body must state `{expected}`"
            ));
        }
    }
    Ok(())
}

fn require_comment_body_card_projection(
    body: &str,
    card: &CardProjection,
    context: &str,
) -> Result<(), String> {
    for (field, expected) in [
        (
            "class",
            format!("`unsafe-review` found `{}`", card.class_name),
        ),
        (
            "operation",
            format!("for `{}`", collapse_whitespace(&card.operation)),
        ),
        ("operation_family", format!("(`{}`)", card.operation_family)),
        (
            "missing evidence",
            format!("Missing evidence: {}", expected_missing_summary(card)),
        ),
        ("proof_path", format!("Proof path: `{}`.", card.proof_path)),
        (
            "hypothesis",
            format!(
                "Hypothesis to confirm: static `{}` ReviewCard",
                card.class_name
            ),
        ),
        ("next_action", format!("Next action: {}", card.next_action)),
    ] {
        if !body.contains(&expected) {
            return Err(format!(
                "{context} body must project ReviewCard {field} `{expected}`"
            ));
        }
    }
    // A matching phrase elsewhere in the body cannot validate a conflicting
    // instruction under its own label.
    let field = |label: &str| -> Result<Option<&str>, String> {
        let mut values = body
            .lines()
            .filter_map(|line| line.trim().strip_prefix(label).map(str::trim_start));
        let value = values.next();
        if values.next().is_some() {
            return Err(format!("{context} body repeats `{label}`"));
        }
        Ok(value)
    };
    for (label, expected) in [
        ("Hypothesis to confirm:", expected_comment_hypothesis(card)),
        (
            "Confirmation step:",
            expected_comment_confirmation_step(card),
        ),
    ] {
        // Earlier reports used a final period on both lines.
        if !field(label)?.is_some_and(|actual| {
            actual == expected || actual.strip_suffix('.') == Some(expected.as_str())
        }) {
            return Err(format!("{context} body must project `{label} {expected}`"));
        }
    }
    // The compact heading leaves the operation to the full hypothesis and
    // the build instruction to the confirmation step. Both projections were
    // checked above. The structured build_this_first is always validated.
    let compact = body.starts_with(&format!(
        "`unsafe-review` found `{}` (`{}`).\n\n",
        card.class_name, card.operation_family
    ));
    let boundary = field("Trust boundary:")?
        .ok_or_else(|| format!("{context} body is missing its trust boundary"))?;
    super::require_boundary_text(boundary, context)?;
    let build = field("Build/run this first:")?;
    if compact {
        if build.is_some() || !boundary.ends_with("not site-execution proof.") {
            return Err(format!(
                "{context} compact body has a duplicate build instruction or missing site-execution limitation"
            ));
        }
    } else {
        let expected = expected_comment_build_this_first(card);
        if build != Some(expected.summary.as_str()) {
            return Err(format!(
                "{context} body must project structured build_this_first summary `{}`",
                expected.summary
            ));
        }
    }
    // A command-free confirmation step already names the first route. Keep
    // accepting older full comments that put the route only in witness_routes.
    let command = card
        .verify_commands
        .first()
        .map(|value| format!("`{value}`"));
    if field("Verify command:")? != command.as_deref() {
        return Err(format!(
            "{context} body must project the ReviewCard verify command"
        ));
    }
    let route = field("Witness route:")?;
    match card.witness_routes.first() {
        Some(expected) if route.is_some() || (compact && command.is_some()) => {
            let kind = format!("`{}`", expected.kind);
            let with_reason = format!("{kind} because {}.", expected.reason);
            if route != Some(kind.as_str()) && route != Some(with_reason.as_str()) {
                return Err(format!(
                    "{context} body must project the first witness route {kind}"
                ));
            }
        }
        None if route.is_some() => {
            return Err(format!("{context} body names an unexpected witness route"));
        }
        _ => {}
    }
    Ok(())
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sarif_rule_ids(sarif: &serde_json::Value) -> Result<BTreeSet<&str>, String> {
    let mut rule_ids = BTreeSet::new();
    for rule in super::json_array_at(
        sarif,
        "/runs/0/tool/driver/rules",
        "cards.sarif tool.driver",
    )? {
        let id = super::require_non_empty_json_str(rule, "id", "cards.sarif rule")?;
        if !rule_ids.insert(id) {
            return Err(format!("cards.sarif repeats rule id `{id}`"));
        }
    }
    Ok(rule_ids)
}

fn advisory_card_projections(
    cards: &serde_json::Value,
) -> Result<BTreeMap<String, CardProjection>, String> {
    let mut projections = BTreeMap::new();
    for card in super::json_array_at(cards, "/cards", "cards.json")? {
        let id = super::require_non_empty_json_str(card, "id", "cards.json card")?.to_string();
        let class_name =
            super::require_non_empty_json_str(card, "class", "cards.json card")?.to_string();
        let priority =
            super::require_non_empty_json_str(card, "priority", "cards.json card")?.to_string();
        let confidence =
            super::require_non_empty_json_str(card, "confidence", "cards.json card")?.to_string();
        let proof_path =
            super::require_non_empty_json_str(card, "proof_path", "cards.json card")?.to_string();
        require_known_proof_path(&proof_path, "cards.json card proof_path")?;
        let hazards = card
            .get("hazards")
            .map(|hazards| {
                let Some(hazards) = hazards.as_array() else {
                    return Err("cards.json card hazards must be an array".to_string());
                };
                hazards
                    .iter()
                    .map(|hazard| {
                        let Some(hazard) = hazard.as_str() else {
                            return Err(
                                "cards.json card hazards values must be strings".to_string()
                            );
                        };
                        if hazard.trim().is_empty() {
                            return Err(
                                "cards.json card hazards values must not be empty".to_string()
                            );
                        }
                        Ok(hazard.to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let site = card
            .pointer("/site")
            .ok_or_else(|| "cards.json card is missing site".to_string())?;
        let site_kind =
            super::require_non_empty_json_str(site, "kind", "cards.json card site")?.to_string();
        let path =
            super::require_non_empty_json_str(site, "file", "cards.json card site")?.to_string();
        let owner =
            super::require_non_empty_json_str(site, "owner", "cards.json card site")?.to_string();
        let line = super::json_usize_at(card, "/site/line", "cards.json card")? as u64;
        let column = super::json_usize_at(card, "/site/column", "cards.json card")? as u64;
        let operation =
            super::require_non_empty_json_str(card, "operation", "cards.json card")?.to_string();
        let operation_family =
            super::require_non_empty_json_str(card, "operation_family", "cards.json card")?
                .to_string();
        let next_action =
            super::require_non_empty_json_str(card, "next_action", "cards.json card")?.to_string();
        let missing = card
            .get("missing")
            .map(|missing| {
                missing
                    .as_array()
                    .ok_or_else(|| "cards.json card missing must be an array".to_string())?
                    .iter()
                    .map(|missing| {
                        missing.as_str().map(str::to_string).ok_or_else(|| {
                            "cards.json card missing values must be strings".to_string()
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let contract = optional_card_string(card, "contract")?;
        let discharge = optional_card_string(card, "discharge")?;
        let reach = optional_card_string(card, "reach")?;
        let witness = optional_card_string(card, "witness")?;
        let obligation_evidence = card
            .get("obligation_evidence")
            .map(|evidence| {
                evidence
                    .as_array()
                    .ok_or_else(|| {
                        "cards.json card obligation_evidence must be an array".to_string()
                    })?
                    .iter()
                    .enumerate()
                    .map(|(idx, evidence)| {
                        let context = format!("cards.json card obligation_evidence[{idx}]");
                        check_obligation_evidence_projection_shape(evidence, &context)?;
                        Ok(evidence.clone())
                    })
                    .collect::<Result<Vec<_>, String>>()
            })
            .transpose()?
            .unwrap_or_default();
        let required_safety_conditions = obligation_evidence
            .iter()
            .enumerate()
            .map(|(idx, evidence)| {
                required_safety_condition_projection(
                    evidence,
                    &format!("cards.json card obligation_evidence[{idx}]"),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let verify_commands = super::json_array_at(card, "/verify_commands", "cards.json card")?
            .iter()
            .map(|command| {
                command
                    .as_str()
                    .map(str::to_string)
                    .ok_or_else(|| "cards.json card verify_commands must be strings".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let witness_routes = card
            .get("witness_routes")
            .map(|routes| {
                routes
                    .as_array()
                    .ok_or_else(|| "cards.json card witness_routes must be an array".to_string())?
                    .iter()
                    .map(|route| {
                        let kind = super::require_non_empty_json_str(
                            route,
                            "kind",
                            "cards.json card witness_routes[]",
                        )
                        .map(str::to_string)?;
                        let reason = super::require_non_empty_json_str(
                            route,
                            "reason",
                            "cards.json card witness_routes[]",
                        )
                        .map(str::to_string)?;
                        let command = witness_route_command_projection(
                            route,
                            "cards.json card witness_routes[]",
                        )?;
                        let required = witness_route_required_projection(
                            route,
                            "cards.json card witness_routes[]",
                        )?;
                        if required {
                            return Err(
                                "cards.json card witness_routes[] required must remain false; unsafe-review routes witnesses but does not require execution by default"
                                    .to_string(),
                            );
                        }
                        Ok::<WitnessRouteProjection, String>(WitnessRouteProjection {
                            kind,
                            reason,
                            command,
                            required,
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let coverage = card
            .get("coverage")
            .ok_or_else(|| "cards.json card is missing coverage".to_string())?;
        if !coverage.is_object() {
            return Err("cards.json card coverage must be an object".to_string());
        }
        let contract_coverage =
            coverage_slot(coverage, "contract_coverage", "cards.json card coverage")?;
        let guard_coverage = coverage_slot(coverage, "guard_coverage", "cards.json card coverage")?;
        let test_reach_coverage =
            coverage_slot(coverage, "test_reach_coverage", "cards.json card coverage")?;
        let witness_receipt_coverage = coverage_slot(
            coverage,
            "witness_receipt_coverage",
            "cards.json card coverage",
        )?;
        let manual_context = coverage_slot(coverage, "manual_context", "cards.json card coverage")?;
        let baseline_state = coverage_slot(coverage, "baseline_state", "cards.json card coverage")?;
        let outcome_movement =
            coverage_slot(coverage, "outcome_movement", "cards.json card coverage")?;
        let comment_plan_status =
            coverage_slot(coverage, "comment_plan_status", "cards.json card coverage")?;
        let agent_lsp_readiness =
            coverage_slot(coverage, "agent_lsp_readiness", "cards.json card coverage")?;
        let projection = CardProjection {
            id,
            class_name,
            priority,
            confidence,
            proof_path,
            hazards,
            path,
            site_kind,
            owner,
            line,
            column,
            operation,
            operation_family,
            next_action,
            missing,
            contract,
            discharge,
            reach,
            witness,
            confirmation_label: pr_confirmation_label(card)?,
            required_safety_conditions,
            obligation_evidence,
            verify_commands,
            witness_routes,
            contract_coverage,
            guard_coverage,
            test_reach_coverage,
            witness_receipt_coverage,
            manual_context,
            baseline_state,
            outcome_movement,
            comment_plan_status,
            agent_lsp_readiness,
        };
        require_unreached_confirmation_evidence(&projection)?;
        require_card_confirmation_cue_projection(
            card,
            &projection,
            "cards.json card confirmation_cue",
        )?;
        projections.insert(projection.id.clone(), projection);
    }
    Ok(projections)
}

fn coverage_slot(
    coverage: &serde_json::Value,
    field: &str,
    context: &str,
) -> Result<String, String> {
    super::require_non_empty_json_str(coverage, field, context).map(str::to_string)
}

fn require_card_confirmation_cue_projection(
    card_json: &serde_json::Value,
    card: &CardProjection,
    context: &str,
) -> Result<(), String> {
    let Some(cue) = card_json.get("confirmation_cue") else {
        return Err(format!("{context} is missing"));
    };
    if !cue.is_object() {
        return Err(format!("{context} must be an object"));
    }
    require_projected_str(
        cue,
        "hypothesis_to_confirm",
        &expected_comment_hypothesis(card),
        context,
    )?;
    require_comment_build_this_first_projection(cue, card, context)?;
    require_comment_minimal_repro_projection(cue, card, context)?;
    require_projected_str(
        cue,
        "confirmation_step",
        &expected_comment_confirmation_step(card),
        context,
    )?;
    let boundary = super::require_non_empty_json_str(cue, "trust_boundary", context)?;
    super::require_boundary_text(boundary, "cards.json card confirmation_cue")?;
    for expected in [
        "not memory-safety proof",
        "not UB-free status",
        "not Miri-clean status",
        "not a site-execution claim",
    ] {
        if !super::text_contains_ignore_ascii_case(boundary, expected) {
            return Err(format!(
                "{context} trust_boundary must include `{expected}`"
            ));
        }
    }
    Ok(())
}

fn advisory_card_order(cards: &serde_json::Value) -> Result<Vec<String>, String> {
    super::json_array_at(cards, "/cards", "cards.json")?
        .iter()
        .map(|card| {
            super::require_non_empty_json_str(card, "id", "cards.json card").map(str::to_string)
        })
        .collect()
}

fn optional_card_string(card: &serde_json::Value, field: &str) -> Result<Option<String>, String> {
    card.get(field)
        .map(|_| {
            super::require_non_empty_json_str(card, field, "cards.json card").map(str::to_string)
        })
        .transpose()
}

fn require_lsp_hover_hazard_projection(
    contents: &str,
    card: &CardProjection,
    context: &str,
) -> Result<(), String> {
    if card.hazards.is_empty() {
        return Ok(());
    }
    if !contents.contains("Relevant hazard families") {
        return Err(format!(
            "{context} contents must include ReviewCard hazard families"
        ));
    }
    for hazard in &card.hazards {
        let marker = format!("`{hazard}`");
        if !contents.contains(&marker) {
            return Err(format!(
                "{context} contents must include ReviewCard hazard `{hazard}`"
            ));
        }
    }
    Ok(())
}

fn require_lsp_hover_card_projection(
    contents: &str,
    card: &CardProjection,
    context: &str,
) -> Result<(), String> {
    for required in [
        "Why this card exists",
        "Required safety conditions",
        "Evidence found",
        "Evidence missing",
        "What would resolve this",
        "What would not resolve this",
        "Do not widen unsafe scope, suppress the card, or change unrelated unsafe code",
        "Handoff commands",
        "Trust boundary",
    ] {
        if !contents.contains(required) {
            return Err(format!("{context} contents must include `{required}`"));
        }
    }
    for (field, expected) in [
        ("class", format!("`{}`", card.class_name)),
        (
            "operation family",
            format!("`{}` unsafe operation", card.operation_family),
        ),
        ("proof_path", format!("Proof path: `{}`", card.proof_path)),
        ("location", format!("Location: {}:{}", card.path, card.line)),
        ("operation", format!("- Operation: `{}`", card.operation)),
        ("next action", format!("- {}", card.next_action)),
        (
            "explain command",
            format!("- Explain: `unsafe-review explain {}`", card.id.as_str()),
        ),
        (
            "agent context command",
            format!(
                "- Agent context: `unsafe-review context {} --json`",
                card.id.as_str()
            ),
        ),
    ] {
        if !contents.contains(&expected) {
            return Err(format!(
                "{context} contents must project ReviewCard {field} `{expected}`"
            ));
        }
    }
    if card.missing.is_empty() {
        if !contents.contains("- none recorded") {
            return Err(format!(
                "{context} contents must state when ReviewCard missing evidence is empty"
            ));
        }
    } else {
        for missing in &card.missing {
            let expected = format!("- {missing}");
            if !contents.contains(&expected) {
                return Err(format!(
                    "{context} contents must project ReviewCard missing evidence `{missing}`"
                ));
            }
        }
    }
    for condition in &card.required_safety_conditions {
        let description = condition
            .get("description")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                "cards.json required safety condition is missing description".to_string()
            })?;
        let expected = format!("- {description}");
        if !contents.contains(&expected) {
            return Err(format!(
                "{context} contents must project ReviewCard required safety condition `{description}`"
            ));
        }
    }
    for (field, expected) in [
        ("contract", card.contract.as_deref()),
        ("discharge", card.discharge.as_deref()),
        ("reach", card.reach.as_deref()),
        ("witness", card.witness.as_deref()),
    ] {
        let Some(expected) = expected else {
            continue;
        };
        if !contents.contains(expected) {
            return Err(format!(
                "{context} contents must project ReviewCard {field} evidence summary `{expected}`"
            ));
        }
    }
    for command in &card.verify_commands {
        let expected = format!("- `{command}`");
        if !contents.contains(&expected) {
            return Err(format!(
                "{context} contents must project ReviewCard verify command `{command}`"
            ));
        }
    }
    if let Some(route) = card.witness_routes.first() {
        let expected = format!("Witness route: `{}` because {}", route.kind, route.reason);
        if !contents.contains(&expected) {
            return Err(format!(
                "{context} contents must project ReviewCard witness route `{}`",
                route.kind
            ));
        }
    }
    Ok(())
}

fn require_sarif_location_projection(
    result: &serde_json::Value,
    card: &CardProjection,
) -> Result<(), String> {
    let Some(location) = result.pointer("/locations/0/physicalLocation") else {
        return Err("cards.sarif result is missing primary physicalLocation".to_string());
    };
    let uri = location
        .pointer("/artifactLocation/uri")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "cards.sarif result is missing artifactLocation.uri".to_string())?;
    require_expected_value(uri, &card.path, "cards.sarif result location uri")?;
    let start_line = location
        .pointer("/region/startLine")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "cards.sarif result is missing region.startLine".to_string())?;
    if start_line != card.line {
        return Err(format!(
            "cards.sarif result location startLine must project cards.json value `{}`; got `{start_line}`",
            card.line
        ));
    }
    let start_column = location
        .pointer("/region/startColumn")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "cards.sarif result is missing region.startColumn".to_string())?;
    if start_column != card.column {
        return Err(format!(
            "cards.sarif result location startColumn must project cards.json value `{}`; got `{start_column}`",
            card.column
        ));
    }
    Ok(())
}

fn require_comment_card_projection(
    comment: &serde_json::Value,
    card: &CardProjection,
    context: &str,
) -> Result<(), String> {
    require_projected_str(comment, "class", &card.class_name, context)?;
    require_projected_str(comment, "priority", &card.priority, context)?;
    require_projected_str(comment, "confidence", &card.confidence, context)?;
    require_projected_str(comment, "proof_path", &card.proof_path, context)?;
    require_projected_str(comment, "path", &card.path, context)?;
    require_projected_u64(comment, "line", card.line, context)?;
    require_projected_str(
        comment,
        "hypothesis_to_confirm",
        &expected_comment_hypothesis(card),
        context,
    )?;
    require_projected_str(comment, "operation", &card.operation, context)?;
    require_projected_str(comment, "next_action", &card.next_action, context)?;
    require_projected_string_array(comment, "verify_commands", &card.verify_commands, context)?;
    require_comment_build_this_first_projection(comment, card, context)?;
    require_projected_str(
        comment,
        "confirmation_step",
        &expected_comment_confirmation_step(card),
        context,
    )?;
    require_projected_witness_routes(comment, &card.witness_routes, context)?;
    require_projected_str(comment, "operation_family", &card.operation_family, context)
}

fn require_comment_build_this_first_projection(
    comment: &serde_json::Value,
    card: &CardProjection,
    context: &str,
) -> Result<(), String> {
    let Some(value) = comment.get("build_this_first") else {
        return Err(format!("{context} is missing build_this_first"));
    };
    let Some(object) = value.as_object() else {
        return Err(format!("{context} build_this_first must be an object"));
    };
    let expected = expected_comment_build_this_first(card);
    let kind = super::require_non_empty_json_str(value, "kind", context)?;
    require_expected_value(
        kind,
        expected.kind,
        &format!("{context} build_this_first.kind"),
    )?;
    require_optional_string_value(
        object.get("command"),
        expected.command.as_deref(),
        &format!("{context} build_this_first.command"),
    )?;
    require_optional_string_value(
        object.get("route_kind"),
        expected.route_kind.as_deref(),
        &format!("{context} build_this_first.route_kind"),
    )?;
    require_projected_str(value, "summary", &expected.summary, context)
}

fn require_comment_minimal_repro_projection(
    comment: &serde_json::Value,
    card: &CardProjection,
    context: &str,
) -> Result<(), String> {
    let Some(value) = comment.get("minimal_repro") else {
        return Err(format!("{context} is missing minimal_repro"));
    };
    let Some(object) = value.as_object() else {
        return Err(format!("{context} minimal_repro must be an object"));
    };
    let expected = expected_comment_minimal_repro(card);
    let cue_context = format!("{context} minimal_repro");
    let kind = super::require_non_empty_json_str(value, "kind", &cue_context)?;
    require_expected_value(kind, expected.kind, &format!("{cue_context}.kind"))?;
    require_optional_string_value(
        object.get("command"),
        expected.command.as_deref(),
        &format!("{cue_context}.command"),
    )?;
    require_optional_string_value(
        object.get("route_kind"),
        expected.route_kind.as_deref(),
        &format!("{cue_context}.route_kind"),
    )?;
    require_projected_string_array(value, "steps", &expected.steps, &cue_context)?;
    require_projected_str(value, "limitation", expected.limitation, &cue_context)
}

fn require_optional_string_value(
    actual: Option<&serde_json::Value>,
    expected: Option<&str>,
    context: &str,
) -> Result<(), String> {
    match (actual, expected) {
        (Some(value), Some(expected)) => {
            let Some(actual) = value.as_str() else {
                return Err(format!("{context} must be a string"));
            };
            require_expected_value(actual, expected, context)
        }
        (Some(value), None) if value.is_null() => Ok(()),
        (None, None) => Ok(()),
        (Some(value), None) => Err(format!("{context} must be null; got `{value}`")),
        (None, Some(expected)) => Err(format!("{context} must be `{expected}`; got missing")),
    }
}

fn expected_comment_hypothesis(card: &CardProjection) -> String {
    format!(
        "static `{}` ReviewCard for `{}`; confirm with external evidence before treating it as observed runtime behavior",
        card.class_name,
        collapse_whitespace(&card.operation)
    )
}

// cards.json exposes ReachEvidence.summary, not its typed state. Reuse the
// existing exact summary parser, not coverage status or arbitrary cue prose.
// Obligation reach uses missing/present, so missing alone cannot mean unreached.
fn unreached_confirmation_owner(card: &CardProjection) -> Option<&str> {
    let claim = super::parse_fixture_reach_claim(card.reach.as_deref()?)?;
    if !matches!(
        claim.kind,
        super::FixtureReachClaimKind::NoStaticTestMention
    ) || claim.owner != card.owner
        || card.verify_commands.is_empty()
    {
        return None;
    }
    Some(&card.owner)
}

fn require_unreached_confirmation_evidence(card: &CardProjection) -> Result<(), String> {
    let Some(claim) = card
        .reach
        .as_deref()
        .and_then(super::parse_fixture_reach_claim)
    else {
        return Ok(());
    };
    if !matches!(
        claim.kind,
        super::FixtureReachClaimKind::NoStaticTestMention
    ) {
        return Ok(());
    }
    if claim.owner != card.owner {
        return Err("cards.json card unreached reach owner must match site.owner".to_string());
    }
    if card.obligation_evidence.is_empty() {
        return Err("cards.json card unreached reach requires obligation evidence".to_string());
    }
    for evidence in &card.obligation_evidence {
        if evidence
            .pointer("/reach/state")
            .and_then(serde_json::Value::as_str)
            != Some("missing")
            || evidence
                .pointer("/reach/present")
                .and_then(serde_json::Value::as_bool)
                != Some(false)
            || evidence
                .pointer("/reach/summary")
                .and_then(serde_json::Value::as_str)
                != card.reach.as_deref()
        {
            return Err(
                "cards.json card unreached reach must match obligation reach evidence".to_string(),
            );
        }
    }
    Ok(())
}

fn expected_comment_confirmation_step(card: &CardProjection) -> String {
    if let Some(command) = card.verify_commands.first() {
        return match unreached_confirmation_owner(card) {
            Some(owner) => format!(
                "write or identify a focused test for `{owner}` first (no test reaches it yet), then build/run `{command}` first, then attach a matching receipt if it confirms the route"
            ),
            None => format!(
                "build/run `{command}` first, then attach a matching receipt if it confirms the route"
            ),
        };
    }
    if let Some(route) = card.witness_routes.first() {
        return format!(
            "use the `{}` route in `witness-plan.md` to derive a focused repro or human review before upgrading confidence",
            route.kind
        );
    }
    "derive a focused confirmation from `unsafe-review explain` and human review before upgrading confidence".to_string()
}

fn expected_comment_build_this_first(card: &CardProjection) -> CommentBuildFirstProjection {
    if let Some(command) = card.verify_commands.first() {
        return CommentBuildFirstProjection {
            kind: "verify_command",
            command: Some(command.clone()),
            route_kind: card.witness_routes.first().map(|route| route.kind.clone()),
            summary: match unreached_confirmation_owner(card) {
                Some(owner) => format!(
                    "No test reaches `{owner}` yet; write or identify a focused test for `{owner}` first, then build/run `{command}` for this card; attach a matching receipt only if it confirms the route"
                ),
                None => format!(
                    "Build/run `{command}` first for this card; attach a matching receipt only if it confirms the route"
                ),
            },
        };
    }
    if let Some(route) = card.witness_routes.first() {
        return CommentBuildFirstProjection {
            kind: "witness_route",
            command: route.command.clone(),
            route_kind: Some(route.kind.clone()),
            summary: format!(
                "No automatic build/run command is available; use the `{}` route in `witness-plan.md` to derive a focused repro or human review before upgrading confidence",
                route.kind
            ),
        };
    }
    CommentBuildFirstProjection {
        kind: "human_review",
        command: None,
        route_kind: None,
        summary: "No automatic build/run command is available; derive the first confirmation from `unsafe-review explain` and human review before upgrading confidence".to_string(),
    }
}

fn expected_comment_minimal_repro(card: &CardProjection) -> CommentMinimalReproProjection {
    let identity_step = format!(
        "Confirm ReviewCard `{}` still maps to `{}` at `{}:{}:{}` before upgrading confidence.",
        card.id,
        collapse_whitespace(&card.operation),
        card.path,
        card.line,
        card.column
    );
    if let Some(command) = card.verify_commands.first() {
        return CommentMinimalReproProjection {
            kind: "verify_command",
            command: Some(command.clone()),
            route_kind: card.witness_routes.first().map(|route| route.kind.clone()),
            steps: vec![
                identity_step,
                match unreached_confirmation_owner(card) {
                    Some(owner) => format!(
                        "Write or identify a focused test for `{owner}` first (no test reaches it yet), then build/run `{command}` as the smallest available command for this card."
                    ),
                    None => format!("Build/run `{command}` as the smallest available command for this card."),
                },
                "Attach a matching receipt only if that run confirms the same route and ReviewCard identity.".to_string(),
            ],
            limitation: MINIMAL_REPRO_LIMITATION,
        };
    }
    if let Some(route) = card.witness_routes.first() {
        let route_step = if let Some(command) = &route.command {
            format!(
                "Use the `{}` route from `witness-plan.md`; start with `{command}` if it still targets this card.",
                route.kind
            )
        } else {
            format!(
                "Use the `{}` route from `witness-plan.md` to derive a focused repro or human review target for this card.",
                route.kind
            )
        };
        return CommentMinimalReproProjection {
            kind: "witness_route",
            command: route.command.clone(),
            route_kind: Some(route.kind.clone()),
            steps: vec![
                identity_step,
                route_step,
                "Attach a matching receipt only if the route confirms this card; otherwise keep the finding as a hypothesis to review.".to_string(),
            ],
            limitation: MINIMAL_REPRO_LIMITATION,
        };
    }
    CommentMinimalReproProjection {
        kind: "human_review",
        command: None,
        route_kind: None,
        steps: vec![
            identity_step,
            format!(
                "Use `unsafe-review explain {}` and human review to derive a focused repro before upgrading confidence.",
                card.id
            ),
            "Keep the finding advisory unless external evidence confirms the same route."
                .to_string(),
        ],
        limitation: MINIMAL_REPRO_LIMITATION,
    }
}

fn require_not_selected_card_projection(
    card: &serde_json::Value,
    projection: &CardProjection,
    context: &str,
) -> Result<(), String> {
    require_projected_str(card, "class", &projection.class_name, context)?;
    require_projected_str(card, "priority", &projection.priority, context)?;
    require_projected_str(card, "confidence", &projection.confidence, context)?;
    require_projected_str(card, "proof_path", &projection.proof_path, context)?;
    require_projected_str(card, "path", &projection.path, context)?;
    require_projected_u64(card, "line", projection.line, context)?;
    require_projected_str(card, "operation", &projection.operation, context)?;
    require_projected_str(
        card,
        "operation_family",
        &projection.operation_family,
        context,
    )?;
    require_projected_str(card, "next_action", &projection.next_action, context)
}

fn require_projected_witness_routes(
    value: &serde_json::Value,
    expected: &[WitnessRouteProjection],
    context: &str,
) -> Result<(), String> {
    require_projected_witness_routes_field(value, "witness_routes", expected, context)
}

fn require_projected_witness_routes_field(
    value: &serde_json::Value,
    field: &str,
    expected: &[WitnessRouteProjection],
    context: &str,
) -> Result<(), String> {
    let Some(actual) = value.get(field).and_then(serde_json::Value::as_array) else {
        return Err(format!("{context} is missing array field `{field}`"));
    };
    if actual.len() != expected.len() {
        return Err(format!(
            "{context} {field} must project {} cards.json route(s); got {}",
            expected.len(),
            actual.len()
        ));
    }
    for (idx, (actual, expected)) in actual.iter().zip(expected.iter()).enumerate() {
        let route_context = format!("{context} {field}[{idx}]");
        require_projected_str(actual, "kind", &expected.kind, &route_context)?;
        require_projected_str(actual, "reason", &expected.reason, &route_context)?;
        let actual_command = witness_route_command_projection(actual, &route_context)?;
        if actual_command != expected.command {
            return Err(format!(
                "{route_context} command must project cards.json value {:?}; got {:?}",
                expected.command, actual_command
            ));
        }
        let actual_required = witness_route_required_projection(actual, &route_context)?;
        if actual_required != expected.required {
            return Err(format!(
                "{route_context} required must project cards.json value `{}`; got `{actual_required}`",
                expected.required
            ));
        }
    }
    Ok(())
}

fn witness_route_required_projection(
    route: &serde_json::Value,
    context: &str,
) -> Result<bool, String> {
    let Some(required) = route.get("required").and_then(serde_json::Value::as_bool) else {
        return Err(format!("{context} required must be a boolean"));
    };
    Ok(required)
}

fn witness_route_summaries(routes: &[WitnessRouteProjection]) -> Vec<String> {
    routes
        .iter()
        .map(|route| format!("{}: {}", route.kind, route.reason))
        .collect()
}

fn require_projected_str(
    value: &serde_json::Value,
    field: &str,
    expected: &str,
    context: &str,
) -> Result<(), String> {
    let actual = super::require_non_empty_json_str(value, field, context)?;
    require_expected_value(actual, expected, &format!("{context} {field}"))
}

fn require_projected_u64(
    value: &serde_json::Value,
    field: &str,
    expected: u64,
    context: &str,
) -> Result<(), String> {
    let Some(actual) = value.get(field).and_then(serde_json::Value::as_u64) else {
        return Err(format!("{context} is missing {field}"));
    };
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "{context} {field} must project cards.json value `{expected}`; got `{actual}`"
        ))
    }
}

fn require_projected_string_array(
    value: &serde_json::Value,
    field: &str,
    expected: &[String],
    context: &str,
) -> Result<(), String> {
    let Some(actual) = value.get(field).and_then(serde_json::Value::as_array) else {
        return Err(format!("{context} is missing array field `{field}`"));
    };
    let actual = actual
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("{context} {field} values must be strings"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "{context} {field} must project cards.json value {:?}; got {:?}",
            expected, actual
        ))
    }
}

fn require_expected_value(actual: &str, expected: &str, context: &str) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{context} must be `{expected}`; got `{actual}`"))
    }
}

fn require_allowed_value(actual: &str, allowed: &[&str], context: &str) -> Result<(), String> {
    if allowed.contains(&actual) {
        Ok(())
    } else {
        Err(format!(
            "{context} must use a known review-budget reason; got `{actual}`"
        ))
    }
}

fn review_class_from_name(class_name: &str, context: &str) -> Result<ReviewClass, String> {
    for review_class in [
        ReviewClass::GuardedAndWitnessed,
        ReviewClass::GuardedUnwitnessed,
        ReviewClass::ContractMissing,
        ReviewClass::GuardMissing,
        ReviewClass::ReachableUnwitnessed,
        ReviewClass::UnsafeUnreached,
        ReviewClass::WitnessMismatch,
        ReviewClass::RequiresLoom,
        ReviewClass::RequiresSanitizer,
        ReviewClass::RequiresKaniOrCrux,
        ReviewClass::MiriUnsupported,
        ReviewClass::StaticUnknown,
        ReviewClass::BaselineKnown,
        ReviewClass::Suppressed,
    ] {
        if review_class.as_str() == class_name {
            return Ok(review_class);
        }
    }
    Err(format!(
        "{context} class `{class_name}` is not a known ReviewClass"
    ))
}

fn should_project_planned_comment(card: &CardProjection) -> bool {
    class_is_actionable(&card.class_name)
        && comment_surfacing_disposition(card).allows_inline_comment()
        && (card.priority == "high" || card.confidence == "high")
        && !matches!(card.confidence.as_str(), "low" | "unknown")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommentSurfacingDisposition {
    InlineCandidate,
    UnsafeDeclaration,
    FallbackUnsafeSite,
}

impl CommentSurfacingDisposition {
    fn allows_inline_comment(self) -> bool {
        matches!(self, Self::InlineCandidate)
    }

    fn is_human_review_only(self) -> bool {
        matches!(self, Self::UnsafeDeclaration | Self::FallbackUnsafeSite)
    }
}

fn comment_surfacing_disposition(card: &CardProjection) -> CommentSurfacingDisposition {
    match card.site_kind.as_str() {
        "unsafe_fn" | "unsafe_trait" => CommentSurfacingDisposition::UnsafeDeclaration,
        "unsafe_block" | "unsafe_impl" => CommentSurfacingDisposition::FallbackUnsafeSite,
        _ => CommentSurfacingDisposition::InlineCandidate,
    }
}

fn owner_card_covered_by_specific_operation(
    owner_card: &CardProjection,
    card_projections: &BTreeMap<String, CardProjection>,
    changed_card_ids: &BTreeSet<String>,
) -> bool {
    if !comment_surfacing_disposition(owner_card).is_human_review_only() {
        return false;
    }
    card_projections.values().any(|other| {
        other.id != owner_card.id
            && changed_card_ids.contains(&other.id)
            && comment_surfacing_disposition(other).allows_inline_comment()
            && other.path == owner_card.path
            && same_owner_context(&owner_card.owner, &other.owner)
    })
}

fn same_owner_context(owner: &str, other: &str) -> bool {
    !owner.trim().is_empty() && owner == other
}

fn owner_placeholder_context_ambiguous(
    owner_card: &CardProjection,
    card_projections: &BTreeMap<String, CardProjection>,
    changed_card_ids: &BTreeSet<String>,
) -> bool {
    owner_card.owner == "unknown"
        && comment_surfacing_disposition(owner_card).is_human_review_only()
        && card_projections.values().any(|other| {
            other.id != owner_card.id
                && changed_card_ids.contains(&other.id)
                && comment_surfacing_disposition(other).allows_inline_comment()
                && other.path == owner_card.path
                && other.owner == "unknown"
        })
}

/// Derive the expected `selection_reason` string from the card's coverage block
/// and signal level, mirroring the production logic in `selection.rs` (SPEC-0032).
fn expected_selection_reason(card: &CardProjection) -> String {
    let gap = expected_coverage_gap(card);
    let signal = if card.confidence == "high" {
        "high-confidence"
    } else {
        "high-priority"
    };
    format!("{gap} — actionable {signal} card")
}

/// Derive the expected `coverage_gap` string for a card from its SPEC-0029
/// coverage block slots. Mirrors `selection::coverage_gap` in unsafe-review-core.
///
/// Priority: contract_coverage → guard_coverage → test_reach_coverage →
/// witness_receipt_coverage → fallback.
fn expected_coverage_gap(card: &CardProjection) -> String {
    if card.contract_coverage != "present" {
        return format!("contract_coverage: {}", card.contract_coverage);
    }
    if card.guard_coverage != "present" {
        return format!("guard_coverage: {}", card.guard_coverage);
    }
    if card.test_reach_coverage != "present" {
        return format!("test_reach_coverage: {}", card.test_reach_coverage);
    }
    if card.witness_receipt_coverage != "present" {
        return format!(
            "witness_receipt_coverage: {}",
            card.witness_receipt_coverage
        );
    }
    "witness_receipt_coverage: missing".to_string()
}

fn expected_selection_reason_code(_card: &CardProjection) -> &'static str {
    "top_actionable_card"
}

/// Mirrors `unsafe_review_core::output::target_feature_summary::GroupKey`
/// equivalence (issue #1894), computed from the `cards.json`-derived
/// `CardProjection` fields available in this artifact checker. Two
/// `target_feature` cards are equivalent only when their file, class,
/// baseline movement, full coverage-slot state, structured set of
/// unsatisfied obligations, and next action are all identical;
/// architecture/feature literals in the operation expression are normalized
/// away first (metadata, not group identity).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TargetFeatureGroupKey {
    path: String,
    class_name: String,
    baseline_state: String,
    contract_coverage: String,
    guard_coverage: String,
    test_reach_coverage: String,
    witness_receipt_coverage: String,
    next_action: String,
    missing_obligations: Vec<String>,
    shape: String,
}

fn target_feature_group_key(card: &CardProjection) -> TargetFeatureGroupKey {
    TargetFeatureGroupKey {
        path: card.path.clone(),
        class_name: card.class_name.clone(),
        baseline_state: card.baseline_state.clone(),
        contract_coverage: card.contract_coverage.clone(),
        guard_coverage: card.guard_coverage.clone(),
        test_reach_coverage: card.test_reach_coverage.clone(),
        witness_receipt_coverage: card.witness_receipt_coverage.clone(),
        next_action: card.next_action.clone(),
        missing_obligations: unsatisfied_obligation_keys(card),
        shape: normalized_target_feature_shape(&card.operation),
    }
}

/// Mirrors `target_feature_summary::unsatisfied_obligation_keys` (and thus
/// `comment_budget_key`'s obligation derivation, minus the family prefix):
/// sorted, deduplicated unsatisfied `obligation_evidence[].key` values,
/// falling back to `["review"]` when every obligation is fully discharged
/// (issue #1894 finding 2). Without this, two `target_feature` cards with
/// different unmet obligations could collapse into one equivalence group
/// even though the canonical family/obligation comment budget
/// (`comment_budget_key`) keeps them distinct candidates.
fn unsatisfied_obligation_keys(card: &CardProjection) -> Vec<String> {
    let mut obligations: Vec<String> = card
        .obligation_evidence
        .iter()
        .filter(|evidence| {
            !evidence_axis_present(evidence, "contract")
                || !evidence_axis_present(evidence, "discharge")
                || !evidence_axis_present(evidence, "reach")
                || !evidence_axis_present(evidence, "witness")
        })
        .filter_map(|evidence| evidence.get("key").and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .collect();
    obligations.sort_unstable();
    obligations.dedup();
    if obligations.is_empty() {
        obligations.push("review".to_string());
    }
    obligations
}

/// Mirrors `target_feature_summary::normalized_shape`: replaces every quoted
/// string literal (the architecture/feature list) with a placeholder so
/// `enable = "avx2"` and `enable = "neon"` normalize identically.
fn normalized_target_feature_shape(expression: &str) -> String {
    let mut shape = String::with_capacity(expression.len());
    let mut in_quotes = false;
    for ch in expression.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            shape.push('"');
            if in_quotes {
                shape.push('*');
            }
            continue;
        }
        if in_quotes {
            continue;
        }
        shape.push(ch);
    }
    shape.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Mirrors `selection::importance_rank`'s gap-severity component exactly,
/// reading the same SPEC-0029 coverage-slot strings `CardProjection` already
/// carries.
fn projection_gap_severity_rank(card: &CardProjection) -> u8 {
    if card.contract_coverage != "present" {
        return 0;
    }
    if card.guard_coverage == "missing" {
        return 1;
    }
    if card.guard_coverage == "weak" {
        return 2;
    }
    if card.test_reach_coverage == "weak" {
        return 3;
    }
    if card.test_reach_coverage != "present" {
        return 4;
    }
    5
}

/// Mirrors `selection::importance_rank` exactly (priority, gap severity,
/// confidence, then `(file, line)` as the deterministic tiebreak) so this
/// checker picks the identical representative production picks among a
/// group's eligible members (issue #1894 finding 1).
fn projection_importance_rank(card: &CardProjection) -> (u8, u8, u8, &str, u64) {
    let priority_rank: u8 = if card.priority == "high" { 0 } else { 1 };
    let gap_rank = projection_gap_severity_rank(card);
    let confidence_rank: u8 = if card.confidence == "high" { 0 } else { 1 };
    (
        priority_rank,
        gap_rank,
        confidence_rank,
        card.path.as_str(),
        card.line,
    )
}

/// The set of `target_feature` card ids that are ELIGIBLE (per
/// `should_project_planned_comment`, which mirrors `should_plan_comment`)
/// non-representative members of an equivalence group
/// (`target_feature_group_key` collision with 2+ eligible members),
/// mirroring `selection::target_feature_grouped_repetition_ids` exactly
/// (issue #1894 finding 1).
///
/// Grouping is applied strictly AFTER eligibility: an equivalence group can
/// contain a mix of eligible and ineligible cards, and only the eligible
/// subset competes for the representative slot, chosen by
/// `projection_importance_rank` (not line/id order). Ineligible members are
/// never included here -- they keep their own canonical non-selection
/// reason (`outside_changed_hunk`, `human_deep_review_only`,
/// `lower_relevance`, ...), never `grouped_repetition`. Computed once per
/// artifact check so the O(n) grouping pass does not repeat per
/// `not_selected` entry.
fn target_feature_repetition_omitted_ids(
    card_projections: &BTreeMap<String, CardProjection>,
) -> BTreeSet<String> {
    let mut by_key: BTreeMap<TargetFeatureGroupKey, Vec<&CardProjection>> = BTreeMap::new();
    for card in card_projections.values() {
        if card.operation_family != "target_feature" {
            continue;
        }
        by_key
            .entry(target_feature_group_key(card))
            .or_default()
            .push(card);
    }

    let mut omitted = BTreeSet::new();
    for cards in by_key.into_values() {
        let mut eligible: Vec<&CardProjection> = cards
            .into_iter()
            .filter(|card| should_project_planned_comment(card))
            .collect();
        if eligible.len() < 2 {
            continue;
        }
        eligible.sort_by(|left, right| {
            projection_importance_rank(left)
                .cmp(&projection_importance_rank(right))
                .then_with(|| left.id.cmp(&right.id))
        });
        for card in eligible.into_iter().skip(1) {
            omitted.insert(card.id.clone());
        }
    }
    omitted
}

fn expected_non_selection_reason(
    card: &CardProjection,
    planned_count: usize,
    selected_budget_keys: &BTreeSet<String>,
    changed_line: bool,
    card_projections: &BTreeMap<String, CardProjection>,
    changed_card_ids: &BTreeSet<String>,
    target_feature_repetition_omitted: &BTreeSet<String>,
) -> &'static str {
    if target_feature_repetition_omitted.contains(&card.id) {
        return "grouped with an equivalent repetitive target_feature site; see the target-feature summary for the selected representative";
    }
    if owner_card_covered_by_specific_operation(card, card_projections, changed_card_ids) {
        "owner-contract obligation covered by a more-specific operation card at the same region"
    } else {
        expected_non_selection_reason_without_owner_coverage(
            card,
            planned_count,
            selected_budget_keys,
            changed_line,
        )
    }
}

fn expected_non_selection_reason_without_owner_coverage(
    card: &CardProjection,
    planned_count: usize,
    selected_budget_keys: &BTreeSet<String>,
    changed_line: bool,
) -> &'static str {
    if !changed_line {
        "outside changed hunk"
    } else if !class_is_actionable(&card.class_name) {
        "class not eligible for inline comments"
    } else if matches!(
        comment_surfacing_disposition(card),
        CommentSurfacingDisposition::UnsafeDeclaration
    ) {
        "unsafe declaration is not selected for inline comments"
    } else if matches!(
        comment_surfacing_disposition(card),
        CommentSurfacingDisposition::FallbackUnsafeSite
    ) {
        "operation family unknown"
    } else if matches!(card.confidence.as_str(), "low" | "unknown") {
        "confidence below inline comment threshold"
    } else if !(card.priority == "high" || card.confidence == "high") {
        "priority/confidence below inline comment threshold"
    } else if selected_budget_keys.contains(&comment_budget_key(card)) {
        "covered by selected family/obligation sibling"
    } else if planned_count >= 3 {
        "comment-plan max of three candidates reached"
    } else {
        "not selected by current inline comment policy"
    }
}

fn expected_non_selection_reason_code(
    card: &CardProjection,
    planned_count: usize,
    selected_budget_keys: &BTreeSet<String>,
    changed_line: bool,
    card_projections: &BTreeMap<String, CardProjection>,
    changed_card_ids: &BTreeSet<String>,
    target_feature_repetition_omitted: &BTreeSet<String>,
) -> &'static str {
    if target_feature_repetition_omitted.contains(&card.id) {
        return "grouped_repetition";
    }
    if owner_card_covered_by_specific_operation(card, card_projections, changed_card_ids) {
        "covered_by_specific_operation_card"
    } else {
        expected_non_selection_reason_code_without_owner_coverage(
            card,
            planned_count,
            selected_budget_keys,
            changed_line,
        )
    }
}

fn expected_non_selection_reason_code_without_owner_coverage(
    card: &CardProjection,
    planned_count: usize,
    selected_budget_keys: &BTreeSet<String>,
    changed_line: bool,
) -> &'static str {
    if !changed_line {
        "outside_changed_hunk"
    } else if !class_is_actionable(&card.class_name)
        || comment_surfacing_disposition(card).is_human_review_only()
    {
        "human_deep_review_only"
    } else if matches!(card.confidence.as_str(), "low" | "unknown")
        || !(card.priority == "high" || card.confidence == "high")
    {
        "lower_relevance"
    } else if selected_budget_keys.contains(&comment_budget_key(card)) {
        "covered_by_selected_family_obligation"
    } else if planned_count >= 3 {
        "budget_exhausted"
    } else {
        "not_selected_by_policy"
    }
}

struct NonSelectionReasonContext<'a> {
    planned_count: usize,
    selected_budget_keys: &'a BTreeSet<String>,
    changed_line: bool,
    card_projections: &'a BTreeMap<String, CardProjection>,
    changed_card_ids: &'a BTreeSet<String>,
    target_feature_repetition_omitted: &'a BTreeSet<String>,
}

fn require_expected_non_selection_reason_pair(
    actual_reason: &str,
    actual_reason_code: &str,
    card: &CardProjection,
    context: NonSelectionReasonContext<'_>,
) -> Result<(), String> {
    let expected_reason = expected_non_selection_reason(
        card,
        context.planned_count,
        context.selected_budget_keys,
        context.changed_line,
        context.card_projections,
        context.changed_card_ids,
        context.target_feature_repetition_omitted,
    );
    let expected_reason_code = expected_non_selection_reason_code(
        card,
        context.planned_count,
        context.selected_budget_keys,
        context.changed_line,
        context.card_projections,
        context.changed_card_ids,
        context.target_feature_repetition_omitted,
    );
    if actual_reason == expected_reason && actual_reason_code == expected_reason_code {
        return Ok(());
    }

    // cards.json renders a missing owner as the public "unknown" placeholder,
    // which is indistinguishable from a real Rust item named `unknown`. In that
    // one lossy case, both the covered and non-covered owner-card reasons are
    // valid projections of the underlying ReviewCard state.
    if owner_placeholder_context_ambiguous(card, context.card_projections, context.changed_card_ids)
    {
        let fallback_reason = expected_non_selection_reason_without_owner_coverage(
            card,
            context.planned_count,
            context.selected_budget_keys,
            context.changed_line,
        );
        let fallback_reason_code = expected_non_selection_reason_code_without_owner_coverage(
            card,
            context.planned_count,
            context.selected_budget_keys,
            context.changed_line,
        );
        if actual_reason == fallback_reason && actual_reason_code == fallback_reason_code {
            return Ok(());
        }
    }

    Err(format!(
        "comment-plan.json not_selected reason pair must be (`{expected_reason}`, `{expected_reason_code}`); got (`{actual_reason}`, `{actual_reason_code}`)"
    ))
}

fn comment_budget_key(card: &CardProjection) -> String {
    let mut obligations = card
        .obligation_evidence
        .iter()
        .filter(|evidence| {
            !evidence_axis_present(evidence, "contract")
                || !evidence_axis_present(evidence, "discharge")
                || !evidence_axis_present(evidence, "reach")
                || !evidence_axis_present(evidence, "witness")
        })
        .filter_map(|evidence| evidence.get("key").and_then(serde_json::Value::as_str))
        .collect::<Vec<_>>();
    obligations.sort_unstable();
    obligations.dedup();
    if obligations.is_empty() {
        obligations.push("review");
    }
    format!("{}:{}", card.operation_family, obligations.join("|"))
}

fn evidence_axis_present(evidence: &serde_json::Value, axis: &str) -> bool {
    evidence
        .get(axis)
        .and_then(|axis| axis.get("present"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn expected_relevance(card: &CardProjection) -> &'static str {
    let high_priority = card.priority == "high";
    let high_confidence = card.confidence == "high";
    if matches!(card.confidence.as_str(), "low" | "unknown") {
        "low"
    } else if high_priority && high_confidence {
        "high"
    } else if high_priority || high_confidence {
        "medium"
    } else {
        "low"
    }
}

fn expected_actionability(class_name: &str) -> &'static str {
    match class_name {
        "guard_missing" => "specific_guard_missing",
        "contract_missing" => "specific_contract_missing",
        "guarded_unwitnessed"
        | "reachable_unwitnessed"
        | "requires_loom"
        | "requires_sanitizer"
        | "requires_kani_or_crux"
        | "miri_unsupported" => "specific_witness_missing",
        "witness_mismatch" => "specific_receipt_missing",
        "unsafe_unreached" => "specific_reach_missing",
        "static_unknown" => "human_review_only",
        _ => "not_actionable",
    }
}

fn class_is_actionable(class_name: &str) -> bool {
    review_class_from_name(class_name, "comment-plan.json").is_ok_and(|class| class.is_actionable())
}

const KNOWN_RELEVANCE_VALUES: &[&str] = &["high", "medium", "low"];

fn require_relevance_value(value: &str, context: &str) -> Result<(), String> {
    if KNOWN_RELEVANCE_VALUES.contains(&value) {
        Ok(())
    } else {
        Err(format!(
            "{context} relevance must be one of high/medium/low; got `{value}`"
        ))
    }
}

fn check_witness_plan_artifact(
    dir: &Path,
    card_count: usize,
    open_actionable_gaps: usize,
    card_projections: &BTreeMap<String, CardProjection>,
    manual_candidates: &ManualCandidateIndexProjection,
) -> Result<(), String> {
    let path = dir.join("witness-plan.md");
    let text = super::read_to_string(&path)?;
    let review_cards_line = format!("- Review cards: {card_count}");
    let open_actionable_line = format!("- Open actionable gaps: {open_actionable_gaps}");
    let policy_mode_line = "- Policy mode: `advisory`";
    super::require_text_contains_all(
        &text,
        &path,
        &[
            "# unsafe-review witness plan",
            review_cards_line.as_str(),
            open_actionable_line.as_str(),
            policy_mode_line,
            "does not run Miri",
            "cargo-careful",
            "not UB-free status",
        ],
    )?;
    super::require_text_contains_any(
        &text,
        &path,
        &["not a proof of memory safety", "not memory-safety proof"],
    )?;
    super::require_text_contains_any(
        &text,
        &path,
        &["not a Miri result", "not Miri-clean status"],
    )?;
    if card_count > 0 {
        super::require_text_contains_all(
            &text,
            &path,
            &[
                "## Route groups",
                "- Route:",
                "What it can show",
                "What it cannot prove",
                "Receipt hint",
            ],
        )?;
    } else {
        super::require_text_contains_all(
            &text,
            &path,
            &[
                "No changed unsafe-review gaps were found.",
                "unsafe site executed",
            ],
        )?;
    }
    require_witness_plan_card_projections(&text, &path, card_projections)?;
    check_manual_candidate_witness_plan_text(&text, &path, manual_candidates)?;
    Ok(())
}

fn check_manual_candidate_witness_plan_text(
    text: &str,
    path: &Path,
    manual_candidates: &ManualCandidateIndexProjection,
) -> Result<(), String> {
    if manual_candidates.count == 0 {
        return Ok(());
    }

    super::require_text_contains(text, "## Manual candidate witness follow-up", path)?;
    super::require_text_contains(
        text,
        &format!(
            "- Imported manual candidates: {} (manual/advisory; not analyzer-discovered ReviewCards)",
            manual_candidates.count
        ),
        path,
    )?;
    let Some(first) = manual_candidates.candidates.first() else {
        return Err(format!(
            "{} has manual candidate count but no first candidate projection",
            path.display()
        ));
    };
    super::require_text_contains(
        text,
        &format!(
            "- First manual candidate: `{}` at `{}` (`{}`)",
            first.id, first.location_text, first.operation_family
        ),
        path,
    )?;
    super::require_text_contains(
        text,
        &format!("- Safe caller route: {}", first.safe_caller),
        path,
    )?;
    super::require_text_contains(
        text,
        &format!("- Invariant at risk: {}", first.invariant),
        path,
    )?;
    super::require_text_contains(
        text,
        &format!("- External evidence refs: {}", first.evidence_refs),
        path,
    )?;
    check_manual_candidate_front_door_guidance_text(text, path, first, false)?;
    check_manual_candidate_queue_preview_text(
        text,
        path,
        manual_candidates,
        MANUAL_CANDIDATE_REVIEW_KIT_QUEUE_LIMIT,
        false,
    )?;
    for expected in [
        "unsafe-review candidate witness-plan",
        "unsafe-review context",
        &first.id,
        "manual-candidates.json",
        "ReviewCard-only witness route groups",
        "not analyzer-discovered",
        "did not discover",
        "did not run witnesses",
        "edit source",
        "policy inputs",
        "do not import ReviewCard witness evidence",
    ] {
        super::require_text_contains(text, expected, path)?;
    }
    Ok(())
}

// The renderer groups the routes selected in cards.json by family. A card
// can recur in several groups (e.g. FFI), with JSON order within each group.
fn require_witness_plan_card_projections(
    text: &str,
    path: &Path,
    card_projections: &BTreeMap<String, CardProjection>,
) -> Result<(), String> {
    // Markdown also treats a lone CR as a line break. Rust's lines() only
    // consumes LF and CRLF, so a bare CR could hide a field in a receipt hint.
    if text.lines().any(|line| line.contains('\r')) {
        return Err(format!(
            "{} has a bare carriage return in the witness plan",
            path.display()
        ));
    }
    let fallback = WitnessRouteProjection {
        kind: "human-deep-review".to_string(),
        reason: "no automatic witness route was selected".to_string(),
        command: None,
        required: false,
    };
    let mut expected = BTreeMap::<_, Vec<_>>::new();
    for (card_id, card) in card_projections {
        let routes = if card.witness_routes.is_empty() {
            std::slice::from_ref(&fallback)
        } else {
            &card.witness_routes
        };
        for route in routes {
            let group = match route.kind.as_str() {
                "miri" | "cargo-careful" => "Miri / cargo-careful",
                "asan" | "msan" | "tsan" | "lsan" => "Sanitizers",
                "loom" | "shuttle" => "Loom / Shuttle",
                "kani" | "crux" => "Kani / Crux",
                "human-deep-review" | "unsupported" => "Human deep review / unsupported",
                kind => {
                    return Err(format!(
                        "{} unknown witness route `{kind}` for ReviewCard `{card_id}`",
                        path.display()
                    ));
                }
            };
            expected
                .entry((card_id.as_str(), group))
                .or_default()
                .push(route);
        }
    }

    // Consume each (card, family) once. Whole headings bound sections, so
    // neither a neighbouring card nor text after the trust boundary can help.
    let mut section_heading = None;
    let mut group = "";
    let mut rest = text;
    let mut stray = false;
    while !rest.is_empty() {
        let (line, tail) = rest.split_once('\n').unwrap_or((rest, ""));
        rest = tail;
        let line = line.trim();
        if line.starts_with("## ") {
            if line == "## Route groups" && section_heading.is_some() {
                return Err(format!(
                    "{} has a repeated or displaced witness route groups section",
                    path.display()
                ));
            }
            section_heading = Some(line);
            group = "";
        } else if let Some(title) = line.strip_prefix("### ") {
            group = if section_heading == Some("## Route groups") {
                title
            } else {
                ""
            };
        } else if let Some(heading) = line.strip_prefix("#### ") {
            let card_id = heading
                .strip_prefix('`')
                .and_then(|id| id.strip_suffix('`'))
                .ok_or_else(|| {
                    format!(
                        "{} witness-plan route heading must contain only a ReviewCard id",
                        path.display()
                    )
                })?;
            let card = card_projections.get(card_id).ok_or_else(|| {
                format!(
                    "{} witness-plan route heading references unknown card id `{card_id}`",
                    path.display()
                )
            })?;
            let routes = expected.remove(&(card_id, group)).ok_or_else(|| {
                format!(
                    "{} witness-plan ReviewCard `{card_id}` has a duplicate or unexpected witness route section in `{group}`",
                    path.display()
                )
            })?;
            let len = rest
                .split_inclusive('\n')
                .take_while(|line| !line.trim_start().starts_with('#'))
                .map(str::len)
                .sum::<usize>();
            let (section, tail) = rest.split_at(len);
            rest = tail;
            require_witness_plan_common_card_projection(section, path, card_id, card)?;
            require_witness_plan_routes(section, path, card, &routes)?;
        } else if line.starts_with('#')
            && (section_heading.is_some() || line != "# unsafe-review witness plan")
        {
            // The section scanner stops at every heading. Never retain the
            // previous family across an empty, tab-separated or top-level one.
            return Err(format!(
                "{} unexpected witness-plan heading `{line}`",
                path.display()
            ));
        } else if witness_plan_field(line) {
            stray = true;
        }
    }
    if let Some(((card_id, group), _)) = expected.first_key_value() {
        return Err(format!(
            "{} witness-plan must include a section for ReviewCard `{card_id}` in `{group}`",
            path.display()
        ));
    }
    if stray {
        return Err(format!(
            "{} has a witness route or command outside a ReviewCard section",
            path.display()
        ));
    }
    Ok(())
}

// Before Verify and outside a card, recognize fields even inside nested
// lists or quotes. The actual entries still need the renderer's exact form.
fn witness_plan_field(line: &str) -> bool {
    let mut item = line.trim();
    while let Some(inner) = list_item(item).or_else(|| item.strip_prefix('>')) {
        item = inner.trim_start();
    }
    item.starts_with("```")
        || item.starts_with("~~~")
        || item.split_once(':').is_some_and(|(label, _)| {
            matches!(
                label.trim_end().trim_matches(['*', '_', '`']),
                "Route" | "Reason" | "Command" | "Verify command" | "Verify commands"
            )
        })
}

fn witness_command_matches<'a>(lines: &mut impl Iterator<Item = &'a str>, command: &str) -> bool {
    lines.next() == Some("```bash") && lines.next() == Some(command) && lines.next() == Some("```")
}

fn require_witness_plan_routes(
    section: &str,
    path: &Path,
    card: &CardProjection,
    routes: &[&WitnessRouteProjection],
) -> Result<(), String> {
    let card_id = &card.id;
    let context = format!(
        "{} witness-plan ReviewCard `{card_id}` witness route",
        path.display()
    );
    // Consume the separate Verify examples first. Neither these fences nor a
    // neighbouring route's command may stand in for a missing Command block.
    let mut lines = section
        .lines()
        .map(str::trim_end)
        .skip_while(|line| !witness_plan_field(line))
        .filter(|line| !line.is_empty())
        .peekable();
    if !card.verify_commands.is_empty() {
        let heading = if card.verify_commands.len() == 1 {
            "- Verify command:"
        } else {
            "- Verify commands:"
        };
        if lines.next() != Some(heading) {
            return Err(format!(
                "{context} section must start its commands with `{heading}`"
            ));
        }
    }
    for command in &card.verify_commands {
        if !witness_command_matches(&mut lines, command) {
            return Err(format!(
                "{} must include verify command `{command}` for ReviewCard `{card_id}`",
                path.display()
            ));
        }
    }
    for route in routes {
        let route_line = format!("- Route: `{}`", route.kind);
        if lines.next() != Some(route_line.as_str()) {
            return Err(format!("{context} must include `{route_line}`"));
        }
        let reason = format!("  - Reason: {}", route.reason);
        if lines.next() != Some(reason.as_str()) {
            return Err(format!(
                "{context} reason must include `{reason}` immediately after `{}`",
                route.kind
            ));
        }
        for label in ["  - What it can show: ", "  - What it cannot prove: "] {
            lines.next_if(|line| line.starts_with(label));
        }
        if let Some(command) = &route.command {
            if lines.next() != Some("  - Command:") || !witness_command_matches(&mut lines, command)
            {
                return Err(format!(
                    "{context} command must include fenced command `{command}` for `{}`",
                    route.kind
                ));
            }
        } else if !card.witness_routes.is_empty()
            && lines.next() != Some("  - Command: no automatic command; route to human review.")
        {
            return Err(format!(
                "{context} `{}` must include the manual command cue",
                route.kind
            ));
        }
        lines.next_if(|line| line.starts_with("  - Receipt hint: "));
        if lines
            .peek()
            .is_some_and(|line| !line.starts_with("- Route: "))
        {
            return Err(format!(
                "{context} `{}` has an extra command or unexpected content",
                route.kind
            ));
        }
    }
    if lines.next().is_some() {
        return Err(format!("{context} section has an extra route"));
    }
    Ok(())
}

fn require_witness_plan_common_card_projection(
    section: &str,
    path: &Path,
    card_id: &str,
    card: &CardProjection,
) -> Result<(), String> {
    require_witness_plan_card_line(
        section,
        path,
        card_id,
        "class",
        &format!("- Class: `{}`", card.class_name),
    )?;
    require_witness_plan_card_line(
        section,
        path,
        card_id,
        "proof path",
        &format!("- Proof path: `{}`", card.proof_path),
    )?;
    require_witness_plan_card_line(
        section,
        path,
        card_id,
        "location",
        &format!("- Location: {}:{}", card.path, card.line),
    )?;
    require_witness_plan_card_line(
        section,
        path,
        card_id,
        "operation",
        &format!("- Operation: `{}`", card.operation),
    )?;
    require_witness_plan_card_line(
        section,
        path,
        card_id,
        "operation family",
        &format!("- Operation family: `{}`", card.operation_family),
    )?;
    require_witness_plan_card_line(
        section,
        path,
        card_id,
        "hazards",
        &format!("- Hazards: {}", witness_plan_hazard_summary(&card.hazards)),
    )?;
    for (idx, condition) in card.required_safety_conditions.iter().enumerate() {
        let expected = witness_plan_required_condition_line(
            condition,
            &format!("cards.json card `{card_id}` required_safety_conditions[{idx}]"),
        )?;
        require_witness_plan_card_line(
            section,
            path,
            card_id,
            "required safety condition",
            &expected,
        )?;
    }
    for (idx, evidence) in card.obligation_evidence.iter().enumerate() {
        let expected = witness_plan_obligation_evidence_line(
            evidence,
            &format!("cards.json card `{card_id}` obligation_evidence[{idx}]"),
        )?;
        require_witness_plan_card_line(section, path, card_id, "obligation evidence", &expected)?;
    }
    require_witness_plan_card_line(
        section,
        path,
        card_id,
        "next action",
        &format!("- Next action: {}", card.next_action),
    )?;
    require_witness_plan_card_line(
        section,
        path,
        card_id,
        "hypothesis",
        &format!(
            "- Hypothesis to confirm: static `{}` ReviewCard",
            card.class_name
        ),
    )?;
    require_witness_plan_card_line(
        section,
        path,
        card_id,
        "confirmation step",
        &expected_witness_confirmation_step_fragment(card),
    )
}

// This existing producer surface uses its own legacy formatter. Keep that
// exact contract here; JSON, comments and PR summaries require the newer
// test-first cue. Producer prose alignment remains tracked under issue #2302.
fn expected_witness_confirmation_step_fragment(card: &CardProjection) -> String {
    if let Some(command) = card.verify_commands.first() {
        return format!("- Confirmation step: build/run `{command}` first");
    }
    if let Some(route) = card.witness_routes.first() {
        return format!("- Confirmation step: use the `{}` route", route.kind);
    }
    "- Confirmation step: derive a focused confirmation".to_string()
}

fn expected_confirmation_step_fragment(card: &CardProjection) -> String {
    if let Some(command) = card.verify_commands.first() {
        if let Some(owner) = unreached_confirmation_owner(card) {
            return format!(
                "- Confirmation step: write or identify a focused test for `{owner}` first (no test reaches it yet), then build/run `{command}` first"
            );
        }
        return format!("- Confirmation step: build/run `{command}` first");
    }
    if let Some(route) = card.witness_routes.first() {
        return format!("- Confirmation step: use the `{}` route", route.kind);
    }
    "- Confirmation step: derive a focused confirmation".to_string()
}

fn witness_plan_hazard_summary(hazards: &[String]) -> String {
    if hazards.is_empty() {
        return "none recorded".to_string();
    }
    hazards
        .iter()
        .map(|hazard| format!("`{hazard}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn witness_plan_required_condition_line(
    condition: &serde_json::Value,
    context: &str,
) -> Result<String, String> {
    let key = super::require_non_empty_json_str(condition, "key", context)?;
    let description = super::require_non_empty_json_str(condition, "description", context)?;
    Ok(format!("  - `{}`: {}", key, one_line_text(description)))
}

fn witness_plan_obligation_evidence_line(
    evidence: &serde_json::Value,
    context: &str,
) -> Result<String, String> {
    let key = super::require_non_empty_json_str(evidence, "key", context)?;
    let (contract_state, contract_summary) =
        witness_plan_evidence_state_parts(evidence, "contract", context)?;
    let (discharge_state, discharge_summary) =
        witness_plan_evidence_state_parts(evidence, "discharge", context)?;
    let (reach_state, reach_summary) =
        witness_plan_evidence_state_parts(evidence, "reach", context)?;
    let (witness_state, witness_summary) =
        witness_plan_evidence_state_parts(evidence, "witness", context)?;
    Ok(format!(
        "  - `{}`: contract `{}` ({}); discharge `{}` ({}); reach `{}` ({}); witness `{}` ({})",
        key,
        contract_state,
        one_line_text(contract_summary),
        discharge_state,
        one_line_text(discharge_summary),
        reach_state,
        one_line_text(reach_summary),
        witness_state,
        one_line_text(witness_summary)
    ))
}

fn witness_plan_evidence_state_parts<'a>(
    evidence: &'a serde_json::Value,
    key: &str,
    context: &str,
) -> Result<(&'a str, &'a str), String> {
    let Some(value) = evidence.get(key) else {
        return Err(format!("{context} is missing {key}"));
    };
    let state = super::require_non_empty_json_str(value, "state", &format!("{context}.{key}"))?;
    let summary = super::require_non_empty_json_str(value, "summary", &format!("{context}.{key}"))?;
    Ok((state, summary))
}

fn one_line_text(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn witness_route_command_projection(
    route: &serde_json::Value,
    context: &str,
) -> Result<Option<String>, String> {
    let Some(command) = route.get("command") else {
        return Ok(None);
    };
    if command.is_null() {
        return Ok(None);
    }
    let Some(command) = command.as_str() else {
        return Err(format!("{context} command must be null or a string"));
    };
    if command.trim().is_empty() {
        return Err(format!("{context} command must not be empty"));
    }
    Ok(Some(command.to_string()))
}

fn require_witness_plan_card_line(
    section: &str,
    path: &Path,
    card_id: &str,
    field: &str,
    expected: &str,
) -> Result<(), String> {
    if section.contains(expected) {
        Ok(())
    } else {
        Err(format!(
            "{} witness-plan ReviewCard `{card_id}` {field} must include `{expected}`",
            path.display()
        ))
    }
}

fn check_first_pr_markdown_card_identity(
    dir: &Path,
    summary: &AdvisoryArtifactSummary,
) -> Result<(), String> {
    let card_ids = &summary.card_ids;
    let card_projections = &summary.card_projections;
    let repair_queue_projections = &summary.repair_queue_projections;
    let pr_summary_path = dir.join("pr-summary.md");
    let pr_summary = super::read_to_string(&pr_summary_path)?.replace("\r\n", "\n");
    require_text_mentions_only_known_card_ids(&pr_summary, &pr_summary_path, card_ids)?;
    // The PR summary groups owner obligations. The standalone witness plan
    // below still has to name every individual card, including those owners.
    let mut owners = Vec::new();
    let mut individuals = Vec::new();
    for id in &summary.card_order {
        let card = card_projections
            .get(id)
            .ok_or_else(|| format!("missing cards.json projection for `{id}`"))?;
        match card.operation_family.as_str() {
            "unsafe_declaration" | "unknown" => owners.push(card),
            _ => individuals.push(card),
        }
    }
    let (table, witness) = pr_summary_sections(&pr_summary, &pr_summary_path)?;
    require_markdown_top_card_projection(&pr_summary, &pr_summary_path, card_projections)?;
    require_pr_summary_top_card_repair_queue_projection(
        &pr_summary,
        &pr_summary_path,
        card_ids,
        repair_queue_projections,
    )?;
    let table = pr_card_table(table, &pr_summary_path, !card_ids.is_empty())?;
    require_pr_summary_owner_group(&table, witness, &pr_summary_path, &owners)?;
    require_pr_summary_card_table_projection(&table, &pr_summary_path, &individuals)?;
    require_pr_summary_witness_plan_projection(witness, &pr_summary_path, &individuals)?;

    let witness_plan_path = dir.join("witness-plan.md");
    let witness_plan = super::read_to_string(&witness_plan_path)?;
    require_text_mentions_only_known_card_ids(&witness_plan, &witness_plan_path, card_ids)?;
    require_text_mentions_all_card_ids(&witness_plan, &witness_plan_path, card_ids)
}

fn require_pr_summary_top_card_repair_queue_projection(
    text: &str,
    path: &Path,
    card_ids: &BTreeSet<String>,
    repair_queue_projections: &BTreeMap<String, RepairQueueProjection>,
) -> Result<(), String> {
    if card_ids.is_empty() {
        return Ok(());
    }
    let top_card_id = markdown_top_card_id(text, path)?;
    let projection = repair_queue_projections.get(&top_card_id).ok_or_else(|| {
        format!(
            "repair-queue.json does not include top card `{top_card_id}` for {}",
            path.display()
        )
    })?;
    let expected = expected_agent_handoff_summary(projection);
    if text.contains(&expected) {
        Ok(())
    } else {
        Err(format!(
            "{} top card `{top_card_id}` agent handoff must include `{expected}`",
            path.display()
        ))
    }
}

fn markdown_top_card_id(text: &str, path: &Path) -> Result<String, String> {
    let mut ids = markdown_top_card_section(text).lines().filter_map(|line| {
        let trimmed = line.trim();
        trimmed
            .strip_prefix("- ID: `")
            .or_else(|| trimmed.strip_prefix("- Top card: `"))
    });
    let id = ids
        .next()
        .and_then(|value| value.strip_suffix('`'))
        .filter(|id| !id.is_empty() && !id.contains('`'))
        .ok_or_else(|| format!("{} must include a top ReviewCard id line", path.display()))?;
    if ids.next().is_some() {
        return Err(format!(
            "{} must include exactly one top ReviewCard id line",
            path.display()
        ));
    }
    Ok(id.to_string())
}

fn expected_agent_handoff_summary(projection: &RepairQueueProjection) -> String {
    let bucket_reasons = projection
        .buckets
        .iter()
        .map(|bucket| expected_repair_queue_bucket_reason(bucket).to_string())
        .collect::<Vec<_>>();
    format!(
        "- Agent handoff: `{}`; buckets: {}; bucket reasons: {}; readiness reasons: {}",
        projection.readiness_state,
        render_backtick_list(&projection.buckets),
        render_backtick_list(&bucket_reasons),
        projection.readiness_reasons.join("; ")
    )
}

fn render_backtick_list(values: &[String]) -> String {
    if values.is_empty() {
        return "`none`".to_string();
    }
    values
        .iter()
        .map(|value| format!("`{value}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

// Only whole headings delimit generated sections. A sample in a different
// section or in a second copy of the table cannot stand in for a missing row.
fn pr_summary_sections<'a>(text: &'a str, path: &Path) -> Result<(&'a str, &'a str), String> {
    let mut table = None;
    let mut witness = None;
    let mut rest = text;
    for line in text.split_inclusive('\n') {
        let section = rest;
        rest = &rest[line.len()..];
        let heading = line.trim();
        let slot = match heading {
            "## Card table" => &mut table,
            "## Witness plan" => &mut witness,
            _ => continue,
        };
        if slot.is_some() {
            return Err(format!("{} repeats `{heading}`", path.display()));
        }
        let len = rest
            .split_inclusive('\n')
            .take_while(|row| !row.trim_start().starts_with("## "))
            .map(str::len)
            .sum::<usize>();
        if heading == "## Witness plan"
            && rest[len..].lines().next().map(str::trim) != Some("## Trust boundary")
        {
            return Err(format!(
                "{} must place `## Trust boundary` after `## Witness plan`",
                path.display()
            ));
        }
        *slot = Some(&section[..line.len() + len]);
    }
    // A saved zero-card packet may omit either section.
    Ok((table.unwrap_or_default(), witness.unwrap_or_default()))
}

// Count only rows belonging to the generated table. A detached row after a
// blank line can contain the right text without rendering as a table at all.
struct PrCardTable<'a> {
    rows: Vec<&'a str>,
    has_state_column: bool,
}

fn pr_card_table<'a>(
    section: &'a str,
    path: &Path,
    has_cards: bool,
) -> Result<PrCardTable<'a>, String> {
    const HEADER: &str = "| ID | Class | Proof path | Location | Operation family | Operation | Missing evidence | Route | Next action |";
    let mut lines = section
        .lines()
        .skip(1)
        .map(str::trim_end)
        .skip_while(|line| line.is_empty());
    let invalid = || {
        format!(
            "{} must have a contiguous card table with a matching header and delimiter",
            path.display()
        )
    };
    let Some(header) = lines.next() else {
        if has_cards {
            return Err(invalid());
        }
        return Ok(PrCardTable {
            rows: Vec::new(),
            has_state_column: false,
        });
    };
    let (has_state_column, delimiter) = match header.strip_prefix(HEADER) {
        Some("") => (false, "|---|---|---|---|---|---|---|---|---|"),
        Some(" Confirmation state |") => (true, "|---|---|---|---|---|---|---|---|---|---|"),
        _ => return Err(invalid()),
    };
    if lines.next() != Some(delimiter) {
        return Err(invalid());
    }
    let mut rows = Vec::new();
    for row in lines.by_ref().take_while(|line| !line.is_empty()) {
        if !row.contains('|') || row.starts_with([' ', '\t']) {
            return Err(invalid());
        }
        rows.push(row);
    }
    if lines.any(|line| !line.is_empty()) {
        return Err(invalid());
    }
    Ok(PrCardTable {
        rows,
        has_state_column,
    })
}

fn owner_row(line: &str) -> bool {
    line.strip_prefix('|')
        .unwrap_or(line)
        .trim_start()
        .starts_with("(grouped)")
}

// An alternative Markdown list marker must not hide an extra projection.
fn list_item(line: &str) -> Option<&str> {
    let line = line.trim();
    let rest = line.strip_prefix(['-', '*', '+']).or_else(|| {
        let after = line.trim_start_matches(|ch: char| ch.is_ascii_digit());
        (after.len() < line.len())
            .then_some(after)?
            .strip_prefix(['.', ')'])
    })?;
    rest.strip_prefix(char::is_whitespace).map(str::trim_start)
}

fn check_witness_entries(text: &str, path: &Path) -> Result<(), String> {
    let mut inside_entry = false;
    for line in text.lines() {
        let Some(item) = list_item(line) else {
            continue;
        };
        if line.starts_with("- ") && (item.starts_with("(grouped)") || item.starts_with('`')) {
            inside_entry = true;
        } else if !inside_entry
            || item.starts_with("(grouped)")
            || (item.starts_with('`') && item.contains("` hypothesis:"))
        {
            return Err(format!(
                "{} has an unexpected PR witness entry: {line}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn require_summary_confirmation(
    text: &str,
    card: &CardProjection,
    path: &Path,
    section: &str,
) -> Result<(), String> {
    let states = text
        .lines()
        .filter_map(list_item)
        .filter_map(|item| item.strip_prefix("Confirmation state:").map(str::trim));
    if !states.eq(card.confirmation_label.as_deref()) {
        return Err(format!(
            "{} {section} for `{}` has a missing or conflicting confirmation state",
            path.display(),
            card.id
        ));
    }
    Ok(())
}

fn pr_confirmation_label(card: &serde_json::Value) -> Result<Option<String>, String> {
    // Legacy packets have neither the canonical field nor the Markdown column.
    let Some(value) = card.pointer("/confirmation_cue/confirmation_state") else {
        return Ok(None);
    };
    let state = value
        .as_str()
        .ok_or("cards.json confirmation_state must be a string")?;
    require_allowed_value(state, CONFIRMATION_STATES, "cards.json confirmation_state")?;
    Ok(Some(if state == "not_reproduced" {
        format!("`{state}` (single run; not a safety claim)")
    } else {
        format!("`{state}`")
    }))
}

fn require_pr_summary_owner_group(
    table: &PrCardTable<'_>,
    witness: &str,
    path: &Path,
    owners: &[&CardProjection],
) -> Result<(), String> {
    let count = owners.len();
    check_witness_entries(witness, path)?;
    let rows = table.rows.iter().copied().filter(|row| owner_row(row));
    let mut entries = witness
        .split("\n- ")
        .filter(|entry| entry.starts_with("(grouped)"))
        .map(str::trim_end);
    if count == 0 {
        if rows.count() != 0 || entries.count() != 0 {
            return Err(format!(
                "{} has an unexpected owner-contract group",
                path.display()
            ));
        }
        return Ok(());
    }
    let mut locations = owners
        .iter()
        .take(3)
        .map(|card| format!("{}:{}", card.path, card.line))
        .collect::<Vec<_>>()
        .join(", ");
    if count > 3 {
        locations.push_str(&format!(" and {} more", count - 3));
    }
    let families = owners
        .iter()
        .map(|card| card.operation_family.as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(", ");
    let plural = if count == 1 { "" } else { "s" };
    let description = format!(
        "{count} owner-contract obligation{plural} across {count} unsafe declaration site{plural} — see `cards.json` for full list"
    );
    let row = format!(
        "| (grouped) | owner_contract | — | {} | `{families}` | {description} | — | — | — | — |",
        markdown_table_cell(&locations)
    );
    let entry = format!(
        "(grouped) {description}\n  - Route: `human-deep-review` — add a `# Safety` section naming caller obligations for each site."
    );
    // Whitespace on the heading line must not change the group. Compare
    // each line separately and still require a single complete entry.
    let matching_entry = entries
        .next()
        .is_some_and(|actual| actual.lines().map(str::trim_end).eq(entry.lines()))
        && entries.next().is_none();
    if !table.has_state_column || !rows.eq([row.as_str()]) || !matching_entry {
        return Err(format!(
            "{} must have one matching owner-contract group in both the card table and witness plan for {count} obligations",
            path.display()
        ));
    }
    Ok(())
}

fn require_pr_summary_card_table_projection(
    table: &PrCardTable<'_>,
    path: &Path,
    card_projections: &[&CardProjection],
) -> Result<(), String> {
    let rows = table
        .rows
        .iter()
        .copied()
        .filter(|row| !owner_row(row))
        .collect::<Vec<_>>();
    for card in card_projections {
        let card_id = &card.id;
        let mut expected = format!(
            "| `{}` | `{}` | `{}` | {} | `{}` | `{}` | {} | `{}` | {} |",
            markdown_table_cell(card_id),
            card.class_name,
            card.proof_path,
            markdown_table_cell(&format!("{}:{}", card.path, card.line)),
            card.operation_family,
            markdown_table_cell(&card.operation),
            markdown_table_cell(&expected_missing_summary(card)),
            card.witness_routes
                .first()
                .map_or("human", |route| route.kind.as_str()),
            markdown_table_cell(&card.next_action)
        );
        if let Some(label) = &card.confirmation_label {
            expected.push_str(&format!(" {label} |"));
        }
        if card.confirmation_label.is_some() != table.has_state_column
            || !rows.contains(&expected.as_str())
        {
            return Err(format!(
                "{} card table row for `{card_id}` must include `{expected}`",
                path.display()
            ));
        }
    }
    if rows.len() != card_projections.len() {
        return Err(format!("{} has extra card table rows", path.display()));
    }
    Ok(())
}

fn markdown_table_cell(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "\\|")
}

fn require_pr_summary_witness_plan_projection(
    text: &str,
    path: &Path,
    card_projections: &[&CardProjection],
) -> Result<(), String> {
    let entries = text
        .split("\n- ")
        .skip(1)
        .filter(|entry| !entry.starts_with("(grouped)"))
        .collect::<Vec<_>>();
    for card in card_projections {
        let card_id = &card.id;
        let expected = format!(
            "`{card_id}` hypothesis: static `{}` ReviewCard",
            card.class_name
        );
        let section = entries.iter().find(|entry| entry.starts_with(&expected))
            .ok_or_else(|| format!(
                "{} pr-summary witness plan for `{card_id}` hypothesis must include `{expected}`",
                path.display()
            ))?;
        require_summary_confirmation(section, card, path, "pr-summary witness plan")?;
        require_pr_summary_witness_line(
            section,
            path,
            card_id,
            "confirmation step",
            &expected_confirmation_step_fragment(card),
        )?;
        let expected_build_this_first = format!(
            "  - Build/run this first: {}",
            expected_comment_build_this_first(card).summary
        );
        require_pr_summary_witness_line(
            section,
            path,
            card_id,
            "build/run-this-first",
            &expected_build_this_first,
        )?;
        require_pr_summary_witness_minimal_repro(section, path, card_id, card)?;
        let expected_route = card.witness_routes.first().map_or_else(
            || "no witness route was selected; route this to human review.".to_string(),
            |route| format!("`{}` because {}", route.kind, route.reason),
        );
        if !section
            .lines()
            .filter_map(list_item)
            .filter_map(|item| item.strip_prefix("Route:").map(str::trim))
            .eq([expected_route.trim()])
        {
            return Err(format!(
                "{} pr-summary witness plan for `{card_id}` must include exactly one matching route: `{expected_route}`",
                path.display()
            ));
        }
        if let Some(route) = card.witness_routes.first() {
            if let Some(command) = &route.command {
                let expected = format!("```bash\n{command}\n```");
                require_pr_summary_witness_line(
                    section,
                    path,
                    card_id,
                    "primary route command",
                    &expected,
                )?;
            } else {
                require_pr_summary_witness_line(
                    section,
                    path,
                    card_id,
                    "manual route limit",
                    "  - No automatic command is available; route this to human review.",
                )?;
            }
        }
    }
    if entries.len() != card_projections.len() {
        return Err(format!(
            "{} has extra individual PR witness entries",
            path.display()
        ));
    }
    Ok(())
}

fn require_pr_summary_witness_minimal_repro(
    section: &str,
    path: &Path,
    card_id: &str,
    card: &CardProjection,
) -> Result<(), String> {
    let expected = expected_comment_minimal_repro(card);
    require_pr_summary_witness_line(
        section,
        path,
        card_id,
        "minimal repro cue heading",
        "  - Minimal repro cue:",
    )?;
    for step in &expected.steps {
        require_pr_summary_witness_line(section, path, card_id, "minimal repro step", step)?;
    }
    require_pr_summary_witness_line(
        section,
        path,
        card_id,
        "minimal repro limitation",
        expected.limitation,
    )
}

fn require_pr_summary_witness_line(
    section: &str,
    path: &Path,
    card_id: &str,
    field: &str,
    expected: &str,
) -> Result<(), String> {
    if section.contains(expected) {
        Ok(())
    } else {
        Err(format!(
            "{} pr-summary witness plan for `{card_id}` {field} must include `{expected}`",
            path.display()
        ))
    }
}

fn check_lsp_artifact(dir: &Path, summary: &AdvisoryArtifactSummary) -> Result<(), String> {
    let path = dir.join("lsp.json");
    let lsp = super::parse_json_file(&path)?;
    reject_manual_candidate_markers(&lsp, "lsp.json")?;
    let card_projections = &summary.card_projections;
    let card_ids = card_projections.keys().cloned().collect::<BTreeSet<_>>();
    let schema_version = super::require_non_empty_json_str(&lsp, "schema_version", "lsp.json")?;
    if schema_version != "0.2" {
        return Err(format!(
            "lsp.json key `schema_version` is `{schema_version}`, expected `0.2`"
        ));
    }
    super::require_json_str(&lsp, "tool", "unsafe-review", "lsp.json")?;
    super::require_json_str(&lsp, "mode", "read_only_projection", "lsp.json")?;
    super::require_json_str(&lsp, "policy", "advisory", "lsp.json")?;
    super::require_json_str(&lsp, "scope", &summary.scope, "lsp.json")?;
    super::require_json_array(&lsp, "diagnostics", "lsp.json")?;
    super::require_json_array(&lsp, "hovers", "lsp.json")?;
    super::require_json_array(&lsp, "code_actions", "lsp.json")?;
    let boundary = lsp
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "lsp.json is missing trust_boundary".to_string())?;
    super::require_boundary_text(boundary, "lsp.json")?;
    require_lsp_status_projection(&lsp, summary)?;

    let mut diagnostic_card_ids = BTreeSet::new();
    for diagnostic in super::json_array_at(&lsp, "/diagnostics", "lsp.json")? {
        let Some(card_id) = diagnostic
            .get("card_id")
            .and_then(serde_json::Value::as_str)
        else {
            return Err("lsp.json diagnostic is missing card_id".to_string());
        };
        if !card_ids.contains(card_id) {
            return Err(format!(
                "lsp.json diagnostic references unknown card id `{card_id}`"
            ));
        }
        if !diagnostic_card_ids.insert(card_id.to_string()) {
            return Err(format!("lsp.json diagnostics repeat card id `{card_id}`"));
        }
        let Some(card_projection) = card_projections.get(card_id) else {
            return Err(format!(
                "lsp.json diagnostic references unknown card id `{card_id}`"
            ));
        };
        super::require_non_empty_json_str(diagnostic, "path", "lsp.json diagnostic")?;
        check_lsp_range(diagnostic, "lsp.json diagnostic")?;
        check_lsp_projection_location(
            diagnostic,
            card_projection,
            "lsp.json diagnostic",
            "/range/start/line",
        )?;
        require_lsp_diagnostic_card_projection(diagnostic, card_projection)?;
        require_lsp_diagnostic_severity(diagnostic, card_projection)?;
        super::json_array_at(
            diagnostic,
            "/required_safety_conditions",
            "lsp.json diagnostic",
        )?;
        super::json_array_at(diagnostic, "/obligation_evidence", "lsp.json diagnostic")?;
        check_lsp_diagnostic_evidence(diagnostic, card_projection)?;
        require_projected_string_array(
            diagnostic,
            "missing_evidence",
            &card_projection.missing,
            "lsp.json diagnostic",
        )?;
        check_lsp_diagnostic_witness_commands(diagnostic)?;
        require_projected_string_array(
            diagnostic,
            "verify_commands",
            &card_projection.verify_commands,
            "lsp.json diagnostic",
        )?;
        let boundary = diagnostic
            .get("trust_boundary")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "lsp.json diagnostic is missing trust_boundary".to_string())?;
        super::require_boundary_text(boundary, "lsp.json diagnostic")?;
    }
    for card_id in &card_ids {
        if !diagnostic_card_ids.contains(card_id) {
            return Err(format!("lsp.json diagnostics missing card id `{card_id}`"));
        }
    }

    let mut hover_card_ids = BTreeSet::new();
    for hover in super::json_array_at(&lsp, "/hovers", "lsp.json")? {
        let hover_card_id = require_known_card_id(hover, "lsp.json hover", &card_ids)?;
        if !hover_card_ids.insert(hover_card_id.to_string()) {
            return Err(format!("lsp.json hovers repeat card id `{hover_card_id}`"));
        }
        let Some(card_projection) = card_projections.get(hover_card_id) else {
            return Err(format!(
                "lsp.json hover references unknown card id `{hover_card_id}`"
            ));
        };
        super::require_non_empty_json_str(hover, "path", "lsp.json hover")?;
        super::json_usize_at(hover, "/position/line", "lsp.json hover")?;
        super::json_usize_at(hover, "/position/character", "lsp.json hover")?;
        check_lsp_projection_location(hover, card_projection, "lsp.json hover", "/position/line")?;
        let contents = hover
            .get("contents")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "lsp.json hover is missing contents".to_string())?;
        if !contents.contains(&format!("Card: `{hover_card_id}`")) {
            return Err(format!(
                "lsp.json hover contents must mention card id `{hover_card_id}`"
            ));
        }
        require_text_mentions_only_known_card_ids(contents, &path, &card_ids)?;
        require_lsp_hover_card_projection(contents, card_projection, "lsp.json hover")?;
        require_lsp_hover_hazard_projection(contents, card_projection, "lsp.json hover")?;
        super::require_text_contains(contents, "Trust boundary", &path)?;
        let boundary = hover
            .get("trust_boundary")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "lsp.json hover is missing trust_boundary".to_string())?;
        super::require_boundary_text(boundary, "lsp.json hover")?;
    }
    for card_id in &card_ids {
        if !hover_card_ids.contains(card_id) {
            return Err(format!("lsp.json hovers missing card id `{card_id}`"));
        }
    }

    let analysis = lsp
        .get("analysis")
        .filter(|value| value.is_object())
        .ok_or_else(|| "lsp.json is missing analysis identity".to_string())?;
    super::require_non_empty_json_str(analysis, "analysis_id", "lsp.json analysis")?;
    super::json_usize_at(analysis, "/generation", "lsp.json analysis")?;
    super::require_non_empty_json_str(analysis, "tool_version", "lsp.json analysis")?;
    super::require_json_str(analysis, "scope", &summary.scope, "lsp.json analysis")?;
    super::require_json_str(analysis, "state", "current", "lsp.json analysis")?;
    let mut code_action_ids = BTreeSet::new();
    for action in super::json_array_at(&lsp, "/code_actions", "lsp.json")? {
        let action_id =
            super::require_non_empty_json_str(action, "action_id", "lsp.json code_action")?;
        let diagnostic = action
            .get("diagnostic")
            .ok_or_else(|| "lsp.json code_action is missing diagnostic".to_string())?;
        let action_card_id =
            require_known_card_id(diagnostic, "lsp.json code_action diagnostic", &card_ids)?;
        super::require_non_empty_json_str(diagnostic, "path", "lsp.json code_action diagnostic")?;
        check_lsp_range(diagnostic, "lsp.json code_action diagnostic")?;
        let title = super::require_non_empty_json_str(action, "title", "lsp.json code_action")?;
        let kind = super::require_non_empty_json_str(action, "kind", "lsp.json code_action")?;
        let command_object = action
            .get("command")
            .filter(|value| value.is_object())
            .ok_or_else(|| "lsp.json code_action command must be an object".to_string())?;
        let command = super::require_non_empty_json_str(
            command_object,
            "command",
            "lsp.json code_action command",
        )?;
        let arguments = command_object
            .get("arguments")
            .filter(|value| value.is_object())
            .ok_or_else(|| {
                "lsp.json code_action command arguments must be an object".to_string()
            })?;
        let Some(card_projection) = card_projections.get(action_card_id) else {
            return Err(format!(
                "lsp.json code_action references unknown card id `{action_card_id}`"
            ));
        };
        check_lsp_projection_location(
            diagnostic,
            card_projection,
            "lsp.json code_action diagnostic",
            "/range/start/line",
        )?;
        let saved_diagnostic = super::json_array_at(&lsp, "/diagnostics", "lsp.json")?
            .iter()
            .find(|candidate| candidate.get("card_id").and_then(serde_json::Value::as_str) == Some(action_card_id))
            .ok_or_else(|| format!("lsp.json code_action diagnostic has no saved diagnostic for card id `{action_card_id}`"))?;
        if diagnostic.get("path") != saved_diagnostic.get("path")
            || diagnostic.get("range") != saved_diagnostic.get("range")
        {
            return Err(format!(
                "lsp.json code_action diagnostic must exactly match the saved diagnostic for card id `{action_card_id}`"
            ));
        }
        let action_key = (action_card_id.to_string(), action_id.to_string());
        if !code_action_ids.insert(action_key) {
            return Err(format!(
                "lsp.json code_actions repeat action_id `{action_id}` for card id `{action_card_id}`"
            ));
        }
        reject_lsp_code_action_edit_fields(action, "lsp.json code_action")?;
        if action
            .get("trust_boundary")
            .and_then(serde_json::Value::as_str)
            != Some(boundary)
        {
            return Err(
                "lsp.json code_action trust_boundary must equal the top-level trust_boundary"
                    .to_string(),
            );
        }
        require_lsp_code_action_title(action_id, command, title, arguments)?;
        check_lsp_code_action_payload(
            action,
            action_id,
            action_card_id,
            command,
            kind,
            card_projection,
            &card_ids,
            arguments,
            analysis,
        )?;
    }
    for card_id in &card_ids {
        for action_id in [
            "agent-packet",
            "witness-route",
            "witness-command",
            "related-test",
        ] {
            if !code_action_ids.contains(&(card_id.to_string(), action_id.to_string())) {
                return Err(format!(
                    "lsp.json code_actions missing action_id `{action_id}` for card id `{card_id}`"
                ));
            }
        }
    }
    Ok(())
}

fn require_lsp_status_projection(
    lsp: &serde_json::Value,
    summary: &AdvisoryArtifactSummary,
) -> Result<(), String> {
    let status = lsp
        .get("status")
        .ok_or_else(|| "lsp.json is missing status".to_string())?;
    let status_boundary = status
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "lsp.json is missing /status/trust_boundary".to_string())?;
    super::require_boundary_text(status_boundary, "lsp.json status")?;

    let expected_state = expected_lsp_status_state(summary);
    let actual_state = super::require_non_empty_json_str(status, "state", "lsp.json status")?;
    require_expected_value(actual_state, expected_state, "lsp.json status state")?;

    require_lsp_status_count(
        status,
        "cards",
        summary.card_count,
        "cards.json summary.cards",
    )?;
    require_lsp_status_count(
        status,
        "open_actionable_gaps",
        summary.open_actionable_gaps,
        "cards.json summary.open_actionable_gaps",
    )?;
    require_lsp_status_count(
        status,
        "high_priority_cards",
        summary.high_priority_cards,
        "cards.json ReviewCard priority",
    )?;

    let expected_message = expected_lsp_status_message(summary, expected_state);
    let actual_message = super::require_non_empty_json_str(status, "message", "lsp.json status")?;
    require_expected_value(actual_message, &expected_message, "lsp.json status message")
}

fn expected_lsp_status_state(summary: &AdvisoryArtifactSummary) -> &'static str {
    if summary.card_count == 0 {
        "quiet"
    } else if summary.open_actionable_gaps > 0 {
        "actionable"
    } else {
        "informational"
    }
}

fn expected_lsp_status_message(summary: &AdvisoryArtifactSummary, state: &str) -> String {
    match state {
        "quiet" => "No unsafe-review cards for this scope".to_string(),
        _ => format!(
            "{} unsafe-review card(s), {} open actionable gap(s)",
            summary.card_count, summary.open_actionable_gaps
        ),
    }
}

fn require_lsp_status_count(
    status: &serde_json::Value,
    field: &str,
    expected: usize,
    source: &str,
) -> Result<(), String> {
    let actual = super::json_usize_at(status, &format!("/{field}"), "lsp.json status")?;
    if actual == expected {
        Ok(())
    } else {
        Err(format!(
            "lsp.json status {field} must project {source} `{expected}`; got `{actual}`"
        ))
    }
}

fn require_lsp_code_action_title(
    action_id: &str,
    command: &str,
    title: &str,
    arguments: &serde_json::Value,
) -> Result<(), String> {
    let expected = match action_id {
        "agent-packet" => None,
        "witness-route" => Some("Explain unsafe-review witness route".to_string()),
        "witness-command" => Some("Copy witness command (does not run)".to_string()),
        "related-test" => Some(
            arguments
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map_or_else(
                    || "Open related test".to_string(),
                    |name| format!("Open related test `{name}`"),
                ),
        ),
        _ => {
            return Err(format!(
                "lsp.json code_action action_id `{action_id}` is not verifier-known"
            ));
        }
    };
    if action_id == "agent-packet" {
        if title == "Copy bounded unsafe-review agent packet"
            || title == "Copy bounded unsafe-review review context (human review required)"
        {
            return Ok(());
        }
        return Err(format!(
            "lsp.json code_action `{command}` has invalid agent packet title `{title}`"
        ));
    }
    let Some(expected) = expected else {
        return Err(format!(
            "lsp.json code_action `{command}` has no verifier-known title contract"
        ));
    };
    if title == expected {
        Ok(())
    } else {
        Err(format!(
            "lsp.json code_action `{command}` title must be `{expected}`; got `{title}`"
        ))
    }
}

fn reject_lsp_code_action_edit_fields(
    value: &serde_json::Value,
    context: &str,
) -> Result<(), String> {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map {
                if matches!(key.as_str(), "edit" | "workspace_edit" | "workspaceEdit") {
                    return Err(format!(
                        "{context} must not contain source edit field `{key}`"
                    ));
                }
                reject_lsp_code_action_edit_fields(child, &format!("{context}/{key}"))?;
            }
        }
        serde_json::Value::Array(items) => {
            for (idx, child) in items.iter().enumerate() {
                reject_lsp_code_action_edit_fields(child, &format!("{context}[{idx}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_lsp_range(value: &serde_json::Value, context: &str) -> Result<(), String> {
    let start_line = super::json_usize_at(value, "/range/start/line", context)?;
    let start_character = super::json_usize_at(value, "/range/start/character", context)?;
    let end_line = super::json_usize_at(value, "/range/end/line", context)?;
    let end_character = super::json_usize_at(value, "/range/end/character", context)?;

    if end_line < start_line || (end_line == start_line && end_character < start_character) {
        return Err(format!("{context} range end must not precede start"));
    }

    Ok(())
}

fn check_lsp_projection_location(
    value: &serde_json::Value,
    card: &CardProjection,
    context: &str,
    line_pointer: &str,
) -> Result<(), String> {
    let path = super::require_non_empty_json_str(value, "path", context)?;
    require_expected_value(path, &card.path, &format!("{context} path"))?;

    let zero_based_line = super::json_usize_at(value, line_pointer, context)?;
    let one_based_line = zero_based_line + 1;
    if one_based_line as u64 != card.line {
        return Err(format!(
            "{context} line must point at ReviewCard site line {}; got {}",
            card.line, one_based_line
        ));
    }

    Ok(())
}

fn require_lsp_diagnostic_card_projection(
    diagnostic: &serde_json::Value,
    card: &CardProjection,
) -> Result<(), String> {
    require_projected_str(diagnostic, "code", &card.class_name, "lsp.json diagnostic")?;
    require_projected_str(
        diagnostic,
        "proof_path",
        &card.proof_path,
        "lsp.json diagnostic",
    )?;
    require_projected_str(
        diagnostic,
        "operation",
        &card.operation,
        "lsp.json diagnostic",
    )?;
    require_projected_str(
        diagnostic,
        "operation_family",
        &card.operation_family,
        "lsp.json diagnostic",
    )?;
    require_projected_str(
        diagnostic,
        "next_action",
        &card.next_action,
        "lsp.json diagnostic",
    )?;
    require_projected_string_array(diagnostic, "hazards", &card.hazards, "lsp.json diagnostic")?;
    require_lsp_diagnostic_coverage_projection(diagnostic, card)
}

fn require_lsp_diagnostic_severity(
    diagnostic: &serde_json::Value,
    card: &CardProjection,
) -> Result<(), String> {
    let actual = super::json_usize_at(diagnostic, "/severity", "lsp.json diagnostic")?;
    let review_class = review_class_from_name(&card.class_name, "lsp.json diagnostic")?;
    let expected = review_class.lsp_severity();
    if actual == expected {
        return Ok(());
    }
    Err(format!(
        "lsp.json diagnostic severity must project ReviewClass `{}` value `{expected}`; got `{actual}`",
        card.class_name
    ))
}

fn require_lsp_diagnostic_coverage_projection(
    diagnostic: &serde_json::Value,
    card: &CardProjection,
) -> Result<(), String> {
    let coverage = diagnostic
        .get("coverage")
        .ok_or_else(|| "lsp.json diagnostic is missing coverage".to_string())?;
    if !coverage.is_object() {
        return Err("lsp.json diagnostic coverage must be an object".to_string());
    }
    for (field, expected) in [
        ("contract_coverage", card.contract_coverage.as_str()),
        ("guard_coverage", card.guard_coverage.as_str()),
        ("test_reach_coverage", card.test_reach_coverage.as_str()),
        (
            "witness_receipt_coverage",
            card.witness_receipt_coverage.as_str(),
        ),
        ("manual_context", card.manual_context.as_str()),
        ("baseline_state", card.baseline_state.as_str()),
        ("outcome_movement", card.outcome_movement.as_str()),
        ("comment_plan_status", card.comment_plan_status.as_str()),
        ("agent_lsp_readiness", card.agent_lsp_readiness.as_str()),
    ] {
        require_projected_str(coverage, field, expected, "lsp.json diagnostic coverage")?;
    }
    Ok(())
}

fn check_lsp_diagnostic_evidence(
    diagnostic: &serde_json::Value,
    card: &CardProjection,
) -> Result<(), String> {
    let conditions = super::json_array_at(
        diagnostic,
        "/required_safety_conditions",
        "lsp.json diagnostic",
    )?;
    for condition in conditions {
        super::require_non_empty_json_str(condition, "key", "lsp.json diagnostic condition")?;
        super::require_non_empty_json_str(
            condition,
            "description",
            "lsp.json diagnostic condition",
        )?;
    }
    require_projected_json_array(
        conditions,
        &card.required_safety_conditions,
        "lsp.json diagnostic required_safety_conditions",
    )?;

    let evidence_summary = diagnostic
        .get("evidence_summary")
        .ok_or_else(|| "lsp.json diagnostic is missing evidence_summary".to_string())?;
    for key in ["contract", "discharge", "witness"] {
        let Some(evidence) = evidence_summary.get(key) else {
            return Err(format!(
                "lsp.json diagnostic evidence_summary is missing {key}"
            ));
        };
        if !evidence
            .get("present")
            .is_some_and(serde_json::Value::is_boolean)
        {
            return Err(format!(
                "lsp.json diagnostic evidence_summary.{key} is missing boolean present"
            ));
        }
        super::require_non_empty_json_str(
            evidence,
            "state",
            &format!("lsp.json diagnostic evidence_summary.{key}"),
        )?;
        super::require_non_empty_json_str(
            evidence,
            "summary",
            &format!("lsp.json diagnostic evidence_summary.{key}"),
        )?;
    }
    let Some(reach) = evidence_summary.get("reach") else {
        return Err("lsp.json diagnostic evidence_summary is missing reach".to_string());
    };
    super::require_non_empty_json_str(
        reach,
        "state",
        "lsp.json diagnostic evidence_summary.reach",
    )?;
    super::require_non_empty_json_str(
        reach,
        "summary",
        "lsp.json diagnostic evidence_summary.reach",
    )?;
    let reach_limitation = super::require_non_empty_json_str(
        evidence_summary,
        "reach_limitation",
        "lsp.json diagnostic evidence_summary",
    )?;
    if !super::text_contains_ignore_ascii_case(reach_limitation, "not proof") {
        return Err(
            "lsp.json diagnostic evidence_summary.reach_limitation must say reach evidence is not proof"
                .to_string(),
        );
    }
    require_lsp_evidence_summary_projection(evidence_summary, card)?;

    let obligation_evidence =
        super::json_array_at(diagnostic, "/obligation_evidence", "lsp.json diagnostic")?;
    for (idx, evidence) in obligation_evidence.iter().enumerate() {
        check_obligation_evidence_projection_shape(
            evidence,
            &format!("lsp.json diagnostic obligation_evidence[{idx}]"),
        )?;
    }
    require_projected_json_array(
        obligation_evidence,
        &card.obligation_evidence,
        "lsp.json diagnostic obligation_evidence",
    )?;

    Ok(())
}

fn require_lsp_evidence_summary_projection(
    evidence_summary: &serde_json::Value,
    card: &CardProjection,
) -> Result<(), String> {
    for (field, expected) in [
        ("contract", card.contract.as_deref()),
        ("discharge", card.discharge.as_deref()),
        ("reach", card.reach.as_deref()),
        ("witness", card.witness.as_deref()),
    ] {
        let Some(expected) = expected else {
            continue;
        };
        let Some(evidence) = evidence_summary.get(field) else {
            return Err(format!(
                "lsp.json diagnostic evidence_summary is missing {field}"
            ));
        };
        let actual = super::require_non_empty_json_str(
            evidence,
            "summary",
            &format!("lsp.json diagnostic evidence_summary.{field}"),
        )?;
        if actual != expected {
            return Err(format!(
                "lsp.json diagnostic evidence_summary.{field}.summary must project cards.json value `{expected}`; got `{actual}`"
            ));
        }
    }
    Ok(())
}

fn required_safety_condition_projection(
    evidence: &serde_json::Value,
    context: &str,
) -> Result<serde_json::Value, String> {
    let key = super::require_non_empty_json_str(evidence, "key", context)?;
    let description = super::require_non_empty_json_str(evidence, "description", context)?;
    Ok(serde_json::json!({
        "key": key,
        "description": description,
    }))
}

fn check_obligation_evidence_projection_shape(
    evidence: &serde_json::Value,
    context: &str,
) -> Result<(), String> {
    super::require_non_empty_json_str(evidence, "key", context)?;
    super::require_non_empty_json_str(evidence, "description", context)?;
    for key in ["contract", "discharge", "reach", "witness"] {
        let Some(state) = evidence.get(key) else {
            return Err(format!("{context} is missing {key}"));
        };
        if !state
            .get("present")
            .is_some_and(serde_json::Value::is_boolean)
        {
            return Err(format!("{context}.{key} is missing boolean present"));
        }
        super::require_non_empty_json_str(state, "state", &format!("{context}.{key}"))?;
        super::require_non_empty_json_str(state, "summary", &format!("{context}.{key}"))?;
    }
    Ok(())
}

fn require_projected_json_array(
    actual: &[serde_json::Value],
    expected: &[serde_json::Value],
    context: &str,
) -> Result<(), String> {
    if actual.len() != expected.len() {
        return Err(format!(
            "{context} must project {} cards.json value(s); got {}",
            expected.len(),
            actual.len()
        ));
    }
    for (idx, (actual, expected)) in actual.iter().zip(expected.iter()).enumerate() {
        if actual != expected {
            return Err(format!(
                "{context}[{idx}] must project cards.json value `{expected}`; got `{actual}`"
            ));
        }
    }
    Ok(())
}

fn check_lsp_diagnostic_witness_commands(diagnostic: &serde_json::Value) -> Result<(), String> {
    let mut route_commands = BTreeSet::new();
    for (idx, route) in super::json_array_at(diagnostic, "/witness_routes", "lsp.json diagnostic")?
        .iter()
        .enumerate()
    {
        super::require_non_empty_json_str(
            route,
            "kind",
            &format!("lsp.json diagnostic witness_routes[{idx}]"),
        )?;
        super::require_non_empty_json_str(
            route,
            "reason",
            &format!("lsp.json diagnostic witness_routes[{idx}]"),
        )?;
        let Some(required) = route.get("required").and_then(serde_json::Value::as_bool) else {
            return Err(format!(
                "lsp.json diagnostic witness_routes[{idx}] required must be a boolean"
            ));
        };
        if required {
            return Err(format!(
                "lsp.json diagnostic witness_routes[{idx}] required must remain false; unsafe-review routes witnesses but does not require execution by default"
            ));
        }
        if let Some(command) = route.get("command")
            && !command.is_null()
        {
            let Some(command) = command.as_str() else {
                return Err(format!(
                    "lsp.json diagnostic witness_routes[{idx}] command must be null or a string"
                ));
            };
            if command.trim().is_empty() {
                return Err(format!(
                    "lsp.json diagnostic witness_routes[{idx}] command must not be empty"
                ));
            }
            route_commands.insert(command.to_string());
        }
    }

    let mut verify_commands = BTreeSet::new();
    for (idx, command) in
        super::json_array_at(diagnostic, "/verify_commands", "lsp.json diagnostic")?
            .iter()
            .enumerate()
    {
        let Some(command) = command.as_str() else {
            return Err(format!(
                "lsp.json diagnostic verify_commands[{idx}] must be a string"
            ));
        };
        if command.trim().is_empty() {
            return Err(format!(
                "lsp.json diagnostic verify_commands[{idx}] must not be empty"
            ));
        }
        if !verify_commands.insert(command.to_string()) {
            return Err(format!(
                "lsp.json diagnostic verify_commands[{idx}] repeats command `{command}`"
            ));
        }
        if !route_commands.contains(command) {
            return Err(format!(
                "lsp.json diagnostic verify_commands[{idx}] `{command}` must be backed by a witness route command"
            ));
        }
    }
    for command in route_commands {
        if !verify_commands.contains(&command) {
            return Err(format!(
                "lsp.json diagnostic witness route command `{command}` must appear in verify_commands"
            ));
        }
    }

    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "the verifier keeps each independently checked canonical relationship explicit"
)]
fn check_lsp_code_action_payload(
    action: &serde_json::Value,
    action_id: &str,
    action_card_id: &str,
    command: &str,
    kind: &str,
    card_projection: &CardProjection,
    card_ids: &BTreeSet<String>,
    arguments: &serde_json::Value,
    analysis: &serde_json::Value,
) -> Result<(), String> {
    let Some(payload) = action.get("payload") else {
        return Err("lsp.json code_action is missing payload".to_string());
    };
    if !payload.is_object() {
        return Err("lsp.json code_action payload must be an object".to_string());
    }
    let payload_card_id = require_known_card_id(payload, "lsp.json code_action payload", card_ids)?;
    if payload_card_id != action_card_id {
        return Err(format!(
            "lsp.json code_action payload card_id `{payload_card_id}` does not match action card_id `{action_card_id}`"
        ));
    }
    require_expected_value(
        super::require_non_empty_json_str(payload, "action_id", "lsp.json code_action payload")?,
        action_id,
        "lsp.json code_action payload action_id",
    )?;
    if payload.get("analysis") != Some(analysis) || arguments.get("analysis") != Some(analysis) {
        return Err("lsp.json code_action payload and command arguments must preserve the top-level analysis identity".to_string());
    }
    require_expected_value(
        super::require_non_empty_json_str(arguments, "card_id", "lsp.json code_action arguments")?,
        action_card_id,
        "lsp.json code_action arguments card_id",
    )?;
    if action_id != "related-test"
        && ["file", "line", "name", "command"]
            .iter()
            .any(|field| arguments.get(*field).is_some())
    {
        return Err(format!(
            "lsp.json code_action `{action_id}` must not carry related-test or witness command fields"
        ));
    }
    let readiness = super::require_non_empty_json_str(
        payload,
        "agent_readiness",
        "lsp.json code_action payload",
    )?;
    let expected_readiness = match card_projection.agent_lsp_readiness.as_str() {
        "ready" => "ready_for_agent",
        "needs_human" => "requires_human_review",
        "requires_witness_receipt" => "requires_witness_receipt",
        "unsupported" => "unsupported",
        other => {
            return Err(format!(
                "cards.json has unknown agent_lsp_readiness `{other}`"
            ));
        }
    };
    require_expected_value(
        readiness,
        expected_readiness,
        "lsp.json code_action agent_readiness",
    )?;
    if action_id == "agent-packet" {
        let (expected_packet_kind, expected_packet_title) = if readiness == "ready_for_agent" {
            (
                "quickfix.unsafeReview.agentPacket",
                "Copy bounded unsafe-review agent packet",
            )
        } else {
            (
                "source.unsafeReview.reviewContext",
                "Copy bounded unsafe-review review context (human review required)",
            )
        };
        require_expected_value(kind, expected_packet_kind, "lsp.json agent-packet kind")?;
        require_expected_value(
            super::require_non_empty_json_str(action, "title", "lsp.json code_action")?,
            expected_packet_title,
            "lsp.json agent-packet title",
        )?;
    }
    let (expected_command, expected_kind) = match action_id {
        "agent-packet" => ("unsafe-review.collectAgentPacket", None),
        "witness-route" => (
            "unsafe-review.explainWitnessRoute",
            Some("source.unsafeReview.witnessRoute"),
        ),
        "witness-command" => (
            "unsafe-review.collectWitnessCommand",
            Some("source.unsafeReview.witnessCommand"),
        ),
        "related-test" => {
            if let Some(line) = arguments.get("line") {
                let line = line.as_u64().ok_or_else(|| {
                    "lsp.json code_action related-test line must be an integer".to_string()
                })?;
                if line == 0 {
                    return Err(
                        "lsp.json code_action related-test line must be one-based".to_string()
                    );
                }
            }
            (
                "unsafe-review.openRelatedTest",
                Some("source.unsafeReview.relatedTest"),
            )
        }
        _ => {
            return Err(format!(
                "lsp.json code_action action_id `{action_id}` is not verifier-known"
            ));
        }
    };
    require_expected_value(command, expected_command, "lsp.json code_action command")?;
    if let Some(expected_kind) = expected_kind {
        require_expected_value(kind, expected_kind, "lsp.json code_action kind")?;
    } else if !matches!(
        kind,
        "quickfix.unsafeReview.agentPacket" | "source.unsafeReview.reviewContext"
    ) {
        return Err(format!(
            "lsp.json code_action agent-packet has invalid kind `{kind}`"
        ));
    }
    let applicability = action
        .get("applicability")
        .filter(|value| value.is_object())
        .ok_or_else(|| "lsp.json code_action is missing applicability".to_string())?;
    let applicability_state = super::require_non_empty_json_str(
        applicability,
        "state",
        "lsp.json code_action applicability",
    )?;
    if !matches!(applicability_state, "available" | "disabled") {
        return Err(format!(
            "lsp.json code_action applicability state `{applicability_state}` is invalid"
        ));
    }
    if applicability_state == "disabled" {
        super::require_non_empty_json_str(
            applicability,
            "reason_code",
            "lsp.json code_action applicability",
        )?;
        super::require_non_empty_json_str(
            applicability,
            "reason",
            "lsp.json code_action applicability",
        )?;
    }
    let related_fields_present = arguments
        .get("file")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| !value.is_empty())
        && arguments
            .get("name")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|value| !value.is_empty())
        && arguments
            .get("line")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|value| value > 0);
    let expected_available = match action_id {
        "agent-packet" => true,
        "witness-route" => !card_projection.witness_routes.is_empty(),
        "witness-command" => card_projection
            .witness_routes
            .iter()
            .any(|route| route.command.is_some()),
        "related-test" => related_fields_present,
        other => {
            return Err(format!(
                "lsp.json code_action action_id `{other}` is not verifier-known"
            ));
        }
    };
    if (applicability_state == "available") != expected_available {
        return Err(format!(
            "lsp.json code_action `{action_id}` applicability does not match ReviewCard capabilities"
        ));
    }
    if applicability_state == "disabled" {
        let (expected_reason_code, expected_reason) = match action_id {
            "witness-route" => (
                "no_witness_route",
                "No witness route is available for this card.",
            ),
            "witness-command" => (
                "no_witness_command",
                "No witness command is available for this card.",
            ),
            "related-test" => (
                "no_related_test",
                "No structured related test is available for this card.",
            ),
            "agent-packet" => {
                return Err("lsp.json code_action agent-packet must never be disabled".to_string());
            }
            other => {
                return Err(format!(
                    "lsp.json code_action action_id `{other}` is not verifier-known"
                ));
            }
        };
        super::require_json_str(
            applicability,
            "reason_code",
            expected_reason_code,
            "lsp.json code_action applicability",
        )?;
        super::require_json_str(
            applicability,
            "reason",
            expected_reason,
            "lsp.json code_action applicability",
        )?;
        if action_id == "related-test"
            && ["file", "line", "name"]
                .iter()
                .any(|field| arguments.get(*field).is_some())
        {
            return Err(
                "lsp.json disabled related-test action must not carry target fields".to_string(),
            );
        }
    } else if applicability.get("reason_code").is_some() || applicability.get("reason").is_some() {
        return Err(
            "lsp.json available code_action must not carry disabled reason fields".to_string(),
        );
    }
    if action
        .get("command_only")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return Err("lsp.json code_action command_only must be true".to_string());
    }
    if action
        .get("is_preferred")
        .and_then(serde_json::Value::as_bool)
        != Some(false)
    {
        return Err("lsp.json code_action is_preferred must be false".to_string());
    }
    let boundary = action
        .get("trust_boundary")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "lsp.json code_action is missing trust_boundary".to_string())?;
    super::require_boundary_text(boundary, "lsp.json code_action")?;
    let _ = card_projection;
    Ok(())
}

fn require_known_card_id<'a>(
    value: &'a serde_json::Value,
    context: &str,
    card_ids: &BTreeSet<String>,
) -> Result<&'a str, String> {
    let Some(card_id) = value.get("card_id").and_then(serde_json::Value::as_str) else {
        return Err(format!("{context} is missing card_id"));
    };
    if card_ids.contains(card_id) {
        Ok(card_id)
    } else {
        Err(format!("{context} references unknown card id `{card_id}`"))
    }
}

fn check_advisory_artifact_overclaims(dir: &Path) -> Result<(), String> {
    for name in [
        "review-kit.json",
        "unsafe-review-gate.json",
        "cards.json",
        "pr-summary.md",
        "github-summary.md",
        "cards.sarif",
        "comment-plan.json",
        "witness-plan.md",
        "receipt-audit.md",
        "receipt-audit.json",
        "policy-report.json",
        "policy-report.md",
        "manual-candidates.json",
        "manual-repair-queue.json",
        "tokmd-packets.json",
        "usefulness-telemetry.json",
        "lsp.json",
        "repair-queue.json",
    ] {
        let path = dir.join(name);
        if path.is_file() {
            if is_machine_json_artifact(name) {
                let value = super::parse_json_file(&path)?;
                reject_json_positive_overclaims(&path, &value)?;
            } else {
                super::reject_positive_overclaims(&path, &super::read_to_string(&path)?)?;
            }
        }
    }
    Ok(())
}

fn is_machine_json_artifact(name: &str) -> bool {
    matches!(
        name,
        "review-kit.json"
            | "unsafe-review-gate.json"
            | "cards.json"
            | "cards.sarif"
            | "comment-plan.json"
            | "policy-report.json"
            | "manual-candidates.json"
            | "manual-repair-queue.json"
            | "tokmd-packets.json"
            | "usefulness-telemetry.json"
            | "lsp.json"
            | "repair-queue.json"
            | "receipt-audit.json"
    )
}

fn reject_json_positive_overclaims(path: &Path, value: &serde_json::Value) -> Result<(), String> {
    match value {
        serde_json::Value::String(text) => super::reject_positive_overclaims(path, text),
        serde_json::Value::Array(items) => {
            for item in items {
                reject_json_positive_overclaims(path, item)?;
            }
            Ok(())
        }
        serde_json::Value::Object(entries) => {
            for (key, value) in entries {
                super::reject_positive_overclaims(path, key)?;
                reject_json_positive_overclaims(path, value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn err_text<T>(result: Result<T, String>) -> Result<String, String> {
        match result {
            Ok(_) => Err("expected error".to_string()),
            Err(err) => Ok(err),
        }
    }

    #[test]
    fn usefulness_telemetry_verifier_rejects_not_selected_histogram_drift() -> Result<(), String> {
        let comment_plan = serde_json::json!({
            "not_selected": [{
                "reason_code": "covered_by_specific_operation_card",
                "class": "contract_missing"
            }]
        });
        let histograms = usefulness_not_selected_histograms(&comment_plan)?;
        if histograms
            .reason
            .get("covered_by_specific_operation_card")
            .copied()
            != Some(1)
        {
            return Err("reason histogram did not derive expected not_selected count".to_string());
        }
        if histograms
            .class
            .get("covered_by_specific_operation_card/contract_missing")
            .copied()
            != Some(1)
        {
            return Err("class histogram did not derive expected not_selected count".to_string());
        }

        let telemetry = serde_json::json!({
            "comment_selection": {
                "not_selected_reason_histogram": {
                    "covered_by_specific_operation_card": 1
                },
                "not_selected_class_histogram": {
                    "covered_by_specific_operation_card/guard_missing": 1
                }
            }
        });
        let err = err_text(require_usefulness_histogram(
            &telemetry,
            "/comment_selection/not_selected_class_histogram",
            "usefulness-telemetry.json comment_selection.not_selected_class_histogram",
            &histograms.class,
            "comment-plan.json not_selected[].reason_code/class",
        ))?;
        if !err.contains("not_selected_class_histogram")
            || !err.contains("covered_by_specific_operation_card/contract_missing")
        {
            return Err(format!("expected class histogram drift error; got {err}"));
        }
        Ok(())
    }

    #[test]
    fn lsp_diagnostic_coverage_rejects_cards_json_coverage_drift() -> Result<(), String> {
        let card = minimal_comment_card_projection(
            "card-1",
            "unsafe_operation",
            "owner",
            "raw_pointer_read",
        );
        let diagnostic = serde_json::json!({
            "coverage": {
                "contract_coverage": "missing",
                "guard_coverage": "missing",
                "test_reach_coverage": "missing",
                "witness_receipt_coverage": "present",
                "manual_context": "absent",
                "baseline_state": "new",
                "outcome_movement": "regressed",
                "comment_plan_status": "not_selected",
                "agent_lsp_readiness": "ready"
            }
        });

        let err = err_text(require_lsp_diagnostic_coverage_projection(
            &diagnostic,
            &card,
        ))?;
        if !err.contains("witness_receipt_coverage") || !err.contains("missing") {
            return Err(format!("expected coverage drift error; got {err}"));
        }
        Ok(())
    }

    #[test]
    fn first_pr_witness_plan_accepts_routes_split_across_route_groups() -> Result<(), String> {
        let root = crate::workspace_path("fixtures/ffi_call_sanitizer_route");
        with_bundle_dir("ffi-routes", |bundle| {
            render_first_pr_bundle(&root, Path::new("change.diff"), bundle)?;
            let json = crate::parse_json_file(&bundle.join("cards.json"))?;
            let cards = advisory_card_projections(&json)?;
            let card = cards.values().next().ok_or("expected an FFI card")?;
            let path = bundle.join("witness-plan.md");
            let plan = crate::read_to_string(&path)?;
            if cards.len() != 1
                || !card.witness_routes.iter().map(|r| r.kind.as_str()).eq([
                    "asan",
                    "cargo-careful",
                    "human-deep-review",
                ])
                || plan.matches(&format!("#### `{}`", card.id)).count() != 3
            {
                return Err("expected one FFI card in three route groups".to_string());
            }
            check_first_pr_artifacts(bundle)?;
            write_file(&path, &plan.replace('\n', " \t\r\n"))?;
            check_first_pr_artifacts(bundle)?;

            // The command also appears under Verify in every group. Only its own
            // route entry may satisfy the check, even across repeated headings.
            let command = card
                .witness_routes
                .iter()
                .find(|route| route.kind == "asan")
                .and_then(|route| route.command.as_deref())
                .ok_or("expected an ASan command")?;
            let block = format!("  - Command:\n\n```bash\n{command}\n```");
            let changed =
                plan.replacen(&block, "  - Command:\n\n```bash\ncargo test other\n```", 1);
            if changed == plan {
                return Err("expected the route's own ASan fence".to_string());
            }
            write_file(&path, &changed)?;
            let err = err_text(check_first_pr_artifacts(bundle))?;
            if !err.contains(&card.id) || !err.contains("witness route command") {
                return Err(format!(
                    "unrelated rejection for changed ASan command: {err}"
                ));
            }
            write_file(&path, &plan.replace("### Sanitizers", "### Kani / Crux"))?;
            let err = err_text(check_first_pr_artifacts(bundle))?;
            if !err.contains(&card.id) || !err.contains("unexpected witness route section") {
                return Err(format!(
                    "unrelated rejection for misplaced ASan section: {err}"
                ));
            }
            Ok(())
        })
    }

    #[test]
    fn first_pr_witness_plan_rejects_displaced_sections_and_hidden_fields() -> Result<(), String> {
        let root = crate::workspace_path("fixtures/raw_pointer_alignment");
        with_bundle_dir("route-boundaries", |bundle| {
            render_first_pr_bundle(&root, Path::new("change.diff"), bundle)?;
            check_first_pr_artifacts(bundle)?;
            let path = bundle.join("witness-plan.md");
            let plan = crate::read_to_string(&path)?;
            let reject = |before: &str, insertion: &str, diagnostic: &str| {
                let changed = plan.replacen(before, &format!("{insertion}{before}"), 1);
                if changed == plan {
                    return Err(format!("missing target for {insertion:?}"));
                }
                write_file(&path, &changed)?;
                let Err(err) = check_first_pr_artifacts(bundle) else {
                    return Err(format!("accepted hidden or displaced entry {insertion:?}"));
                };
                if !err.contains("witness-plan.md") || !err.contains(diagnostic) {
                    return Err(format!("unrelated rejection of {insertion:?}: {err}"));
                }
                Ok(())
            };

            for heading in [
                "# Other\n",
                "##\tTrust boundary\n",
                "###\tSanitizers\n",
                "###\n",
                "####\t`other`\n",
            ] {
                reject("#### `", heading, "unexpected witness-plan heading")?;
            }
            for field in [
                "- - Route: conflicting\n",
                "- + Command: cargo test other\n",
                "> 1. **Route:** other\n",
            ] {
                reject("- Verify commands:", field, "witness route")?;
            }
            for field in ["- Route: conflicting", "  - Command: cargo test other"] {
                reject(
                    "\n- Route: `cargo-careful`",
                    &format!("\r{field}"),
                    "bare carriage return",
                )?;
            }
            Ok(())
        })
    }

    #[test]
    fn first_pr_witness_plan_rejects_orphan_routes_and_commands() -> Result<(), String> {
        let root = crate::workspace_path("fixtures/safe_code_no_cards");
        with_bundle_dir("no-routes", |bundle| {
            render_first_pr_bundle(&root, Path::new("change.diff"), bundle)?;
            let path = bundle.join("witness-plan.md");
            let plan = crate::read_to_string(&path)?;
            check_first_pr_artifacts(bundle)?;
            for extra in [
                "- Route: `miri`",
                "+ Command: cargo test",
                "```bash\ncargo test\n```",
            ] {
                write_file(&path, &format!("{plan}\n{extra}\n"))?;
                let err = err_text(check_first_pr_artifacts(bundle))?;
                if !err.contains("outside a ReviewCard section") {
                    return Err(format!("unrelated orphan rejection: {err}"));
                }
            }
            Ok(())
        })
    }

    #[test]
    fn witness_plan_matches_unrouted_renderer_fallback() -> Result<(), String> {
        use unsafe_review_core::{AnalysisMode, AnalyzeInput, DiffSource, PolicyMode, Scope};
        let root = crate::workspace_path("fixtures/raw_pointer_alignment");
        let mut output = unsafe_review_core::analyze(AnalyzeInput {
            diff: DiffSource::File(root.join("change.diff")),
            root,
            scope: Scope::Diff,
            mode: AnalysisMode::Draft,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let card = output
            .cards
            .first_mut()
            .ok_or("expected an operation card")?;
        card.routes.clear();
        card.next_action.verify_commands.clear();
        let json = serde_json::from_str(&unsafe_review_core::render_json(&output))
            .map_err(|err| err.to_string())?;
        let cards = advisory_card_projections(&json)?;
        let plan = unsafe_review_core::render_witness_plan(&output);
        let check = |text: &str| {
            require_witness_plan_card_projections(text, Path::new("witness-plan.md"), &cards)
        };
        check(&plan)?;
        let entry = "- Route: `human-deep-review`";
        for replacement in [
            "",
            "- Route: `miri`",
            "- Route: `human-deep-review`\n  - Command: cargo test",
        ] {
            let err = err_text(check(&plan.replacen(entry, replacement, 1)))?;
            if !err.contains("witness route") {
                return Err(format!("unrelated fallback rejection: {err}"));
            }
        }
        Ok(())
    }

    fn command_confirmation_fixture(unreached: bool) -> (CardProjection, serde_json::Value) {
        let mut card =
            minimal_comment_card_projection("card-1", "unsafe_operation", "f", "raw_pointer_read");
        card.verify_commands = vec!["cargo +nightly miri test f".to_string()];
        card.reach = Some(
            if unreached {
                "No static test mention of owner `f` was found"
            } else {
                "1 related test file mentions owner `f`"
            }
            .to_string(),
        );
        card.obligation_evidence = vec![serde_json::json!({
            "reach": {"present": !unreached, "state": if unreached { "missing" } else { "present" },
                      "summary": card.reach}
        })];
        let (summary, run_step, confirmation_step) = if unreached {
            (
                "No test reaches `f` yet; write or identify a focused test for `f` first, then build/run `cargo +nightly miri test f` for this card; attach a matching receipt only if it confirms the route",
                "Write or identify a focused test for `f` first (no test reaches it yet), then build/run `cargo +nightly miri test f` as the smallest available command for this card.",
                "write or identify a focused test for `f` first (no test reaches it yet), then build/run `cargo +nightly miri test f` first, then attach a matching receipt if it confirms the route",
            )
        } else {
            (
                "Build/run `cargo +nightly miri test f` first for this card; attach a matching receipt only if it confirms the route",
                "Build/run `cargo +nightly miri test f` as the smallest available command for this card.",
                "build/run `cargo +nightly miri test f` first, then attach a matching receipt if it confirms the route",
            )
        };
        let cue = serde_json::json!({"confirmation_cue": {
            "hypothesis_to_confirm": "static `contract_missing` ReviewCard for `raw_pointer_read`; confirm with external evidence before treating it as observed runtime behavior",
            "build_this_first": {"kind": "verify_command", "command": "cargo +nightly miri test f", "route_kind": null, "summary": summary},
            "minimal_repro": {"kind": "verify_command", "command": "cargo +nightly miri test f", "route_kind": null,
                "steps": ["Confirm ReviewCard `card-1` still maps to `raw_pointer_read` at `src/lib.rs:1:1` before upgrading confidence.", run_step,
                          "Attach a matching receipt only if that run confirms the same route and ReviewCard identity."],
                "limitation": MINIMAL_REPRO_LIMITATION},
            "confirmation_step": confirmation_step,
            "trust_boundary": "static unsafe contract review only; not memory-safety proof, not UB-free status, not Miri-clean status, and not a site-execution claim unless a matching witness receipt says so."
        }});
        (card, cue)
    }

    #[test]
    fn confirmation_verifier_accepts_unreached_test_first_and_reached_legacy() -> Result<(), String>
    {
        for unreached in [true, false] {
            let (card, cue) = command_confirmation_fixture(unreached);
            require_unreached_confirmation_evidence(&card)?;
            require_card_confirmation_cue_projection(&cue, &card, "test cue")?;
        }
        Ok(())
    }

    #[test]
    fn confirmation_verifier_rejects_missing_or_contradictory_test_first_cues() -> Result<(), String>
    {
        let (card, cue) = command_confirmation_fixture(true);
        let (_, old) = command_confirmation_fixture(false);
        for path in [
            "/confirmation_cue/build_this_first/summary",
            "/confirmation_cue/minimal_repro/steps/1",
            "/confirmation_cue/confirmation_step",
        ] {
            let mut bad = cue.clone();
            *bad.pointer_mut(path).ok_or("fixture cue path missing")? = old
                .pointer(path)
                .ok_or("old fixture cue path missing")?
                .clone();
            err_text(require_card_confirmation_cue_projection(
                &bad, &card, "test cue",
            ))?;
        }
        for path in [
            "/confirmation_cue/build_this_first/command",
            "/confirmation_cue/minimal_repro/command",
            "/confirmation_cue/hypothesis_to_confirm",
            "/confirmation_cue/trust_boundary",
        ] {
            let mut bad = cue.clone();
            *bad.pointer_mut(path).ok_or("fixture cue path missing")? = serde_json::json!("forged");
            err_text(require_card_confirmation_cue_projection(
                &bad, &card, "test cue",
            ))?;
        }
        err_text(require_card_confirmation_cue_projection(
            &serde_json::json!({}),
            &card,
            "test cue",
        ))?;
        let (reached, _) = command_confirmation_fixture(false);
        err_text(require_card_confirmation_cue_projection(
            &cue, &reached, "test cue",
        ))?;
        Ok(())
    }

    #[test]
    fn confirmation_verifier_rejects_unreached_evidence_drift() -> Result<(), String> {
        let (mut card, _) = command_confirmation_fixture(true);
        card.owner = "other".to_string();
        err_text(require_unreached_confirmation_evidence(&card))?;
        card.owner = "f".to_string();
        for (field, value) in [
            ("state", serde_json::json!("present")),
            ("present", serde_json::json!(true)),
            (
                "summary",
                serde_json::json!("No static test mention of owner `other` was found"),
            ),
        ] {
            let saved = card.obligation_evidence[0]["reach"][field].clone();
            card.obligation_evidence[0]["reach"][field] = value;
            err_text(require_unreached_confirmation_evidence(&card))?;
            card.obligation_evidence[0]["reach"][field] = saved;
        }
        Ok(())
    }

    #[test]
    fn confirmation_verifier_distinguishes_ownerless_unknown_and_no_command() -> Result<(), String>
    {
        let (mut card, _) = command_confirmation_fixture(false);
        card.owner = "unknown".to_string();
        card.reach = Some("No owner function could be inferred".to_string());
        if unreached_confirmation_owner(&card).is_some() {
            return Err("ownerless card gained a test-first prerequisite".to_string());
        }
        card.reach = Some("No static test mention of owner `unknown` was found".to_string());
        if unreached_confirmation_owner(&card) != Some("unknown") {
            return Err("real function named unknown lost its prerequisite".to_string());
        }
        card.verify_commands.clear();
        if unreached_confirmation_owner(&card).is_some()
            || expected_comment_build_this_first(&card).kind != "human_review"
        {
            return Err("commandless card gained a build/run prerequisite".to_string());
        }
        Ok(())
    }

    #[test]
    fn compact_comment_checks_the_full_hypothesis_command_and_limitations() -> Result<(), String> {
        let (mut card, _) = command_confirmation_fixture(true);
        card.witness_routes.push(WitnessRouteProjection {
            kind: "miri".to_string(),
            reason: "pointer arithmetic".to_string(),
            command: card.verify_commands.first().cloned(),
            required: false,
        });
        let body = format!(
            "`unsafe-review` found `contract_missing` (`raw_pointer_read`).\n\nMissing evidence: contract\nProof path: `contract`.\nHypothesis to confirm: {}.\nNext action: add safety contract\nConfirmation step: {}\nWitness route: `miri`\nVerify command: `cargo +nightly miri test f`\nTrust boundary: Static unsafe contract review only. Not memory-safety proof, not UB-free status, not Miri-clean status, not site-execution proof.",
            expected_comment_hypothesis(&card),
            expected_comment_confirmation_step(&card)
        );
        require_comment_body_card_projection(&body, &card, "compact test")?;
        for label in [
            "Verify command:",
            "Confirmation step:",
            "Hypothesis to confirm:",
            "Witness route:",
            "Trust boundary:",
        ] {
            let duplicate = format!("{body}\n  {label} conflicting instruction");
            let err = err_text(require_comment_body_card_projection(
                &duplicate,
                &card,
                "compact test",
            ))?;
            assert!(err.contains("repeats"), "{err}");
        }
        let displaced = body.replace(
            "Hypothesis to confirm: ",
            "Hypothesis to confirm: static `contract_missing` ReviewCard\nNote: ",
        );
        err_text(require_comment_body_card_projection(
            &displaced,
            &card,
            "compact test",
        ))?;
        for original in [
            "for `raw_pointer_read`",
            "Witness route: `miri`",
            "cargo +nightly miri test f",
            "not Miri-clean status",
            "not site-execution proof.",
        ] {
            let changed = body.replace(original, "changed");
            err_text(require_comment_body_card_projection(
                &changed,
                &card,
                "compact test",
            ))?;
        }
        Ok(())
    }

    #[test]
    fn confirmation_verifier_distinguishes_comment_and_legacy_witness_steps() -> Result<(), String>
    {
        for unreached in [true, false] {
            let (card, cue) = command_confirmation_fixture(unreached);
            let cue = &cue["confirmation_cue"];
            let step = cue["confirmation_step"]
                .as_str()
                .ok_or("fixture step missing")?;
            let summary = cue["build_this_first"]["summary"]
                .as_str()
                .ok_or("fixture summary missing")?;
            let hypothesis = cue["hypothesis_to_confirm"]
                .as_str()
                .ok_or("fixture hypothesis missing")?;
            let body = format!(
                "`unsafe-review` found `contract_missing` for `raw_pointer_read` (`raw_pointer_read`).\nMissing evidence: contract\nProof path: `contract`.\nNext action: add safety contract\nHypothesis to confirm: {hypothesis}\nBuild/run this first: {summary}\nConfirmation step: {step}\nVerify command: `cargo +nightly miri test f`\nTrust boundary: static unsafe contract review only; not memory-safety proof, not UB-free status, and not a Miri result unless a witness receipt is attached."
            );
            require_comment_body_card_projection(&body, &card, "test body")?;
            let duplicate = format!("{body}\nVerify command: `different`");
            err_text(require_comment_body_card_projection(
                &duplicate,
                &card,
                "test body",
            ))?;
            err_text(require_comment_body_card_projection(
                &body.replace("not a Miri result", "a Miri result"),
                &card,
                "test body",
            ))?;
            let forged_label = body.replace(
                &format!("Confirmation step: {step}"),
                &format!("Confirmation step: forged\nNote: {step}"),
            );
            err_text(require_comment_body_card_projection(
                &forged_label,
                &card,
                "test body",
            ))?;
            let line = "- Confirmation step: build/run `cargo +nightly miri test f` first for this card, then attach a matching receipt if it confirms the route".to_string();
            let expected = expected_witness_confirmation_step_fragment(&card);
            require_witness_plan_card_line(
                &line,
                Path::new("witness-plan.md"),
                &card.id,
                "confirmation step",
                &expected,
            )?;
            let wrong_command = body.replace(
                "cargo +nightly miri test f",
                "cargo +nightly miri test other",
            );
            err_text(require_comment_body_card_projection(
                &wrong_command,
                &card,
                "test body",
            ))?;
            let wrong_line = line.replace(
                "cargo +nightly miri test f",
                "cargo +nightly miri test other",
            );
            err_text(require_witness_plan_card_line(
                &wrong_line,
                Path::new("witness-plan.md"),
                &card.id,
                "confirmation step",
                &expected,
            ))?;
            if unreached {
                let (_, old) = command_confirmation_fixture(false);
                let old_step = old["confirmation_cue"]["confirmation_step"]
                    .as_str()
                    .ok_or("old fixture step missing")?;
                let stale_body = body.replace(step, old_step);
                err_text(require_comment_body_card_projection(
                    &stale_body,
                    &card,
                    "test body",
                ))?;
                let stale_line = format!("- Confirmation step: {old_step}");
                err_text(require_witness_plan_card_line(
                    &stale_line,
                    Path::new("witness-plan.md"),
                    &card.id,
                    "confirmation step",
                    &expected_confirmation_step_fragment(&card),
                ))?;
            }
        }
        Ok(())
    }

    #[test]
    fn confirmation_verifier_keeps_receipt_backed_reach_cue() -> Result<(), String> {
        let (mut card, cue) = command_confirmation_fixture(false);
        card.reach =
            Some("External integration reach receipt imported: test integration".to_string());
        card.obligation_evidence[0]["reach"]["summary"] = serde_json::json!(card.reach);
        require_unreached_confirmation_evidence(&card)?;
        require_card_confirmation_cue_projection(&cue, &card, "receipt-backed cue")?;
        if unreached_confirmation_owner(&card).is_some() {
            return Err("receipt-backed reach gained an unreached prerequisite".to_string());
        }
        Ok(())
    }

    #[test]
    fn confirmation_verifier_checks_actual_witness_renderer() -> Result<(), String> {
        use unsafe_review_core::{AnalysisMode, AnalyzeInput, DiffSource, PolicyMode, Scope};
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|err| err.to_string())?
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "unsafe-review-cue-renderer-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&root).map_err(|err| err.to_string())?;
        let result = (|| -> Result<(), String> {
            std::fs::create_dir(root.join("src")).map_err(|err| err.to_string())?;
            std::fs::write(
                root.join("Cargo.toml"),
                "[package]\nname = \"cue-renderer\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
            )
            .map_err(|err| err.to_string())?;
            std::fs::write(
                root.join("src/lib.rs"),
                "pub fn f() -> i32 { unsafe { core::mem::zeroed() } }\n",
            )
            .map_err(|err| err.to_string())?;
            for reached in [false, true] {
                if reached {
                    std::fs::create_dir(root.join("tests")).map_err(|err| err.to_string())?;
                    std::fs::write(
                        root.join("tests/reach.rs"),
                        "#[test]\nfn calls_f() { let _ = cue_renderer::f(); }\n",
                    )
                    .map_err(|err| err.to_string())?;
                }
                let output = unsafe_review_core::analyze(AnalyzeInput {
                    root: root.clone(),
                    scope: Scope::Repo,
                    diff: DiffSource::NoneRepoScan,
                    mode: AnalysisMode::Repo,
                    policy: PolicyMode::Advisory,
                    include_unchanged_tests: false,
                    max_cards: None,
                })?;
                let json: serde_json::Value =
                    serde_json::from_str(&unsafe_review_core::render_json(&output))
                        .map_err(|err| err.to_string())?;
                let cards = advisory_card_projections(&json)?;
                let witness = unsafe_review_core::render_witness_plan(&output);
                require_witness_plan_card_projections(
                    &witness,
                    Path::new("witness-plan.md"),
                    &cards,
                )?;
                let mut checked = 0;
                for card in cards
                    .values()
                    .filter(|card| card.owner == "f" && !card.verify_commands.is_empty())
                {
                    if unreached_confirmation_owner(card).is_some() == reached {
                        return Err("actual fixture did not discriminate test reach".to_string());
                    }
                    if !reached {
                        let mut missing_evidence = json.clone();
                        let selected = missing_evidence
                            .pointer_mut("/cards")
                            .and_then(serde_json::Value::as_array_mut)
                            .and_then(|items| {
                                items.iter_mut().find(|item| {
                                    item.get("id").and_then(serde_json::Value::as_str)
                                        == Some(card.id.as_str())
                                })
                            })
                            .ok_or_else(|| format!("actual cards.json lost card `{}`", card.id))?;
                        selected["obligation_evidence"] = serde_json::json!([]);
                        let err = err_text(advisory_card_projections(&missing_evidence))?;
                        if err != "cards.json card unreached reach requires obligation evidence" {
                            return Err(format!(
                                "empty obligation evidence failed for the wrong reason: {err}"
                            ));
                        }
                    }
                    checked += 1;
                }
                if checked == 0 {
                    return Err("actual fixture emitted no command card".to_string());
                }
            }
            Ok(())
        })();
        let cleanup = std::fs::remove_dir_all(&root).map_err(|err| err.to_string());
        result?;
        cleanup
    }

    #[test]
    fn owner_contract_groups_require_matching_samples_counts_and_route() -> Result<(), String> {
        let cards = (1..=4)
            .map(|line| {
                let mut card = minimal_comment_card_projection(
                    &format!("id-{line}"),
                    "unsafe_fn",
                    "f",
                    "unsafe_declaration",
                );
                card.line = line;
                card
            })
            .collect::<Vec<_>>();
        let owners = cards.iter().collect::<Vec<_>>();
        let sample = concat!(
            "## Card table\n\n",
            "| ID | Class | Proof path | Location | Operation family | Operation | Missing evidence | Route | Next action | Confirmation state |\n",
            "|---|---|---|---|---|---|---|---|---|---|\n",
            "| (grouped) | owner_contract | — | src/lib.rs:1, src/lib.rs:2, src/lib.rs:3 and 1 more | `unsafe_declaration` | 4 owner-contract obligations across 4 unsafe declaration sites — see `cards.json` for full list | — | — | — | — |\n\n",
            "## Witness plan\n\n",
            "- (grouped) 4 owner-contract obligations across 4 unsafe declaration sites — see `cards.json` for full list\n",
            "  - Route: `human-deep-review` — add a `# Safety` section naming caller obligations for each site.\n\n",
            "## Trust boundary\n",
        );
        let path = Path::new("pr-summary.md");
        let check = |text: &str| {
            let (table, witness) = pr_summary_sections(text, path)?;
            require_pr_summary_owner_group(
                &pr_card_table(table, path, true)?,
                witness,
                path,
                &owners,
            )
        };
        check(sample)?;
        check(&sample.replace("full list\n", "full list  \n"))?;
        check(&sample.replace("site.\n", "site. \t\n"))?;
        for cue in [
            "src/lib.rs:2",
            "and 1 more",
            "`unsafe_declaration`",
            "4 owner-contract",
            "human-deep-review",
        ] {
            err_text(check(&sample.replace(cue, "incorrect")))?;
        }
        for marker in ["| (grouped)", "- (grouped)", "  - Route:"] {
            let extra = format!("{marker} conflicting data\n{marker}");
            err_text(check(&sample.replace(marker, &extra)))?;
        }
        let (table, witness) = pr_summary_sections(sample, path)?;
        err_text(require_pr_summary_owner_group(
            &pr_card_table(table, path, true)?,
            witness,
            path,
            &[],
        ))?;
        Ok(())
    }

    fn with_bundle_dir(
        name: &str,
        run: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|err| format!("system clock before UNIX_EPOCH: {err}"))?
            .as_nanos();
        let id = std::process::id();
        let root = std::env::temp_dir().join(format!("unsafe-review-bundle-{name}-{id}-{nanos}"));
        fs::create_dir(&root).map_err(|err| format!("create {}: {err}", root.display()))?;
        let result = run(&root);
        let cleanup =
            fs::remove_dir_all(&root).map_err(|err| format!("remove {}: {err}", root.display()));
        result.and(cleanup)
    }

    fn write_file(path: &Path, text: &str) -> Result<(), String> {
        let parent = path.parent().ok_or("file has no parent directory")?;
        fs::create_dir_all(parent)
            .and_then(|()| fs::write(path, text))
            .map_err(|err| format!("write {} failed: {err}", path.display()))
    }

    /// Render a bundle with the real producer. Samples written by hand cannot
    /// show that the verifier and the renderer have drifted apart.
    fn render_first_pr_bundle(root: &Path, diff: &Path, out: &Path) -> Result<(), String> {
        let args = [
            "unsafe-review".to_string(),
            "first-pr".to_string(),
            "--root".to_string(),
            root.display().to_string(),
            "--diff".to_string(),
            diff.display().to_string(),
            "--out-dir".to_string(),
            out.display().to_string(),
        ];
        unsafe_review_cli::run(args).map_err(|err| err.to_string())
    }

    fn verify_generated_summary_variants(bundle: &Path, summary: &str) -> Result<(), String> {
        let summary_path = bundle.join("pr-summary.md");
        let mut misses = Vec::new();
        for (name, before, after, expected) in [
            (
                "tight owner",
                "| (grouped)",
                "|(grouped) | extra |\n| (grouped)",
                "owner-contract group",
            ),
            (
                "spaced owner",
                "| (grouped)",
                "|  (grouped) | extra |\n| (grouped)",
                "owner-contract group",
            ),
            (
                "no leading pipe",
                "| (grouped)",
                "(grouped) | extra |\n| (grouped)",
                "owner-contract group",
            ),
            (
                "tight individual",
                "| `",
                "|`extra` | extra |\n| `",
                "extra card table rows",
            ),
            (
                "forged verdict",
                "| `pending` |",
                "| `confirmed` |",
                "card table row",
            ),
            ("dropped verdict", "| `pending` |", "|", "card table row"),
            (
                "forged top verdict",
                "\n- Confirmation state: `pending`",
                "\n- Confirmation state: `confirmed`",
                "confirmation state",
            ),
            (
                "forged witness verdict",
                "  - Confirmation state: `pending`",
                "  - Confirmation state: `confirmed`",
                "confirmation state",
            ),
            (
                "stray route",
                "## Witness plan\n",
                "## Witness plan\n  - Route: unrelated\n",
                "unexpected PR witness",
            ),
            (
                "star group",
                "## Witness plan\n",
                "## Witness plan\n* (grouped) contradictory\n",
                "unexpected PR witness",
            ),
            (
                "plus group",
                "## Witness plan\n",
                "## Witness plan\n+ (grouped) contradictory\n",
                "unexpected PR witness",
            ),
            (
                "indented group",
                "## Witness plan\n",
                "## Witness plan\n - (grouped) contradictory\n",
                "unexpected PR witness",
            ),
            (
                "ordered route",
                "  - Route: ",
                "  1. Route: another\n  - Route: ",
                "exactly one matching route",
            ),
        ] {
            let changed = summary.replacen(before, after, 1);
            if changed == summary {
                return Err(format!("mutation {name} had no target"));
            }
            write_file(&summary_path, &changed)?;
            match check_first_pr_artifacts(bundle) {
                Ok(()) => misses.push(format!("{name} accepted")),
                Err(err) if !err.contains(expected) => {
                    misses.push(format!("{name} failed for an unrelated reason: {err}"))
                }
                Err(_) => {}
            }
        }
        write_file(&summary_path, &summary.replace('\n', "\r\n"))?;
        if let Err(err) = check_first_pr_artifacts(bundle) {
            misses.push(format!("valid CRLF report rejected: {err}"));
        }
        write_file(&summary_path, summary)?;
        if !misses.is_empty() {
            return Err(misses.join("\n"));
        }
        Ok(())
    }

    fn verify_generated_witness_plan_variants(bundle: &Path) -> Result<(), String> {
        let path = bundle.join("witness-plan.md");
        let plan = crate::read_to_string(&path)?;
        let json = crate::parse_json_file(&bundle.join("cards.json"))?;
        let cards = advisory_card_projections(&json)?;
        let mut routes = cards
            .values()
            .map(|card| {
                card.witness_routes
                    .iter()
                    .map(|route| (route.kind.as_str(), route.command.is_some()))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        routes.sort();
        let mut expected = vec![vec![("human-deep-review", false)]; 4];
        expected.push(vec![("miri", true), ("cargo-careful", true)]);
        if routes != expected {
            return Err(format!(
                "expected four manual cards and a two-command card, got {routes:?}"
            ));
        }

        for ending in ["\r\n", "  \n", " \t\r\n"] {
            write_file(&path, &plan.replace('\n', ending))?;
            check_first_pr_artifacts(bundle)?;
        }
        let miri = "- Route: `miri`\n";
        let (_, tail) = plan.split_once(miri).ok_or("missing Miri route")?;
        let (entry, _) = tail
            .split_once("- Route: `cargo-careful`")
            .ok_or("missing careful route")?;
        let miri_entry = format!("{miri}{entry}");
        let manual = "- Route: `human-deep-review`\n";
        let command = "  - Command:\n\n```bash\ncargo +nightly miri test read\n```\n";
        let careful = "  - Command:\n\n```bash\ncargo +nightly careful test read\n```\n";
        let no_command = "  - Command: no automatic command; route to human review.\n";
        let moved = |what: &str, before: &str| {
            plan.replacen(what, "", 1)
                .replacen(before, &format!("{what}{before}"), 1)
        };
        let extra = |line: &str, more: &str| plan.replacen(line, &format!("{line}{more}"), 1);
        let mutations = [
            ("conflict", extra(miri, "- Route: conflicting\n")),
            ("extra list item", extra(miri, "  1. Route: `miri`\n")),
            ("duplicate route", extra(miri, miri)),
            ("missing route", plan.replacen(&miri_entry, "", 1)),
            ("displaced route", moved(&miri_entry, manual)),
            ("duplicate entry", extra(&miri_entry, &miri_entry)),
            (
                "required route",
                plan.replacen(miri, "- Route: `miri` (required)\n", 1),
            ),
            ("missing command", plan.replacen(command, "", 1)),
            (
                "missing Verify heading",
                plan.replacen("- Verify commands:\n", "", 1),
            ),
            (
                "second line inside fence",
                plan.replacen(
                    command,
                    &command.replace("test read\n", "test read\ncargo test other\n"),
                    1,
                ),
            ),
            ("duplicate command", extra(command, command)),
            ("conflicting command", extra(command, careful)),
            (
                "second fence",
                extra(command, "```bash\ncargo test other\n```\n"),
            ),
            (
                "extra command line",
                extra(command, "  * Command: cargo test other\n"),
            ),
            ("displaced command", moved(command, no_command)),
            (
                "swapped commands",
                plan.replacen(command, "SWAP", 1)
                    .replacen(careful, command, 1)
                    .replace("SWAP", careful),
            ),
            ("manual command", plan.replacen(no_command, command, 1)),
            ("missing manual cue", plan.replacen(no_command, "", 1)),
        ];
        for (case, changed) in mutations {
            if changed == plan {
                return Err(format!("no target for {case}"));
            }
            write_file(&path, &changed)?;
            let Err(err) = check_first_pr_artifacts(bundle) else {
                return Err(format!("{case} accepted"));
            };
            if !err.contains("witness-plan.md witness-plan ReviewCard")
                || !err.contains("witness route")
            {
                return Err(format!("{case} failed for an unrelated reason: {err}"));
            }
        }
        let (prefix, groups) = plan
            .split_once("## Route groups")
            .ok_or("missing route groups")?;
        let (entries, trust) = groups
            .split_once("## Trust boundary")
            .ok_or("missing trust boundary")?;
        write_file(
            &path,
            &format!("{prefix}## Trust boundary{trust}\n## Route groups{entries}"),
        )?;
        let err = err_text(check_first_pr_artifacts(bundle))?;
        if !err.contains("displaced witness route groups") {
            return Err(format!("unrelated rejection for displaced groups: {err}"));
        }
        write_file(&path, &plan)?;
        check_first_pr_artifacts(bundle)
    }

    #[test]
    fn verifier_accepts_real_bundles_with_context_and_owner_cards() -> Result<(), String> {
        const OPERATION: &str = "pub fn read(p: *const u8) -> u8 {\n    unsafe { *p }\n}\n";
        const OWNERS: &str = "pub unsafe fn a() {}\npub unsafe fn b() {}\npub unsafe trait T {}\nunsafe impl T for u8 {}\n";
        let added = |source: &str| {
            let lines = source.lines().map(|line| format!("+{line}\n"));
            let count = source.lines().count();
            format!("@@ -0,0 +1,{count} @@\n{}", lines.collect::<String>())
        };
        let mixed = format!("{OPERATION}{OWNERS}");
        // The operation is only context here: the diff adds the comment above it.
        let context = OPERATION.replace("    unsafe", "    // note\n    unsafe");
        let context_hunk = "@@ -1,3 +1,4 @@\n pub fn read(p: *const u8) -> u8 {\n+    // note\n     unsafe { *p }\n }\n";
        // name, source, hunk, new gaps, open gaps, grouped owner cards
        let cases = [
            (
                "context",
                context.as_str(),
                context_hunk.to_string(),
                0,
                1,
                0,
            ),
            ("operation", OPERATION, added(OPERATION), 1, 1, 0),
            (
                "one-owner",
                "pub unsafe fn a() {}\n",
                added("pub unsafe fn a() {}\n"),
                1,
                1,
                1,
            ),
            ("mixed", mixed.as_str(), added(&mixed), 5, 5, 4),
        ];
        for (name, source, hunk, new_gaps, open_gaps, owners) in cases {
            with_bundle_dir(name, |dir| {
                write_file(
                    &dir.join("Cargo.toml"),
                    "[package]\nname = \"toy\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
                )?;
                write_file(&dir.join("src/lib.rs"), source)?;
                let diff = dir.join("change.diff");
                write_file(
                    &diff,
                    &format!(
                        "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n{hunk}"
                    ),
                )?;
                let bundle = dir.join("bundle");
                render_first_pr_bundle(dir, &diff, &bundle)?;

                // Guard the scenario itself, so a detector change cannot hollow it out.
                let cards = crate::parse_json_file(&bundle.join("cards.json"))?;
                for (field, expected) in
                    [("new_gaps", new_gaps), ("open_actionable_gaps", open_gaps)]
                {
                    let actual = cards
                        .pointer(&format!("/summary/{field}"))
                        .and_then(serde_json::Value::as_u64);
                    if actual != Some(expected) {
                        return Err(format!(
                            "{name}: expected {field}={expected}, got {actual:?}"
                        ));
                    }
                }
                let summary_path = bundle.join("pr-summary.md");
                let summary = crate::read_to_string(&summary_path)?;
                let group = format!("- (grouped) {owners} owner-contract obligation");
                if summary.contains(&group) != (owners > 0) {
                    return Err(format!(
                        "{name}: expected {owners} grouped owner obligations"
                    ));
                }

                check_first_pr_artifacts(&bundle).map_err(|err| format!("{name}: {err}"))?;

                if name == "one-owner" {
                    let header = "| ID | Class | Proof path | Location | Operation family | Operation | Missing evidence | Route | Next action | Confirmation state |\n";
                    let delimiter = "|---|---|---|---|---|---|---|---|---|---|\n";
                    for (old, new) in [
                        (delimiter, ""),
                        (header, ""),
                        (header, "| ID | Other | Confirmation state |\n"),
                        (delimiter, "|---|---|\n"),
                        (delimiter, "\n|---|---|---|---|---|---|---|---|---|---|\n"),
                        ("| (grouped)", "\n| (grouped)"),
                        ("| (grouped)", "    | (grouped)"),
                    ] {
                        let changed = summary.replacen(old, new, 1);
                        if changed == summary {
                            return Err(format!("missing mutation target {old}"));
                        }
                        write_file(&summary_path, &changed)?;
                        let err = err_text(check_first_pr_artifacts(&bundle))?;
                        if !err.contains("card table") {
                            return Err(format!("unrelated verification failure: {err}"));
                        }
                    }
                    write_file(&summary_path, &summary)?;
                }
                if name == "mixed" {
                    verify_generated_summary_variants(&bundle, &summary)?;
                    verify_generated_witness_plan_variants(&bundle)?;
                }
                // Grouping must not hide owner cards the summary fails to account for.
                if owners > 0 {
                    let wrong = format!("- (grouped) {} owner-contract obligation", owners + 1);
                    write_file(&summary_path, &summary.replace(&group, &wrong))?;
                    let err = err_text(check_first_pr_artifacts(&bundle))?;
                    if !err.contains("one matching owner-contract group") {
                        return Err(format!("{name}: unrelated verification failure: {err}"));
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    #[test]
    fn verifier_accepts_real_witness_mismatch_bundle() -> Result<(), String> {
        let root = crate::workspace_path("fixtures/witness_mismatch_tool");
        with_bundle_dir("mismatch", |out| {
            render_first_pr_bundle(&root, Path::new("change.diff"), out)?;
            let cards = crate::parse_json_file(&out.join("cards.json"))?;
            if cards
                .pointer("/cards/0/class")
                .and_then(serde_json::Value::as_str)
                != Some("witness_mismatch")
            {
                return Err("the fixture must produce a witness_mismatch card".to_string());
            }
            check_first_pr_artifacts(out)
        })
    }

    #[test]
    fn actionability_matches_witness_mismatch_cards() -> Result<(), String> {
        for (class, expected) in [
            ("witness_mismatch", true),
            ("guarded_and_witnessed", false),
            ("not_a_class", false),
        ] {
            if class_is_actionable(class) != expected {
                return Err(format!("expected actionable={expected} for {class}"));
            }
        }
        Ok(())
    }

    fn minimal_comment_card_projection(
        id: &str,
        site_kind: &str,
        owner: &str,
        operation_family: &str,
    ) -> CardProjection {
        CardProjection {
            id: id.to_string(),
            class_name: "contract_missing".to_string(),
            priority: "high".to_string(),
            confidence: "high".to_string(),
            proof_path: "contract".to_string(),
            hazards: Vec::new(),
            path: "src/lib.rs".to_string(),
            site_kind: site_kind.to_string(),
            owner: owner.to_string(),
            line: 1,
            column: 1,
            operation: operation_family.to_string(),
            operation_family: operation_family.to_string(),
            next_action: "add safety contract".to_string(),
            missing: vec!["contract".to_string()],
            contract: None,
            discharge: None,
            reach: None,
            witness: None,
            confirmation_label: None,
            required_safety_conditions: Vec::new(),
            obligation_evidence: Vec::new(),
            verify_commands: Vec::new(),
            witness_routes: Vec::new(),
            contract_coverage: "missing".to_string(),
            guard_coverage: "missing".to_string(),
            test_reach_coverage: "missing".to_string(),
            witness_receipt_coverage: "missing".to_string(),
            manual_context: "absent".to_string(),
            baseline_state: "new".to_string(),
            outcome_movement: "regressed".to_string(),
            comment_plan_status: "not_selected".to_string(),
            agent_lsp_readiness: "ready".to_string(),
        }
    }

    fn ambiguous_unknown_owner_projection() -> (
        CardProjection,
        BTreeMap<String, CardProjection>,
        BTreeSet<String>,
        BTreeSet<String>,
    ) {
        let owner_card = minimal_comment_card_projection(
            "owner-card",
            "unsafe_fn",
            "unknown",
            "unsafe_declaration",
        );
        let owner_card_entry = minimal_comment_card_projection(
            "owner-card",
            "unsafe_fn",
            "unknown",
            "unsafe_declaration",
        );
        let operation_card = minimal_comment_card_projection(
            "operation-card",
            "unsafe_operation",
            "unknown",
            "raw_pointer_write",
        );
        let mut projections = BTreeMap::new();
        projections.insert(owner_card_entry.id.clone(), owner_card_entry);
        projections.insert(operation_card.id.clone(), operation_card);
        let changed_card_ids = projections.keys().cloned().collect::<BTreeSet<_>>();
        let selected_budget_keys = BTreeSet::new();
        (
            owner_card,
            projections,
            changed_card_ids,
            selected_budget_keys,
        )
    }

    #[test]
    fn comment_plan_verifier_accepts_real_unknown_owner_covered_reason() -> Result<(), String> {
        let (owner_card, projections, changed_card_ids, selected_budget_keys) =
            ambiguous_unknown_owner_projection();

        require_expected_non_selection_reason_pair(
            "owner-contract obligation covered by a more-specific operation card at the same region",
            "covered_by_specific_operation_card",
            &owner_card,
            NonSelectionReasonContext {
                planned_count: 0,
                selected_budget_keys: &selected_budget_keys,
                changed_line: true,
                card_projections: &projections,
                changed_card_ids: &changed_card_ids,
                target_feature_repetition_omitted: &BTreeSet::new(),
            },
        )
    }

    #[test]
    fn comment_plan_verifier_accepts_unknown_placeholder_generic_reason_only_as_pair()
    -> Result<(), String> {
        let (owner_card, projections, changed_card_ids, selected_budget_keys) =
            ambiguous_unknown_owner_projection();

        require_expected_non_selection_reason_pair(
            "unsafe declaration is not selected for inline comments",
            "human_deep_review_only",
            &owner_card,
            NonSelectionReasonContext {
                planned_count: 0,
                selected_budget_keys: &selected_budget_keys,
                changed_line: true,
                card_projections: &projections,
                changed_card_ids: &changed_card_ids,
                target_feature_repetition_omitted: &BTreeSet::new(),
            },
        )?;

        let err = err_text(require_expected_non_selection_reason_pair(
            "unsafe declaration is not selected for inline comments",
            "covered_by_specific_operation_card",
            &owner_card,
            NonSelectionReasonContext {
                planned_count: 0,
                selected_budget_keys: &selected_budget_keys,
                changed_line: true,
                card_projections: &projections,
                changed_card_ids: &changed_card_ids,
                target_feature_repetition_omitted: &BTreeSet::new(),
            },
        ))?;
        if !err.contains("reason pair") {
            return Err(format!("expected reason pair error; got {err}"));
        }
        Ok(())
    }

    fn stable_byte_candidate_projection() -> ManualCandidateProjection {
        ManualCandidateProjection {
            id: "R4R2-S001".to_string(),
            title: "TextDecoder SharedArrayBuffer decode creates &[u8] over shared bytes"
                .to_string(),
            location_text: "src/runtime/webcore/TextDecoder.rs:237".to_string(),
            location_file: "src/runtime/webcore/TextDecoder.rs".to_string(),
            location_line: 237,
            operation_family: "raw_pointer_read".to_string(),
            unsafe_operation: "core::slice::from_raw_parts".to_string(),
            invariant: "&[u8] memory must not be concurrently mutated".to_string(),
            safe_caller: "TextDecoder.decode SharedArrayBuffer route".to_string(),
            proof_mode: Some(ManualCandidateProofModeProjection {
                kind: "mutation-plus-miri".to_string(),
                system_bun_expected: "nondiscriminating".to_string(),
                mutation_required: true,
                miri_required: true,
            }),
            fix_boundary: Some("copy shared bytes before constructing the Rust slice".to_string()),
            pr_aperture: Some(
                "TextDecoder shared-byte snapshot only; do not rewrite unrelated encodings"
                    .to_string(),
            ),
            oracle_map: None,
            stable_byte: Some(serde_json::json!({
                "class": "stable-byte-source-sab-race",
                "source": "SharedArrayBuffer-backed typed array decode",
                "sink": "src/runtime/webcore/TextDecoder.rs slice materialization",
                "hazard": "Rust slice materialization can treat shared JS bytes as stable while JS can mutate the backing storage concurrently",
                "observable": "no",
                "proof_required": "mutation-plus-miri",
                "suggested_fix_boundary": "copy shared bytes before constructing the Rust slice",
                "pr_aperture": "TextDecoder shared-byte snapshot only; do not rewrite unrelated encodings",
                "ledger_state": "handoff-ready"
            })),
            stable_byte_source_class: Some("stable-byte-source-sab-race".to_string()),
            stable_byte_ledger_state: Some("handoff-ready".to_string()),
            evidence: Vec::new(),
            fix_options: Vec::new(),
            test_targets: Vec::new(),
            do_not_touch: Vec::new(),
            evidence_refs: 0,
            implementer_handoff: serde_json::json!({}),
        }
    }

    fn stable_byte_seed_projection() -> serde_json::Value {
        serde_json::json!({
            "source": "docs/dogfood/stable-byte-follow-up-seeds.md",
            "seed_id": "bun-stable-byte-textdecoder-sab",
            "ledger_state": "handoff-ready",
            "candidate_family": "stable-byte-source-sab-race",
            "surface": "TextDecoder.decode",
            "manual_candidate": "docs/examples/manual-candidates/textdecoder-sab.json",
            "safe_js_caller": "SharedArrayBuffer-backed typed array decode",
            "rust_native_sink": "src/runtime/webcore/TextDecoder.rs slice materialization",
            "proof_mode": "mutation-plus-miri",
            "suggested_first_pr": "TextDecoder shared-byte snapshot only",
            "manual_candidate_pr_aperture": "TextDecoder shared-byte snapshot only; do not rewrite unrelated encodings",
            "owner_lane": "rust2",
            "triage_labels": ["non-observable", "needs-miri-model"],
            "candidate_consistency": {
                "stable_byte_class_matches_manual_candidate": true,
                "proof_mode_matches_manual_candidate": true,
                "ledger_state_matches_manual_candidate": true,
                "safe_js_caller_matches_manual_candidate": true,
                "rust_native_sink_matches_manual_candidate": true,
                "suggested_first_pr_has_manual_candidate_pr_aperture": true
            },
            "trust_boundary": "Stable-byte seed row is advisory workflow metadata only; not analyzer discovery, not witness execution, not proof, not policy readiness, not rendered tokmd output, and not a ReviewCard truth."
        })
    }

    fn manual_repair_queue_entry_projection() -> ManualRepairQueueEntryProjection {
        ManualRepairQueueEntryProjection {
            id: "R4R2-S001".to_string(),
            bucket: "requires_witness_receipt".to_string(),
            bucket_reason: "witness_receipt_missing".to_string(),
            agent_handoff: serde_json::json!({
                "state": "copy_ready",
                "automatic": false,
                "reasons": ["copy-only manual candidate handoff"]
            }),
            trust_boundary: "Copy-only manual candidate repair queue item; not automatic repair"
                .to_string(),
        }
    }

    #[test]
    fn tokmd_handoff_rejects_stop_line_pr_aperture_drift() -> Result<(), String> {
        let expected = stable_byte_candidate_projection();
        let entry = serde_json::json!({
            "preset_inputs": {
                "bun-ub-handoff": {
                    "audience": "rust lane implementer",
                    "candidate_id": "R4R2-S001",
                    "stable_byte_family": "stable-byte-source-sab-race",
                    "invariant_at_risk": "&[u8] memory must not be concurrently mutated",
                    "safe_js_caller_route": "TextDecoder.decode SharedArrayBuffer route",
                    "rust_native_seam": "src/runtime/webcore/TextDecoder.rs slice materialization",
                    "target": {
                        "file": "src/runtime/webcore/TextDecoder.rs",
                        "line": 237,
                        "location_text": "src/runtime/webcore/TextDecoder.rs:237"
                    },
                    "proof_mode": {
                        "kind": "mutation-plus-miri",
                        "system_bun_expected": "nondiscriminating",
                        "mutation_required": true,
                        "miri_required": true
                    },
                    "required_proof_action": "pair mutation pressure with a focused Miri/model proof of the byte-lifetime shape",
                    "current_evidence": [],
                    "fix_boundary": "copy shared bytes before constructing the Rust slice",
                    "pr_aperture": "TextDecoder shared-byte snapshot only; do not rewrite unrelated encodings",
                    "test_or_witness_targets": [],
                    "do_not_touch": [],
                    "ledger_state": "handoff-ready",
                    "next_action": "start `TextDecoder shared-byte snapshot only` in `rust2`; pair mutation pressure with a focused Miri/model proof of the byte-lifetime shape",
                    "stop_line": "stop before broadening into unrelated unsafe sites"
                },
                "bun-ub-pr-body": {
                    "audience": "upstream maintainer",
                    "candidate_id": "R4R2-S001"
                },
                "bun-ub-ledger-note": {
                    "audience": "Bun burndown ledger maintainer",
                    "candidate_id": "R4R2-S001"
                },
                "bun-ub-review-map": {
                    "audience": "reviewer deciding what to inspect first",
                    "candidate_id": "R4R2-S001"
                },
                "bun-ub-next-pick": {
                    "audience": "lane coordinator",
                    "candidate_id": "R4R2-S001"
                }
            }
        });

        let err = err_text(check_tokmd_preset_inputs(
            &entry,
            &expected,
            &manual_repair_queue_entry_projection(),
            "tokmd-packets.json packets[0]",
        ))?;

        assert!(err.contains("stop_line"), "{err}");
        assert!(err.contains("stop at PR aperture"), "{err}");
        assert!(
            err.contains(
                "TextDecoder shared-byte snapshot only; do not rewrite unrelated encodings"
            ),
            "{err}"
        );
        Ok(())
    }

    #[test]
    fn tokmd_stable_byte_seed_rejects_safe_js_caller_projection_drift() -> Result<(), String> {
        let expected = stable_byte_candidate_projection();
        let mut seed = stable_byte_seed_projection();
        seed["safe_js_caller"] = serde_json::json!("Wrong safe JS caller route");

        let err = err_text(check_tokmd_stable_byte_seed(
            &seed,
            &expected,
            "tokmd-packets.json packets[0]",
        ))?;

        assert!(err.contains("safe_js_caller"), "{err}");
        assert!(err.contains("stable_byte.source"), "{err}");
        assert!(err.contains("Wrong safe JS caller route"), "{err}");
        Ok(())
    }

    #[test]
    fn tokmd_stable_byte_seed_rejects_manual_candidate_pr_aperture_projection_drift()
    -> Result<(), String> {
        let expected = stable_byte_candidate_projection();
        let mut seed = stable_byte_seed_projection();
        seed["manual_candidate_pr_aperture"] =
            serde_json::json!("Wrong broad TextDecoder and S3 bundle");

        let err = err_text(check_tokmd_stable_byte_seed(
            &seed,
            &expected,
            "tokmd-packets.json packets[0]",
        ))?;

        assert!(err.contains("manual_candidate_pr_aperture"), "{err}");
        assert!(err.contains("pr_aperture"), "{err}");
        assert!(err.contains("Wrong broad"), "{err}");
        Ok(())
    }

    #[test]
    fn tokmd_packet_rejects_not_imported_limitation_when_seed_is_projected() -> Result<(), String> {
        let expected = stable_byte_candidate_projection();
        let entry = serde_json::json!({
            "ledger_state_limitation": "ledger state is packet-local manual candidate metadata; external seed ledger rows are not imported",
            "stable_byte_seed": stable_byte_seed_projection(),
        });

        let err = err_text(check_tokmd_ledger_state_limitation(
            &entry,
            &expected,
            "tokmd-packets.json packets[0]",
        ))?;

        assert!(
            err.contains("external seed ledger rows are not imported"),
            "{err}"
        );
        assert!(err.contains("stable_byte_seed is projected"), "{err}");
        Ok(())
    }

    #[test]
    fn review_kit_stable_byte_seed_rejects_rust_native_sink_projection_drift() -> Result<(), String>
    {
        let expected = stable_byte_candidate_projection();
        let mut seed = stable_byte_seed_projection();
        seed["rust_native_sink"] =
            serde_json::json!("src/runtime/webcore/Wrong.rs slice materialization");

        let err = err_text(check_review_kit_stable_byte_seed(
            &seed,
            &expected,
            "review-kit.json handoff manual_candidates candidate_queue[0]",
        ))?;

        assert!(err.contains("rust_native_sink"), "{err}");
        assert!(err.contains("stable_byte.sink"), "{err}");
        assert!(err.contains("Wrong.rs"), "{err}");
        Ok(())
    }

    #[test]
    fn review_kit_stable_byte_seed_rejects_pr_aperture_consistency_drift() -> Result<(), String> {
        let expected = stable_byte_candidate_projection();
        let mut seed = stable_byte_seed_projection();
        seed["candidate_consistency"]["suggested_first_pr_has_manual_candidate_pr_aperture"] =
            serde_json::json!(false);

        let err = err_text(check_review_kit_stable_byte_seed(
            &seed,
            &expected,
            "review-kit.json handoff manual_candidates candidate_queue[0]",
        ))?;

        assert!(
            err.contains("suggested_first_pr_has_manual_candidate_pr_aperture"),
            "{err}"
        );
        Ok(())
    }
}
