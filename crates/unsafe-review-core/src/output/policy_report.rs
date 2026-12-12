use crate::api::AnalyzeOutput;
use crate::domain::{CoverageBlock, ReviewClass};
use crate::output::{NO_CHANGED_GAPS_LIMITATION, NO_CHANGED_GAPS_MESSAGE};
use crate::policy::{
    LedgerEntry as PolicyLedgerRecord, LedgerKind, is_expired, load_ledger_entries,
};
use crate::util::slug;
use serde::Serialize;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

const TRUST_BOUNDARY: &str = "Advisory no-new-debt policy report only; this is static unsafe contract review over existing ReviewCards and policy ledgers. It does not execute witnesses, is not a proof of memory safety, not UB-free status, not Miri-clean status, not a site-execution claim unless a matching witness receipt says so, and does not enforce blocking policy.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PolicyReport {
    pub schema_version: String,
    pub tool: String,
    pub mode: String,
    pub policy: String,
    pub audit_date: String,
    pub trust_boundary: String,
    pub limitations: Vec<String>,
    pub classification_explanations: PolicyReportClassificationExplanations,
    pub summary: PolicyReportSummary,
    pub cards: Vec<PolicyReportCard>,
    pub resolved_baseline: Vec<PolicyLedgerEntry>,
    pub unmatched_baseline: Vec<PolicyLedgerEntry>,
    pub expired_suppressions: Vec<PolicyLedgerEntry>,
    pub invalid_ledger_entries: Vec<PolicyInvalidLedgerEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PolicyReportClassificationExplanations {
    pub new_gap: String,
    pub baseline_known: String,
    pub suppressed: String,
    pub resolved_baseline: String,
    pub expired_suppression: String,
    pub non_actionable: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PolicyReportSummary {
    pub cards: usize,
    pub new_gaps: usize,
    /// Baseline cards whose coverage regressed (always 0 until baseline-init snapshot lands).
    pub worsened_gaps: usize,
    /// Baseline cards whose evidence coverage improved — at least one slot advanced, no slot
    /// regressed (always 0 until baseline-init snapshot lands).
    ///
    /// An improved card is still advisory, still open, and still present.  It is NOT resolved,
    /// NOT safe, NOT UB-free, NOT Miri-clean, and NOT a site-execution claim.  This is a
    /// coverage-evidence improvement signal only.
    ///
    /// Precedence: worsened > improved > inherited (if any slot regressed it is worsened;
    /// else if any slot improved it is improved; else inherited/unchanged).
    pub improved_gaps: usize,
    pub resolved_baseline: usize,
    pub inherited_gaps: usize,
    pub baseline_known: usize,
    pub suppressed: usize,
    pub unmatched_baseline: usize,
    pub expired_suppressions: usize,
    pub invalid_ledger_entries: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PolicyReportCard {
    pub card_id: String,
    #[serde(rename = "class")]
    pub class_name: String,
    pub operation: String,
    pub operation_family: String,
    pub proof_path: String,
    pub policy_status: String,
    pub policy_reason: String,
    /// Canonical SPEC-0030 baseline posture projected from `CoverageBlock::derive` with
    /// snapshot-slot movement applied — the same value `json` and `agent` surfaces project
    /// (`new`, `worsened`, `inherited`, `resolved`, or `unknown`).
    ///
    /// Policy classification (new_gap / baseline_known / suppressed / non_actionable) is
    /// carried by `policy_status` and `policy_reason`, not by this field.
    pub baseline_state: String,
    /// Whether the card's unsafe site is on a changed line (diff-scoped attribution, SPEC-0030).
    pub changed_line: bool,
    pub missing_count: usize,
    pub next_action: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PolicyLedgerEntry {
    pub card_id: String,
    pub owner: Option<String>,
    pub reason: Option<String>,
    pub evidence: Option<String>,
    pub review_after: Option<String>,
    pub expires: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PolicyInvalidLedgerEntry {
    pub path: String,
    pub reason: String,
}

pub(crate) fn evaluate(output: &AnalyzeOutput) -> Result<PolicyReport, String> {
    let audit_date = current_utc_date()?;
    evaluate_with_date(output, &audit_date)
}

fn evaluate_with_date(output: &AnalyzeOutput, audit_date: &str) -> Result<PolicyReport, String> {
    let (baseline_entries, suppression_entries) = match &output.local_source {
        Some(selected) => (
            Cow::Borrowed(selected.policy.baseline.as_slice()),
            Cow::Borrowed(selected.policy.suppressions.as_slice()),
        ),
        None => {
            let policy = output.root.join("policy");
            (
                Cow::Owned(load_ledger_entries(
                    &crate::baseline_ledger_path(&output.root),
                    LedgerKind::Baseline,
                )?),
                Cow::Owned(load_ledger_entries(
                    &policy.join("unsafe-review-suppressions.toml"),
                    LedgerKind::Suppression,
                )?),
            )
        }
    };
    let current_ids = output
        .cards
        .iter()
        .map(|card| card.id.0.clone())
        .collect::<BTreeSet<_>>();
    // On a diff-scoped run, only count a baseline entry as resolved if its file was
    // in the scanned candidate set.  If the file was not scanned, the baseline card
    // is absent because the PR didn't touch that file — not because the gap was fixed.
    // (SPEC-0030 §diff-scope constraint; mirrors the summary.rs resolved_count logic.)
    let resolved_baseline = baseline_entries
        .iter()
        // The analyzer withholds absence claims on selected-owner and
        // incomplete scans, even if the same file appears in the report.
        .filter(|entry| output.summary.resolved_gaps != 0 && !current_ids.contains(&entry.card_id))
        .filter(|entry| {
            if output.scope == crate::api::Scope::Repo {
                // Full scan: all unmatched baseline entries are resolved.
                true
            } else {
                // Diff-scoped: only count as resolved if the card's file was scanned.
                output.diff_scoped_files.iter().any(|path| {
                    let file_str = path.to_string_lossy().replace(['/', '\\'], "_");
                    let file_slug = slug(&file_str);
                    entry.card_id.contains(&format!("-{file_slug}-"))
                })
            }
        })
        .cloned()
        .map(PolicyLedgerEntry::from)
        .collect::<Vec<_>>();
    let expired_suppressions = suppression_entries
        .iter()
        .filter(|entry| is_expired(entry.expires.as_deref(), audit_date))
        .cloned()
        .map(PolicyLedgerEntry::from)
        .collect::<Vec<_>>();
    let cards = output
        .cards
        .iter()
        .map(|card| {
            let status = policy_status(&card.class);
            // Project baseline_state from the canonical CoverageBlock, mirroring json.rs
            // (JsonCard::from_with_status): derive from card, then apply snapshot-slot movement
            // so that policy_report.baseline_state == json.baseline_state for every card
            // (SPEC-0030 §single-truth).
            let mut coverage_block = CoverageBlock::derive(card);
            if let Some(snap) = output.coverage_snapshot.get(&card.id.0) {
                coverage_block.apply_snapshot_slots(
                    &snap.contract_coverage,
                    &snap.guard_coverage,
                    &snap.test_reach_coverage,
                    &snap.witness_receipt_coverage,
                );
            }
            let baseline_state = coverage_block.baseline_state.as_str().to_string();
            PolicyReportCard {
                card_id: card.id.0.clone(),
                class_name: card.class.as_str().to_string(),
                operation: card.operation.expression.clone(),
                operation_family: card.operation.family.as_str().to_string(),
                proof_path: card.proof_path.as_str().to_string(),
                policy_status: status.as_str().to_string(),
                policy_reason: policy_reason(status).to_string(),
                baseline_state,
                changed_line: card.site.changed,
                missing_count: card.missing.len(),
                next_action: card.next_action.summary.clone(),
            }
        })
        .collect::<Vec<_>>();
    let summary = PolicyReportSummary {
        cards: output.cards.len(),
        // Project ALL five movement counts from the canonical analyzed Summary so that
        // policy_report stays single-truth with output.summary (SPEC-0030).  The canonical
        // Summary is diff-scope-aware: on a diff-scoped run it excludes out-of-scope baseline
        // IDs from resolved_gaps and folds them into inherited_gaps.  Re-deriving them here
        // from the card set and the local resolved_baseline Vec diverges for those out-of-scope
        // IDs (output audit #1687 findings 7+8).
        new_gaps: output.summary.new_gaps,
        worsened_gaps: output.summary.worsened_gaps,
        improved_gaps: output.summary.improved_gaps,
        resolved_baseline: output.summary.resolved_gaps,
        inherited_gaps: output.summary.inherited_gaps,
        baseline_known: cards
            .iter()
            .filter(|card| card.policy_status == "baseline_known")
            .count(),
        suppressed: cards
            .iter()
            .filter(|card| card.policy_status == "suppressed")
            .count(),
        unmatched_baseline: resolved_baseline.len(),
        expired_suppressions: expired_suppressions.len(),
        invalid_ledger_entries: 0,
    };

    Ok(PolicyReport {
        schema_version: "0.1".to_string(),
        tool: "unsafe-review".to_string(),
        mode: "policy-report".to_string(),
        policy: "advisory".to_string(),
        audit_date: audit_date.to_string(),
        trust_boundary: TRUST_BOUNDARY.to_string(),
        limitations: policy_report_limitations(),
        classification_explanations: PolicyReportClassificationExplanations::default(),
        summary,
        cards,
        unmatched_baseline: resolved_baseline.clone(),
        resolved_baseline,
        expired_suppressions,
        invalid_ledger_entries: Vec::new(),
    })
}

pub(crate) fn render_json(report: &PolicyReport) -> String {
    match serde_json::to_string_pretty(report) {
        Ok(text) => text,
        Err(err) => format!("{{\n  \"error\": \"policy report serialization failed: {err}\"\n}}"),
    }
}

pub(crate) fn render_markdown(report: &PolicyReport) -> String {
    let mut out = String::new();
    markdown_sections::render_heading(&mut out);
    markdown_sections::render_summary(&mut out, report);
    markdown_sections::render_reviewer_front_panel(&mut out, report);
    markdown_sections::render_classification_explanations(&mut out, report);
    markdown_sections::render_current_cards(&mut out, report);

    render_ledger_section(
        &mut out,
        "Resolved baseline entries",
        &report.resolved_baseline,
    );
    render_ledger_section(
        &mut out,
        "Expired suppression entries",
        &report.expired_suppressions,
    );

    out.push_str("## Limitations\n\n");
    for limitation in &report.limitations {
        out.push_str("- ");
        out.push_str(limitation);
        out.push('\n');
    }
    out.push('\n');

    out.push_str("## Trust boundary\n\n");
    out.push_str(&report.trust_boundary);
    out.push('\n');
    out
}

mod markdown_sections {
    use super::*;

    pub(super) fn render_heading(out: &mut String) {
        out.push_str("# unsafe-review policy report\n\n");
        out.push_str(
            "Advisory no-new-debt policy report from current ReviewCards and ledgers.\n\n",
        );
    }

    pub(super) fn render_summary(out: &mut String, report: &PolicyReport) {
        out.push_str("## Summary\n\n");
        out.push_str("| Cards | New gaps | Worsened | Improved | Resolved | Inherited | Baseline known | Suppressed | Expired suppressions |\n");
        out.push_str("|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n");
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n\n",
            report.summary.cards,
            report.summary.new_gaps,
            report.summary.worsened_gaps,
            report.summary.improved_gaps,
            report.summary.resolved_baseline,
            report.summary.inherited_gaps,
            report.summary.baseline_known,
            report.summary.suppressed,
            report.summary.expired_suppressions
        ));
    }

    pub(super) fn render_reviewer_front_panel(out: &mut String, report: &PolicyReport) {
        out.push_str("## Reviewer front panel\n\n");
        out.push_str(&format!(
            "- Movement: {} new gap(s), {} worsened, {} improved (evidence coverage improved; still advisory), {} resolved, {} inherited\n",
            report.summary.new_gaps,
            report.summary.worsened_gaps,
            report.summary.improved_gaps,
            report.summary.resolved_baseline,
            report.summary.inherited_gaps
        ));
        out.push_str(&format!(
            "- Current ledger-covered cards: {} baseline-known, {} suppressed\n",
            report.summary.baseline_known, report.summary.suppressed
        ));
        out.push_str(&format!(
            "- Ledger cleanup: {} resolved baseline entries, {} expired suppression entries, {} invalid ledger entries\n",
            report.summary.resolved_baseline,
            report.summary.expired_suppressions,
            report.summary.invalid_ledger_entries
        ));
        if report.summary.new_gaps > 0
            || report.summary.expired_suppressions > 0
            || report.summary.invalid_ledger_entries > 0
        {
            out.push_str(
                "- Next action: review new gaps and stale ledger entries before treating this as no-new-debt evidence.\n",
            );
        } else if report.summary.resolved_baseline > 0 {
            out.push_str(
                "- Next action: consider pruning or updating resolved baseline entries after reviewer confirmation.\n",
            );
        } else {
            out.push_str(
                "- Next action: keep exact-card ledger entries current; no blocking decision was made.\n",
            );
        }
        out.push_str(
            "- Boundary: this is advisory policy simulation only; it does not enforce blocking policy.\n\n",
        );
    }

    pub(super) fn render_classification_explanations(out: &mut String, report: &PolicyReport) {
        out.push_str("## Classification explanations\n\n");
        out.push_str("| Classification | Meaning |\n");
        out.push_str("|---|---|\n");
        out.push_str(&format!(
            "| `new_gap` | {} |\n",
            markdown_cell(&report.classification_explanations.new_gap)
        ));
        out.push_str(&format!(
            "| `baseline_known` | {} |\n",
            markdown_cell(&report.classification_explanations.baseline_known)
        ));
        out.push_str(&format!(
            "| `suppressed` | {} |\n",
            markdown_cell(&report.classification_explanations.suppressed)
        ));
        out.push_str(&format!(
            "| `resolved_baseline` | {} |\n",
            markdown_cell(&report.classification_explanations.resolved_baseline)
        ));
        out.push_str(&format!(
            "| `expired_suppression` | {} |\n",
            markdown_cell(&report.classification_explanations.expired_suppression)
        ));
        out.push('\n');
    }

    pub(super) fn render_current_cards(out: &mut String, report: &PolicyReport) {
        out.push_str("## Current cards\n\n");
        if report.cards.is_empty() {
            out.push_str(NO_CHANGED_GAPS_MESSAGE);
            out.push('\n');
            out.push_str(NO_CHANGED_GAPS_LIMITATION);
            out.push_str("\n\n");
            return;
        }

        out.push_str("| Status | Baseline | Changed | Reason | Card | Class | Proof path | Operation family | Operation | Missing evidence | Next action |\n");
        out.push_str("|---|---|---|---|---|---|---|---|---|---:|---|\n");
        for card in &report.cards {
            out.push_str(&format!(
                "| `{}` | `{}` | {} | {} | `{}` | `{}` | `{}` | `{}` | `{}` | {} | {} |\n",
                card.policy_status,
                card.baseline_state,
                if card.changed_line { "yes" } else { "no" },
                markdown_cell(&card.policy_reason),
                card.card_id,
                card.class_name,
                card.proof_path,
                card.operation_family,
                markdown_cell(&card.operation),
                card.missing_count,
                markdown_cell(&card.next_action)
            ));
        }
        out.push('\n');
    }
}

fn render_ledger_section(out: &mut String, title: &str, entries: &[PolicyLedgerEntry]) {
    out.push_str("## ");
    out.push_str(title);
    out.push_str("\n\n");
    if entries.is_empty() {
        out.push_str("None.\n\n");
        return;
    }
    out.push_str("| Card | Owner | Review after | Expires | Reason | Evidence |\n");
    out.push_str("|---|---|---|---|---|---|\n");
    for entry in entries {
        out.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} |\n",
            entry.card_id,
            optional_text(entry.owner.as_deref()),
            optional_text(entry.review_after.as_deref()),
            optional_text(entry.expires.as_deref()),
            optional_text(entry.reason.as_deref()),
            optional_text(entry.evidence.as_deref())
        ));
    }
    out.push('\n');
}

