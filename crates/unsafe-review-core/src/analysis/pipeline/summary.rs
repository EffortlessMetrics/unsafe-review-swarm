use super::card_identity::DiffFileScope;
use crate::analysis::movement::{outside_subjects, subject_base};
use crate::api::{AnalyzeOutput, Scope, Summary};
use crate::domain::coverage::CoverageBlock;
use crate::domain::{ReviewCard, ReviewClass, SourceRole};
use crate::policy::{PolicyState, SnapshotCoverage};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// Account for exactly the emitted cards, after spread selection. Only
/// exact added-line sites can introduce debt in a diff (SPEC-0030).
pub(super) fn summarize(
    output: &mut AnalyzeOutput,
    policy: &PolicyState,
    package: &str,
    diff_discovery: Option<&[PathBuf]>,
) {
    let can_resolve = output.can_confirm_absence();
    let summary = &mut output.summary;
    record_cards(summary, &output.scope, &output.cards, policy);
    if policy.baseline_ids().is_empty() {
        return;
    }

    // An empty supplied diff covers no files. A full repo scan can also
    // confirm deletion of a file that no longer appears in discovery.
    let file_scope = diff_discovery
        .filter(|_| can_resolve)
        .map(|discovered| DiffFileScope::new(package, discovered, &output.diff_scoped_files));
    let current: BTreeSet<_> = output.cards.iter().map(|card| card.id.0.as_str()).collect();
    // Removing an early duplicate can shift every surviving counter.
    // No member of that subject can be resolved from a partial window.
    let outside = outside_subjects(&summary.outside_diff_ids);
    for id in policy.baseline_ids() {
        if current.contains(id.as_str()) {
            continue;
        }
        if can_resolve
            && !outside.contains(subject_base(id))
            && !summary
                .split_operation_subjects
                .contains_key(subject_base(id))
            && policy.binding_for(id).is_none_or(|binding| {
                binding.package == package
                    && (diff_discovery.is_none()
                        || output.diff_scoped_files.contains(&binding.file))
            })
            && file_scope.as_ref().is_none_or(|scope| scope.covers(id))
        {
            summary.resolved_baseline_ids.insert(id.clone());
        } else {
            summary.inherited_gaps += 1;
        }
    }
    summary.resolved_gaps = summary.resolved_baseline_ids.len();
}

/// Both cumulative checkpoints and the selected final inventory use the
/// same evidence and classification counters.
pub(super) fn record_cards(
    summary: &mut Summary,
    scope: &Scope,
    cards: &[ReviewCard],
    policy: &PolicyState,
) {
    summary.cards += cards.len();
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
            if *scope != Scope::Diff || card.site.changed {
                summary.new_gaps += 1;
            }
        }
        // A checkpoint starts with all ledger debt inherited. Only
        // discovered suppressions overlapping that ledger reduce the count.
        if summary.scan_limitations.incomplete
            && card.class == ReviewClass::Suppressed
            && policy.is_baseline_known(&card.id)
        {
            summary.inherited_gaps -= 1;
        }
        if card.class == ReviewClass::BaselineKnown {
            if !summary.scan_limitations.incomplete {
                summary.inherited_gaps += 1;
            }
            // Worsened / improved detection: compare current coverage against the saved snapshot.
            // Precedence: worsened > improved > inherited (unchanged).
            if let Some(snapshot) = policy.snapshot_for(&card.id.0) {
                let current_cov = SnapshotCoverage::from(&CoverageBlock::derive(card));
                if snapshot.is_worsened_by(&current_cov) {
                    summary.worsened_gaps += 1;
                } else if snapshot.is_improved_by(&current_cov) {
                    summary.improved_gaps += 1;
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
}
