use crate::api::{Scope, Summary};
use crate::domain::coverage::CoverageBlock;
use crate::domain::{ReviewCard, ReviewClass, SourceRole};
use crate::policy::{PolicyState, SnapshotCoverage};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Summarize card counts and compute SPEC-0030 movement fields.
///
/// `scanned_sites` is the number of unsafe seams the scanner found in scope,
/// counted **before** any `max_cards` spread-selection cap is applied.  This
/// value is projected as `summary.unsafe_sites` so the field is distinct from
/// `cards` when the card set was capped.  On uncapped runs the two are equal.
///
/// **Movement definitions (SPEC-0030)**:
/// - `new_gaps`: open actionable cards not in the baseline ledger, constrained to
///   exact added-line sites on a diff-scoped run. Proximity-context findings are
///   still emitted and still count as open actionable gaps, but they are not
///   introduced by the diff and must not inflate the new count.
/// - `worsened_gaps`: baseline cards whose coverage regressed since the snapshot.
/// - `improved_gaps`: baseline cards whose evidence coverage improved (pure improvement:
///   at least one slot advanced, no slot regressed).  Requires a saved coverage snapshot.
///   Precedence: worsened > improved > inherited.  A card is only counted improved if it
///   is not already counted worsened.  An improved card is still advisory, still open, and
///   still present — it is NOT resolved, NOT safe, NOT UB-free, and NOT Miri-clean.
/// - `resolved_gaps`: unmatched ledger entries whose absence was established
///   by a complete repository scan. A diff can omit sites within a selected file.
/// - `inherited_gaps`: cards classified `BaselineKnown` (matched baseline, still open),
///   plus out-of-scope baseline IDs on a diff-scoped run.
#[allow(
    clippy::too_many_arguments,
    reason = "file stats + cards + scope + policy + scanned-files are all needed together; extracting a struct would obscure call sites without simplifying the logic"
)]
pub(super) fn summarize(
    rust_files: usize,
    changed_files: usize,
    changed_rust_files: usize,
    changed_non_rust_files: usize,
    scanned_sites: usize,
    cards: &[ReviewCard],
    scope: &Scope,
    baseline_ids: &BTreeSet<String>,
    policy_state: &PolicyState,
    complete_repo: Option<(&Path, &[PathBuf])>,
    scan_capped: bool,
    card_cap: Option<usize>,
) -> Summary {
    let diff_scoped = matches!(scope, Scope::Diff);
    let current_ids = cards
        .iter()
        .map(|card| card.id.0.as_str())
        .collect::<BTreeSet<_>>();
    let mut summary = Summary {
        rust_files,
        changed_files,
        changed_rust_files,
        changed_non_rust_files,
        unsafe_sites: scanned_sites,
        cards: cards.len(),
        scan_capped,
        // The cap is only meaningful as a disclosure when it actually bound the
        // output; an uncapped run carries no cap even when `max_cards` was passed.
        card_cap: if scan_capped { card_cap } else { None },
        ..Summary::default()
    };
    let mut worsened = 0usize;
    let mut improved = 0usize;
    for card in cards {
        // Source-role triage counts cover every emitted card: production
        // first does not mean production only.
        match card.site.role {
            SourceRole::Production => summary.production_cards += 1,
            SourceRole::Test => summary.test_cards += 1,
            SourceRole::Generated => summary.generated_cards += 1,
            SourceRole::Unknown => summary.unknown_cards += 1,
        }
        if card.class.is_actionable() {
            summary.open_actionable_gaps += 1;
            // diff-scoped: only count new gaps on changed lines; repo-mode: all new gaps count.
            if !diff_scoped || card.site.changed {
                summary.new_gaps += 1;
            }
        }
        if card.class == ReviewClass::BaselineKnown {
            summary.inherited_gaps += 1;
            // Worsened / improved detection: compare current coverage against the saved snapshot.
            // Precedence: worsened > improved > inherited (unchanged).
            if let Some(snapshot) = policy_state.snapshot_for(&card.id.0) {
                let current_cov = coverage_block_to_snapshot(&CoverageBlock::derive(card));
                if snapshot.is_worsened_by(&current_cov) {
                    worsened += 1;
                } else if snapshot.is_improved_by(&current_cov) {
                    improved += 1;
                }
                // else: inherited/unchanged — no counter change
            }
        }
        match &card.class {
            ReviewClass::ContractMissing => summary.contract_missing += 1,
            ReviewClass::GuardMissing => summary.guard_missing += 1,
            ReviewClass::GuardedUnwitnessed => summary.guarded_unwitnessed += 1,
            ReviewClass::UnsafeUnreached => summary.unsafe_unreached += 1,
            ReviewClass::RequiresLoom => summary.requires_loom += 1,
            ReviewClass::MiriUnsupported => summary.miri_unsupported += 1,
            ReviewClass::StaticUnknown => summary.static_unknown += 1,
            _ => {}
        }
    }
    // A partially observed source cannot establish that a card was
    // removed, even when its file appears in the selected paths.
    let unmatched = baseline_ids
        .iter()
        .filter(|id| !current_ids.contains(id.as_str()));
    if let Some((root, files)) = complete_repo {
        let missing = unmatched.cloned().collect::<BTreeSet<_>>();
        let count = missing.len();
        summary.resolved_baseline_ids = super::absence::resolved_ids(root, files, missing);
        summary.resolved_gaps = summary.resolved_baseline_ids.len();
        summary.inherited_gaps += count - summary.resolved_gaps;
    } else {
        summary.inherited_gaps += unmatched.count();
    }
    summary.worsened_gaps = worsened;
    summary.improved_gaps = improved;
    summary
}

/// Convert a CoverageBlock to the SnapshotCoverage representation for comparison.
pub(super) fn coverage_block_to_snapshot(block: &CoverageBlock) -> SnapshotCoverage {
    SnapshotCoverage {
        contract_coverage: block.contract_coverage.as_str().to_string(),
        guard_coverage: block.guard_coverage.as_str().to_string(),
        test_reach_coverage: block.test_reach_coverage.as_str().to_string(),
        witness_receipt_coverage: block.witness_receipt_coverage.as_str().to_string(),
    }
}