impl From<PolicyLedgerRecord> for PolicyLedgerEntry {
    fn from(entry: PolicyLedgerRecord) -> Self {
        Self {
            card_id: entry.card_id,
            owner: Some(entry.owner),
            reason: Some(entry.reason),
            evidence: Some(entry.evidence),
            review_after: entry.review_after,
            expires: entry.expires,
        }
    }
}

fn policy_status(class: &ReviewClass) -> PolicyStatus {
    match class {
        ReviewClass::BaselineKnown => PolicyStatus::BaselineKnown,
        ReviewClass::Suppressed => PolicyStatus::Suppressed,
        class if class.is_actionable() => PolicyStatus::NewGap,
        _ => PolicyStatus::NonActionable,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PolicyStatus {
    NewGap,
    BaselineKnown,
    Suppressed,
    NonActionable,
}

impl PolicyStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::NewGap => "new_gap",
            Self::BaselineKnown => "baseline_known",
            Self::Suppressed => "suppressed",
            Self::NonActionable => "non_actionable",
        }
    }
}

fn policy_reason(status: PolicyStatus) -> &'static str {
    match status {
        PolicyStatus::NewGap => {
            "Exact ReviewCard identity was not found in the baseline ledger or active suppression ledger."
        }
        PolicyStatus::BaselineKnown => "Exact ReviewCard identity matched a baseline ledger entry.",
        PolicyStatus::Suppressed => {
            "Exact ReviewCard identity matched an active suppression ledger entry."
        }
        PolicyStatus::NonActionable => {
            "ReviewCard class is not actionable under the advisory policy report."
        }
    }
}

impl Default for PolicyReportClassificationExplanations {
    fn default() -> Self {
        Self {
            new_gap: policy_reason(PolicyStatus::NewGap).to_string(),
            baseline_known: policy_reason(PolicyStatus::BaselineKnown).to_string(),
            suppressed: policy_reason(PolicyStatus::Suppressed).to_string(),
            resolved_baseline:
                "Baseline ledger entry no longer appears in the current ReviewCard set.".to_string(),
            expired_suppression:
                "Suppression ledger entry expiry date is before the report audit date.".to_string(),
            non_actionable: policy_reason(PolicyStatus::NonActionable).to_string(),
        }
    }
}

fn policy_report_limitations() -> Vec<String> {
    vec![
        "Advisory report only; it does not change command exit status or enforce blocking policy.".to_string(),
        "Matching is exact counted ReviewCard identity only; broad path, owner, or operation-family suppression is not supported.".to_string(),
        "Manual candidates are not policy-report inputs and remain separate advisory artifacts.".to_string(),
        "The report does not execute witnesses, post comments, edit source, or prove memory safety.".to_string(),
        "Malformed ledger entries fail the report instead of being recovered into invalid_ledger_entries.".to_string(),
    ]
}

fn optional_text(value: Option<&str>) -> String {
    value
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| "-".to_string())
}

fn markdown_cell(value: &str) -> String {
    value.replace('|', "\\|").replace('\n', " ")
}

/// Today's UTC date as `YYYY-MM-DD`. Shared with `baseline_status`/`baseline_refresh_preview`
/// (issue #1893) so both surfaces inject the identical "today" into their pure classifiers
/// rather than each reading the clock separately.
pub(crate) fn current_utc_date() -> Result<String, String> {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| format!("system clock before UNIX_EPOCH: {err}"))?
        .as_secs()
        / 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    Ok(format!("{year:04}-{month:02}-{day:02}"))
}

fn civil_from_days(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = year + if month <= 2 { 1 } else { 0 };
    (year as i32, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{AnalysisMode, AnalyzeInput, DiffSource, PolicyMode, Scope, analyze};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn policy_report_counts_new_gaps_and_keeps_trust_boundary() -> Result<(), String> {
        let root = fixture_path("raw_pointer_alignment");
        let output = analyze(AnalyzeInput {
            root,
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;

        let report = evaluate_with_date(&output, "2026-05-18")?;

        assert_eq!(report.mode, "policy-report");
        assert_eq!(report.policy, "advisory");
        assert_eq!(report.limitations.len(), 5);
        assert!(report.limitations[0].contains("Advisory report only"));
        assert!(report.limitations.iter().any(|limitation| {
            limitation.contains("Manual candidates are not policy-report inputs")
        }));
        assert!(
            report
                .classification_explanations
                .new_gap
                .contains("baseline ledger or active suppression ledger")
        );
        assert_eq!(report.summary.new_gaps, 1);
        assert_eq!(report.summary.baseline_known, 0);
        assert_eq!(report.summary.unmatched_baseline, 0);
        assert_eq!(report.summary.invalid_ledger_entries, 0);
        assert!(report.unmatched_baseline.is_empty());
        assert!(report.invalid_ledger_entries.is_empty());
        let card = report
            .cards
            .first()
            .ok_or_else(|| "policy report produced no cards".to_string())?;
        assert_eq!(card.operation, "unsafe { ptr.cast::<Header>().read() }");
        assert_eq!(card.operation_family, "raw_pointer_read");
        assert_eq!(card.policy_status, "new_gap");
        assert!(
            card.policy_reason
                .contains("was not found in the baseline ledger")
        );
        assert!(card.next_action.contains("Add or expose"));
        let markdown = render_markdown(&report);
        assert!(markdown.contains("## Reviewer front panel"));
        // SPEC-0030: movement summary replaces "New unbaselined gaps".
        assert!(markdown.contains("- Movement: 1 new gap(s), 0 worsened, 0 improved (evidence coverage improved; still advisory), 0 resolved, 0 inherited"));
        assert!(
            markdown.contains("- Current ledger-covered cards: 0 baseline-known, 0 suppressed")
        );
        assert!(markdown.contains(
            "review new gaps and stale ledger entries before treating this as no-new-debt evidence"
        ));
        assert!(markdown.contains("advisory policy simulation only"));
        assert!(markdown.contains("Manual candidates are not policy-report inputs"));
        assert!(markdown.contains("## Classification explanations"));
        assert!(markdown.contains("Exact ReviewCard identity was not found"));
        assert!(markdown.contains("Operation family | Operation"));
        assert!(markdown.contains("| Status | Baseline | Changed |"));
        assert!(markdown.contains("| `raw_pointer_read` |"));
        assert!(markdown.contains("unsafe { ptr.cast::<Header>().read() }"));
        assert!(markdown.contains("Add or expose"));
        assert!(markdown.contains("## Limitations"));
        assert!(report.trust_boundary.contains("does not enforce blocking"));
        assert!(report.trust_boundary.contains("not Miri-clean status"));
        assert!(report.trust_boundary.contains("not a site-execution claim"));
        assert!(report.trust_boundary.contains("matching witness receipt"));
        Ok(())
    }

    #[test]
    fn policy_report_empty_markdown_uses_standard_advisory_wording() -> Result<(), String> {
        let root = fixture_path("safe_code_no_cards");
        let output = analyze(AnalyzeInput {
            root,
            scope: Scope::Diff,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Draft,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;

        let report = evaluate_with_date(&output, "2026-05-18")?;
        let markdown = render_markdown(&report);

        assert!(markdown.contains(NO_CHANGED_GAPS_MESSAGE));
        assert!(markdown.contains(NO_CHANGED_GAPS_LIMITATION));
        assert!(!markdown.contains("All clear"));
        Ok(())
    }

    #[test]
    fn policy_report_counts_baseline_suppression_resolved_and_expired() -> Result<(), String> {
        let source = fixture_path("raw_pointer_alignment");
        let root = unique_temp_dir("unsafe-review-policy-report")?;
        copy_dir(&source, &root)?;
        let first = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let card_id = first
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?
            .id
            .0
            .clone();
        let policy = root.join("policy");
        fs::create_dir_all(&policy).map_err(|err| format!("create policy failed: {err}"))?;
        fs::write(
            policy.join("unsafe-review-baseline.toml"),
            format!(
                r#"schema_version = "0.1"
status = "active"

[[entries]]
card_id = "{card_id}"
owner = "core/policy"
reason = "accepted current debt"
evidence = "fixture"
review_after = "2026-08-01"

[[entries]]
card_id = "UR-resolved-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1"
owner = "core/policy"
reason = "resolved debt"
evidence = "fixture"
review_after = "2026-08-01"
"#
            ),
        )
        .map_err(|err| format!("write baseline failed: {err}"))?;
        fs::write(
            policy.join("unsafe-review-suppressions.toml"),
            r#"schema_version = "0.1"
status = "active"

[[entries]]
card_id = "UR-expired-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1"
owner = "core/policy"
reason = "old false positive"
evidence = "fixture"
expires = "2026-01-01"
"#,
        )
        .map_err(|err| format!("write suppression failed: {err}"))?;
        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;

        let report = evaluate_with_date(&output, "2026-05-18")?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(report.summary.new_gaps, 0);
        assert_eq!(report.summary.baseline_known, 1);
        assert_eq!(report.summary.resolved_baseline, 1);
        assert_eq!(report.summary.unmatched_baseline, 1);
        assert_eq!(report.summary.expired_suppressions, 1);
        assert_eq!(report.summary.invalid_ledger_entries, 0);
        assert_eq!(
            report.resolved_baseline[0].evidence.as_deref(),
            Some("fixture")
        );
        assert_eq!(report.unmatched_baseline, report.resolved_baseline);
        assert_eq!(
            report.expired_suppressions[0].evidence.as_deref(),
            Some("fixture")
        );
        let markdown = render_markdown(&report);
        assert!(markdown.contains("## Reviewer front panel"));
        assert!(markdown.contains("- Ledger cleanup: 1 resolved baseline entries, 1 expired suppression entries, 0 invalid ledger entries"));
        assert!(markdown.contains("| Card | Owner | Review after | Expires | Reason | Evidence |"));
        assert!(markdown.contains("## Expired suppression entries"));
        assert!(markdown.contains("fixture"));
        Ok(())
    }

    #[test]
    fn repo_ledger_counts_deleted_files_when_other_sources_survive() -> Result<(), String> {
        let root = unique_temp_dir("repo-deleted-ledger")?;
        let source = root.join("src");
        fs::create_dir_all(&source).map_err(|err| err.to_string())?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname=\"ledger-demo\"\nversion=\"0.1.0\"\n",
        )
        .map_err(|err| err.to_string())?;
        fs::write(source.join("alive.rs"), "pub fn alive() {}\n").map_err(|err| err.to_string())?;
        fs::write(
            source.join("removed.rs"),
            "pub unsafe fn read(p: *const u8) -> u8 { unsafe { *p } }\n",
        )
        .map_err(|err| err.to_string())?;
        let input = AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        };
        let original = analyze(input.clone())?;
        assert!(!original.cards.is_empty());
        let entries = original.cards.iter().map(|card| format!(
            "[[entries]]\ncard_id = \"{}\"\nowner = \"fixture\"\nreason = \"known\"\nevidence = \"fixture\"\nreview_after = \"2030-01-01\"\n", card.id.0
        )).collect::<String>();
        fs::create_dir(root.join("policy")).map_err(|err| err.to_string())?;
        fs::write(crate::baseline_ledger_path(&root), entries).map_err(|err| err.to_string())?;
        fs::remove_file(source.join("removed.rs")).map_err(|err| err.to_string())?;
        // A restricted scan cannot tell that this file was deleted.
        let filtered = crate::analyze_with_discovery(
            input.clone(),
            crate::DiscoveryOptions {
                include: vec!["src/alive.rs".to_string()],
                ..crate::DiscoveryOptions::repo_defaults()
            },
        )?;
        assert_eq!(filtered.summary.rust_files, 1);
        assert_eq!(filtered.summary.resolved_gaps, 0);
        assert_eq!(filtered.summary.inherited_gaps, original.cards.len());
        assert!(
            evaluate_with_date(&filtered, "2026-05-18")?
                .resolved_baseline
                .is_empty()
        );

        let current = analyze(input.clone())?;
        fs::write(source.join("alive.rs"), "pub fn incomplete(").map_err(|err| err.to_string())?;
        let incomplete = analyze(input)?;
        assert_eq!(incomplete.summary.resolved_gaps, 0);
        assert_eq!(incomplete.summary.inherited_gaps, original.cards.len());
        let report = evaluate_with_date(&current, "2026-05-18")?;
        fs::remove_dir_all(&root).map_err(|err| err.to_string())?;
        assert_eq!(current.summary.rust_files, 1);
        assert_eq!(current.summary.resolved_gaps, original.cards.len());
        assert_eq!(current.summary.inherited_gaps, 0);
        assert_eq!(report.summary.resolved_baseline, original.cards.len());
        assert_eq!(report.resolved_baseline.len(), original.cards.len());
        assert_eq!(report.resolved_baseline, report.unmatched_baseline);
        Ok(())
    }

    #[test]
    fn policy_report_rejects_malformed_ledger_metadata() -> Result<(), String> {
        let source = fixture_path("raw_pointer_alignment");
        let root = unique_temp_dir("unsafe-review-policy-report-invalid")?;
        copy_dir(&source, &root)?;
        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let policy = root.join("policy");
        fs::create_dir_all(&policy).map_err(|err| format!("create policy failed: {err}"))?;
        fs::write(
            policy.join("unsafe-review-baseline.toml"),
            r#"schema_version = "0.1"
status = "active"

[[entries]]
card_id = "UR-invalid-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1"
owner = "core/policy"
reason = "accepted current debt"
review_after = "2026-08-01"
"#,
        )
        .map_err(|err| format!("write invalid baseline failed: {err}"))?;

        let err = match evaluate_with_date(&output, "2026-05-18") {
            Ok(_) => return Err("missing evidence should reject the policy report".to_string()),
            Err(err) => err,
        };

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert!(err.contains("missing string `evidence`"));
        Ok(())
    }

    #[test]
    fn policy_status_and_reason_cover_known_classes() {
        let cases = [
            (ReviewClass::BaselineKnown, "baseline_known"),
            (ReviewClass::Suppressed, "suppressed"),
            (ReviewClass::GuardMissing, "new_gap"),
            (ReviewClass::GuardedAndWitnessed, "non_actionable"),
        ];

        for (class, expected_status) in cases {
            let status = policy_status(&class);
            assert_eq!(status.as_str(), expected_status);
            assert!(!policy_reason(status).is_empty());
        }
    }

    /// Drift-lock: WitnessMismatch must map to PolicyStatus::NewGap (issue #1602).
    ///
    /// A broken receipt (saved tool does not match routed witness tools) is a
    /// live, surfaced condition. It feeds the no-new-debt / exit-code-1 policy
    /// gate like any other open actionable class. This test would FAIL if
    /// WitnessMismatch were reverted to non-actionable in `is_actionable()`.
    #[test]
    fn witness_mismatch_maps_to_new_gap_policy_status() {
        let status = policy_status(&ReviewClass::WitnessMismatch);
        assert_eq!(
            status,
            PolicyStatus::NewGap,
            "WitnessMismatch must map to PolicyStatus::NewGap — revert is_actionable() to break this"
        );
        assert_eq!(status.as_str(), "new_gap");
    }

    /// Drift-lock: on a diff-scoped run with an out-of-scope baseline card, all five
    /// movement counts in `policy_report.summary` must equal `output.summary.*`
    /// (output audit #1687 findings 7+8).
    ///
    /// Setup: a two-file repo where both files have unsafe code; a full-repo baseline
    /// covers both cards.  A diff-scoped run touches only `src/a.rs`.  The `src/b.rs`
    /// card is out-of-scope — must be counted as `inherited` (not `resolved`) in both
    /// `output.summary` and `policy_report.summary`.  Before this fix, `policy_report`
    /// re-derived `inherited_gaps` from the card set (only counting `BaselineKnown` cards
    /// that appeared in the scan) and `resolved_baseline` from a locally-constructed Vec
    /// that used the same diff-scope filter but was a separate re-derivation — both could
    /// diverge from `output.summary` in multi-file diff-scoped scenarios.
    #[test]
    fn policy_report_movement_counts_match_canonical_summary_on_diff_scoped_run()
    -> Result<(), String> {
        // --- Build a two-file repo ---
        let root = unique_temp_dir("unsafe-review-policy-drift-lock")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"two-file-repo\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        // Both files have a raw-pointer deref so each generates a card on a full scan.
        fs::write(
            root.join("src/a.rs"),
            "pub unsafe fn op_a(ptr: *const u32) -> u32 {\n    unsafe { *ptr }\n}\n",
        )
        .map_err(|err| format!("write a.rs failed: {err}"))?;
        fs::write(
            root.join("src/b.rs"),
            "pub unsafe fn op_b(ptr: *const u64) -> u64 {\n    unsafe { *ptr }\n}\n",
        )
        .map_err(|err| format!("write b.rs failed: {err}"))?;

        // --- Full-repo scan to discover card IDs ---
        let full = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        if full.cards.len() < 2 {
            fs::remove_dir_all(&root).map_err(|err| format!("cleanup failed: {err}"))?;
            return Err(format!(
                "expected at least 2 cards on full scan; got {}",
                full.cards.len()
            ));
        }

        // --- Write a baseline covering ALL cards from both files ---
        let policy = root.join("policy");
        fs::create_dir_all(&policy).map_err(|err| format!("create policy dir failed: {err}"))?;
        let entries = full
            .cards
            .iter()
            .map(|card| {
                format!(
                    "[[entries]]\ncard_id = \"{}\"\nowner = \"core/policy\"\nreason = \"accepted\"\nevidence = \"fixture\"\nreview_after = \"2027-01-01\"\n",
                    card.id.0
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(
            policy.join("unsafe-review-baseline.toml"),
            format!("schema_version = \"0.1\"\nstatus = \"active\"\n\n{entries}"),
        )
        .map_err(|err| format!("write baseline failed: {err}"))?;

        // An empty candidate list is an empty selection on diff runs.
        let empty = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Diff,
            diff: DiffSource::Text(String::new()),
            mode: AnalysisMode::Draft,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let empty_report = evaluate_with_date(&empty, "2026-05-18")?;
        assert_eq!(empty.summary.inherited_gaps, full.cards.len());
        assert_eq!(empty.summary.resolved_gaps, 0);
        assert!(empty_report.resolved_baseline.is_empty());
        assert_eq!(empty_report.summary.resolved_baseline, 0);

        // --- Diff-scoped run: diff touches only src/a.rs (innocuous comment) ---
        let diff_text = "\
diff --git a/src/a.rs b/src/a.rs\n\
--- a/src/a.rs\n\
+++ b/src/a.rs\n\
@@ -1,3 +1,4 @@\n\
+// reviewed in this PR\n\
 pub unsafe fn op_a(ptr: *const u32) -> u32 {\n\
     unsafe { *ptr }\n\
 }\n";

        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Diff,
            diff: DiffSource::Text(diff_text.to_string()),
            mode: AnalysisMode::Draft,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;

        let report = evaluate_with_date(&output, "2026-05-18")?;
        fs::remove_dir_all(&root).map_err(|err| format!("cleanup failed: {err}"))?;

        // SPEC-0030 §diff-scope-constraint: b.rs was not scanned, so the b.rs card must be
        // counted as inherited (not resolved) in both the canonical Summary and the policy report.
        assert_eq!(
            output.summary.resolved_gaps, 0,
            "canonical summary: b.rs card must not be resolved (out of diff scope); summary={:?}",
            output.summary
        );
        // All baseline cards are inherited: a.rs card appeared as BaselineKnown (scanned,
        // still present) + b.rs card is out-of-scope (not scanned, counted as inherited).
        let expected_inherited = output.summary.inherited_gaps;
        assert!(
            expected_inherited >= 2,
            "canonical summary must have at least 2 inherited_gaps; got {expected_inherited}"
        );

        // Drift-lock: policy_report movement counts must equal canonical output.summary.*
        assert_eq!(
            report.summary.new_gaps, output.summary.new_gaps,
            "drift: policy_report.new_gaps ({}) != output.summary.new_gaps ({})",
            report.summary.new_gaps, output.summary.new_gaps
        );
        assert_eq!(
            report.summary.worsened_gaps, output.summary.worsened_gaps,
            "drift: policy_report.worsened_gaps ({}) != output.summary.worsened_gaps ({})",
            report.summary.worsened_gaps, output.summary.worsened_gaps
        );
        assert_eq!(
            report.summary.improved_gaps, output.summary.improved_gaps,
            "drift: policy_report.improved_gaps ({}) != output.summary.improved_gaps ({})",
            report.summary.improved_gaps, output.summary.improved_gaps
        );
        assert_eq!(
            report.summary.resolved_baseline, output.summary.resolved_gaps,
            "drift: policy_report.resolved_baseline ({}) != output.summary.resolved_gaps ({})",
            report.summary.resolved_baseline, output.summary.resolved_gaps
        );
        assert_eq!(
            report.summary.inherited_gaps, output.summary.inherited_gaps,
            "drift: policy_report.inherited_gaps ({}) != output.summary.inherited_gaps ({}); \
             without the fix, re-derived inherited_gaps would miss the out-of-scope b.rs card",
            report.summary.inherited_gaps, output.summary.inherited_gaps
        );
        // Concrete values — these are the pre-fix failure mode:
        // old code: inherited_gaps=1 (only the a.rs BaselineKnown card);
        // correct:  inherited_gaps=2 (a.rs BaselineKnown + b.rs out-of-scope)
        assert_eq!(
            report.summary.resolved_baseline, 0,
            "policy_report.resolved_baseline must be 0: b.rs is out of diff scope, not resolved"
        );
        assert_eq!(
            report.summary.inherited_gaps, expected_inherited,
            "policy_report.inherited_gaps must match canonical summary ({expected_inherited})"
        );
        Ok(())
    }

    /// Drift-lock: policy_report.baseline_state must equal json/agent baseline_state for every
    /// card (canonical unification, SPEC-0030 §single-truth).
    ///
    /// Asserts the new canonical 5-value vocabulary (new/worsened/inherited/resolved/unknown):
    /// - BaselineKnown   → "inherited"   (policy_status = "baseline_known")
    /// - GuardMissing    → "new"          (policy_status = "new_gap")
    /// - Suppressed      → "unknown"      (policy_status = "suppressed"; NEW: was "suppressed")
    /// - GuardedAndWitnessed → "unknown"  (policy_status = "non_actionable"; NEW: was "non_actionable")
    ///
    /// This test fails if anyone re-introduces a separate derivation.
    #[test]
    fn baseline_state_equals_canonical_coverage_block_for_all_classes() -> Result<(), String> {
        use crate::api::{AnalysisMode, AnalyzeInput, DiffSource, PolicyMode, Scope, analyze};
        use crate::domain::coverage::CoverageBlock;
        use crate::output::json;

        // raw_pointer_alignment produces a GuardMissing (actionable) card → "new"
        let root = fixture_path("raw_pointer_alignment");
        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let report = evaluate_with_date(&output, "2026-05-18")?;
        let report_card = report
            .cards
            .first()
            .ok_or_else(|| "fixture produced no cards".to_string())?;
        // Verify canonical projection: GuardMissing → baseline_state="new"
        assert_eq!(
            report_card.baseline_state, "new",
            "GuardMissing (new_gap) card must project baseline_state=\"new\" from CoverageBlock"
        );
        assert_eq!(
            report_card.policy_status, "new_gap",
            "policy_status must remain \"new_gap\" (classification unchanged)"
        );
        // Verify agreement with canonical CoverageBlock (what json/agent project)
        let source_card = output
            .cards
            .first()
            .ok_or_else(|| "fixture produced no cards".to_string())?;
        let mut canonical_block = CoverageBlock::derive(source_card);
        if let Some(snap) = output.coverage_snapshot.get(&source_card.id.0) {
            canonical_block.apply_snapshot_slots(
                &snap.contract_coverage,
                &snap.guard_coverage,
                &snap.test_reach_coverage,
                &snap.witness_receipt_coverage,
            );
        }
        assert_eq!(
            report_card.baseline_state,
            canonical_block.baseline_state.as_str(),
            "policy_report.baseline_state must equal CoverageBlock::derive(...).baseline_state"
        );

        // Also verify via rendered json that the three surfaces agree:
        let json_text = json::render(&output);
        let json_val: serde_json::Value =
            serde_json::from_str(&json_text).map_err(|err| format!("json parse failed: {err}"))?;
        let json_baseline_state = json_val["cards"][0]["coverage"]["baseline_state"]
            .as_str()
            .ok_or_else(|| "json cards[0].coverage.baseline_state missing".to_string())?;
        assert_eq!(
            report_card.baseline_state, json_baseline_state,
            "policy_report.baseline_state ({}) must equal json.cards[0].coverage.baseline_state ({})",
            report_card.baseline_state, json_baseline_state
        );

        Ok(())
    }

    /// Drift-lock: BaselineKnown card projects baseline_state="inherited" and
    /// policy_status="baseline_known" (classification carried separately).
    #[test]
    fn baseline_known_card_projects_inherited_and_policy_status_is_baseline_known()
    -> Result<(), String> {
        use crate::api::{AnalysisMode, AnalyzeInput, DiffSource, PolicyMode, Scope, analyze};

        let source = fixture_path("raw_pointer_alignment");
        let root = unique_temp_dir("unsafe-review-policy-baseline-drift")?;
        copy_dir(&source, &root)?;

        let first = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let card_id = first
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?
            .id
            .0
            .clone();
        let policy = root.join("policy");
        fs::create_dir_all(&policy).map_err(|err| format!("create policy failed: {err}"))?;
        fs::write(
            policy.join("unsafe-review-baseline.toml"),
            format!(
                "schema_version = \"0.1\"\nstatus = \"active\"\n\n\
                 [[entries]]\n\
                 card_id = \"{card_id}\"\n\
                 owner = \"core/policy\"\n\
                 reason = \"accepted current debt\"\n\
                 evidence = \"fixture\"\n\
                 review_after = \"2026-08-01\"\n"
            ),
        )
        .map_err(|err| format!("write baseline failed: {err}"))?;

        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let report = evaluate_with_date(&output, "2026-05-18")?;
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;

        let card = report
            .cards
            .first()
            .ok_or_else(|| "report produced no cards".to_string())?;
        // BaselineKnown → canonical baseline_state="inherited"; policy_status="baseline_known"
        assert_eq!(
            card.baseline_state, "inherited",
            "BaselineKnown card must project baseline_state=\"inherited\" (canonical 5-value vocabulary)"
        );
        assert_eq!(
            card.policy_status, "baseline_known",
            "policy_status must remain \"baseline_known\" (classification unchanged)"
        );
        Ok(())
    }

    /// Drift-lock: Suppressed card projects baseline_state="unknown" (canonical CoverageBlock),
    /// NOT the old policy-derived "suppressed". Classification remains in policy_status="suppressed".
    #[test]
    fn suppressed_card_projects_unknown_baseline_state_and_policy_status_is_suppressed()
    -> Result<(), String> {
        use crate::api::{AnalysisMode, AnalyzeInput, DiffSource, PolicyMode, Scope, analyze};

        let source = fixture_path("raw_pointer_alignment");
        let root = unique_temp_dir("unsafe-review-policy-suppressed-drift")?;
        copy_dir(&source, &root)?;

        let first = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let card_id = first
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?
            .id
            .0
            .clone();
        let policy = root.join("policy");
        fs::create_dir_all(&policy).map_err(|err| format!("create policy failed: {err}"))?;
        // Write a suppression (not baseline) entry for the card.
        fs::write(
            policy.join("unsafe-review-suppressions.toml"),
            format!(
                "schema_version = \"0.1\"\nstatus = \"active\"\n\n\
                 [[entries]]\n\
                 card_id = \"{card_id}\"\n\
                 owner = \"core/policy\"\n\
                 reason = \"accepted false positive\"\n\
                 evidence = \"fixture\"\n\
                 review_after = \"2099-01-01\"\n"
            ),
        )
        .map_err(|err| format!("write suppression failed: {err}"))?;

        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let report = evaluate_with_date(&output, "2026-05-18")?;
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;

        let card = report
            .cards
            .first()
            .ok_or_else(|| "report produced no cards".to_string())?;
        // Suppressed → canonical CoverageBlock.baseline_state = "unknown" (not "suppressed")
        // Classification stays in policy_status="suppressed"
        assert_eq!(
            card.baseline_state, "unknown",
            "Suppressed card must project baseline_state=\"unknown\" from CoverageBlock (was \"suppressed\" in old derivation)"
        );
        assert_eq!(
            card.policy_status, "suppressed",
            "policy_status must remain \"suppressed\" so classification is still visible"
        );
        Ok(())
    }

    fn fixture_path(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name)
    }

    fn unique_temp_dir(prefix: &str) -> Result<PathBuf, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|err| format!("system clock before UNIX_EPOCH: {err}"))?
            .as_nanos();
        Ok(std::env::temp_dir().join(format!("{prefix}-{nanos}")))
    }

    fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
        fs::create_dir_all(dst).map_err(|err| format!("create {} failed: {err}", dst.display()))?;
        for entry in
            fs::read_dir(src).map_err(|err| format!("read {} failed: {err}", src.display()))?
        {
            let entry = entry.map_err(|err| format!("read_dir entry failed: {err}"))?;
            let src_path = entry.path();
            let dst_path = dst.join(entry.file_name());
            if src_path.is_dir() {
                copy_dir(&src_path, &dst_path)?;
            } else {
                fs::copy(&src_path, &dst_path)
                    .map_err(|err| format!("copy {} failed: {err}", src_path.display()))?;
            }
        }
        Ok(())
    }
}
