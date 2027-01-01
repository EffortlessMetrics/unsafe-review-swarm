mod absence;
mod action_summary;
mod card_builder;
mod card_identity;
mod input_loading;
mod observer;
mod source;
mod summary;

use self::action_summary::next_action_summary;
#[cfg(test)]
use self::card_identity::unsafe_call_path;
use self::observer::Observer;
use self::source::{Inputs, ScanSource};
use self::summary::summarize;
#[cfg(test)]
use super::receipts;
use crate::api::{
    AnalysisMode, AnalyzeInput, AnalyzeOutput, DiffSource, DiscoveryOptions, FILE_TIMINGS_CAP,
    PerFileScanStats, RepoScanEvent, RepoScanPhase, RepoScanStatus, RepoStopReason, Scope,
};
use crate::domain::ReviewCard;
use crate::freshness::AnalysisIdentity;
#[cfg(test)]
use crate::input::scope_git::{discover_repo, worktree_dirty};
use crate::policy::PolicyState;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(crate) fn analyze(input: AnalyzeInput) -> Result<AnalyzeOutput, String> {
    let discovery = default_discovery_for(&input);
    analyze_with_receipts(input, true, discovery, Observer::Silent)
}

pub(crate) fn analyze_with_discovery(
    input: AnalyzeInput,
    discovery: DiscoveryOptions,
) -> Result<AnalyzeOutput, String> {
    analyze_with_receipts(input, true, discovery, Observer::Silent)
}

pub(crate) fn analyze_with_discovery_and_progress<F>(
    input: AnalyzeInput,
    discovery: DiscoveryOptions,
    mut progress: F,
) -> Result<AnalyzeOutput, String>
where
    F: FnMut(&RepoScanStatus) -> Result<(), String>,
{
    analyze_with_receipts(input, true, discovery, Observer::Progress(&mut progress))
}

pub(crate) fn analyze_with_discovery_and_repo_events<F>(
    input: AnalyzeInput,
    discovery: DiscoveryOptions,
    mut events: F,
) -> Result<AnalyzeOutput, String>
where
    F: FnMut(&RepoScanEvent) -> Result<(), String>,
{
    analyze_with_receipts(input, true, discovery, Observer::Events(&mut events))
}

pub(crate) fn analyze_without_receipts(input: AnalyzeInput) -> Result<AnalyzeOutput, String> {
    let discovery = default_discovery_for(&input);
    analyze_with_receipts(input, false, discovery, Observer::Silent)
}

fn default_discovery_for(input: &AnalyzeInput) -> DiscoveryOptions {
    if matches!(input.scope, Scope::Repo) || matches!(input.mode, AnalysisMode::Repo) {
        DiscoveryOptions::repo_defaults()
    } else {
        DiscoveryOptions::default()
    }
}

pub(crate) fn analyze_snapshot(
    snapshot: &crate::LocalSourceSnapshot,
    max_cards: Option<usize>,
) -> Result<AnalyzeOutput, String> {
    let input = AnalyzeInput {
        root: snapshot.change_set().root.clone(),
        scope: Scope::Diff,
        diff: DiffSource::NoneRepoScan,
        mode: AnalysisMode::Draft,
        policy: crate::PolicyMode::Advisory,
        include_unchanged_tests: true,
        max_cards,
    };
    run(
        input,
        ScanSource::Snapshot(snapshot),
        DiscoveryOptions::default(),
        Observer::Silent,
    )
}

fn analyze_with_receipts(
    input: AnalyzeInput,
    import_receipts: bool,
    discovery: DiscoveryOptions,
    observer: Observer<'_>,
) -> Result<AnalyzeOutput, String> {
    run(
        input,
        ScanSource::Checkout { import_receipts },
        discovery,
        observer,
    )
}

fn run(
    input: AnalyzeInput,
    source: ScanSource<'_>,
    discovery: DiscoveryOptions,
    mut observer: Observer<'_>,
) -> Result<AnalyzeOutput, String> {
    let started = Instant::now();
    let repo_mode = matches!(input.scope, Scope::Repo) || matches!(input.mode, AnalysisMode::Repo);
    let diff_index = source.diff(&input)?;
    let changed_files = diff_index.changed_file_count();
    let changed_non_rust_files = diff_index.changed_non_rust_file_count();
    observer.status(repo_status(
        RepoScanPhase::Discovering,
        &started,
        0,
        0,
        0,
        None,
        false,
        None,
    ))?;
    let Inputs {
        files: all_rust_files,
        package,
        policy: policy_state,
        local_source,
        receipts: receipt_index,
        facts: tree_facts,
        reach: reach_sources,
    } = {
        let mut discovery_progress = |count: usize, path: &Path| {
            let discovered_files = count;
            observer.status(repo_status(
                RepoScanPhase::Discovering,
                &started,
                discovered_files,
                0,
                0,
                Some(path.to_path_buf()),
                false,
                None,
            ))
        };
        source.inputs(&input, &discovery, &mut discovery_progress)?
    };
    let discovered_files = all_rust_files.len();
    // A selected source pair with zero edits must never widen to a repo scan.
    let snapshot = matches!(source, ScanSource::Snapshot(_));
    let diff_supplied = snapshot || !matches!(input.diff, DiffSource::NoneRepoScan);
    let candidate_files = if repo_mode || !diff_supplied {
        all_rust_files.clone()
    } else {
        all_rust_files
            .iter()
            .filter(|path| diff_index.contains_file(path))
            .cloned()
            .collect::<Vec<_>>()
    };
    let changed_rust_files = if repo_mode || !diff_supplied {
        candidate_files.len()
    } else {
        diff_index.changed_rust_file_count()
    };
    // Changed Rust files named by the diff that exist nowhere under the root
    // were silently dropped from review. Record them so renderers report the
    // narrowed scope instead of printing an honest-looking "no gaps found".
    // Hostile refusals (traversal, absolute, symlink-escaping paths) are
    // recorded separately: they keep the #1883 exit-0 contract and never
    // trigger the wrong-root fail-closed error. Computed before the scan loop
    // so partial status events carry both sets too.
    let discovered: BTreeSet<&PathBuf> = all_rust_files.iter().collect();
    let (unresolved_diff_files_set, rejected_diff_files_set) =
        if !snapshot && !repo_mode && diff_supplied {
            diff_index.partition_unresolved(&input.root, &discovered)
        } else {
            (BTreeSet::new(), BTreeSet::new())
        };

    let mut cards = Vec::new();
    let mut identity_counts = BTreeMap::new();
    let max_cards = input.max_cards.unwrap_or(usize::MAX);
    let mut files_scanned = 0usize;
    let mut parse_limited = false;
    let mut last_scanned_path = None;
    let mut scan_capped = false;
    // Collect per-file timings only when the candidate set is small enough to
    // keep the status sidecar bounded.  Scans over FILE_TIMINGS_CAP files omit
    // the field entirely rather than silently emitting a partial list (truncation
    // honesty).  The timings are diagnostic only — not a proof, coverage claim,
    // UB-free, Miri-clean, site-execution, or performance guarantee.
    let collect_timings = candidate_files.len() < FILE_TIMINGS_CAP;
    let mut file_timings: Vec<PerFileScanStats> = if collect_timings {
        Vec::with_capacity(candidate_files.len())
    } else {
        Vec::new()
    };
    observer.status(repo_status(
        RepoScanPhase::Scanning,
        &started,
        discovered_files,
        files_scanned,
        cards.len(),
        None,
        false,
        None,
    ))?;
    let mut external = absence::ExternalLedger::new(
        &package,
        policy_state.baseline_ids(),
        if !snapshot && !repo_mode && diff_supplied && !candidate_files.is_empty() {
            &all_rust_files
        } else {
            &[]
        },
    );
    for rel in &candidate_files {
        observer.status(repo_status(
            RepoScanPhase::Scanning,
            &started,
            discovered_files,
            files_scanned,
            cards.len(),
            Some(rel.clone()),
            false,
            None,
        ))?;
        let file_result = source.scan(&input.root, rel, &diff_index, repo_mode, &mut external)?;
        parse_limited |= file_result.parse_limited;
        let previous_cards = cards.len();
        files_scanned += 1;
        let mut build_ctx = card_builder::CardBuildContext {
            reach_sources: &reach_sources,
            package: &package,
            receipt_index: &receipt_index,
            policy_state: &policy_state,
            identity_counts: &mut identity_counts,
            tree_facts: &tree_facts,
        };
        cards.extend(
            file_result
                .sites
                .into_iter()
                .filter_map(|site| card_builder::build_card(&mut build_ctx, site)),
        );
        if collect_timings {
            file_timings.push(PerFileScanStats {
                file: rel.clone(),
                scan_ms: file_result.scan_ms,
                bytes: file_result.bytes,
                lines: file_result.lines,
                sites: (cards.len() - previous_cards) as u64,
            });
        }
        observer.emit(
            repo_status(
                RepoScanPhase::Scanning,
                &started,
                discovered_files,
                files_scanned,
                cards.len(),
                Some(rel.clone()),
                false,
                None,
            ),
            || {
                Some(partial_analyze_output(
                    &input,
                    all_rust_files.len(),
                    changed_files,
                    changed_rust_files,
                    changed_non_rust_files,
                    &cards,
                    policy_state.baseline_ids(),
                    &policy_state,
                    &candidate_files,
                    &unresolved_diff_files_set,
                    &rejected_diff_files_set,
                ))
            },
        )?;
        last_scanned_path = Some(rel.clone());
    }
    // Record the total number of unsafe seams discovered before any cap is applied.
    // This is the value projected as summary.unsafe_sites so that field is distinct
    // from summary.cards when spread_select_cards reduces the card set below the
    // full scan count.  On uncapped runs unsafe_sites == cards.
    let scanned_sites = cards.len();
    // Apply spread-aware card selection when the cap is set and exceeded.
    // After scanning all files we know the full card set, so we can guarantee
    // every source file with cards gets at least one representative card before
    // the remaining budget is filled by rank.  This prevents the old
    // alphabetical-prefix truncation from fully blinding late-sorted subsystems
    // (e.g. bytes_mut.rs, crossbeam-epoch) when an early file exhausts the cap.
    if cards.len() > max_cards {
        scan_capped = true;
        cards = spread_select_cards(cards, max_cards);
    }
    // Finalize per-file timings: present when collected, absent otherwise.
    let final_file_timings = if collect_timings {
        Some(file_timings)
    } else {
        None
    };
    sort_cards(&mut cards);
    let diff_scoped_files_set: BTreeSet<PathBuf> = if !repo_mode && diff_supplied {
        candidate_files.iter().cloned().collect()
    } else {
        BTreeSet::new()
    };
    // Only a complete selection can establish the absence of a card.
    // In particular, selected owners never cover every site in their file.
    let can_establish_absence = !snapshot
        && !scan_capped
        && !parse_limited
        && unresolved_diff_files_set.is_empty()
        && rejected_diff_files_set.is_empty()
        && discovery.include.is_empty()
        && discovery.exclude.is_empty()
        && discovery.max_files.is_none();
    let summary = summarize(
        all_rust_files.len(),
        changed_files,
        changed_rust_files,
        changed_non_rust_files,
        scanned_sites,
        &cards,
        &input.scope,
        policy_state.baseline_ids(),
        &policy_state,
        can_establish_absence.then_some(match input.scope {
            Scope::Repo => absence::Coverage::Repo(&input.root, &candidate_files),
            Scope::Diff => absence::Coverage::External(external.verified),
        }),
        // Carry the cap decision onto the summary so every consumer projects the
        // same partial-scan truth the status event already reports, instead of
        // re-deriving it from unsafe_sites > cards.
        scan_capped,
        input.max_cards,
    );
    let output = AnalyzeOutput {
        analysis_identity: AnalysisIdentity::new(input.scope.as_str()),
        schema_version: "0.1".to_string(),
        tool: "unsafe-review".to_string(),
        root: input.root.clone(),
        scope: input.scope.clone(),
        mode: input.mode.clone(),
        policy: input.policy.clone(),
        summary,
        cards,
        diff_scoped_files: diff_scoped_files_set,
        unresolved_diff_files: unresolved_diff_files_set,
        rejected_diff_files: rejected_diff_files_set,
        coverage_snapshot: policy_state.coverage_snapshot,
        local_source,
    };
    // Emit a final status event.  A capped scan emits a partial status that
    // carries stop_reason=max_cards and cap=N so consumers and the gate
    // manifest cannot mistake a truncated scan for a complete one.
    let final_status = if scan_capped {
        repo_status_capped(
            &started,
            discovered_files,
            files_scanned,
            output.cards.len(),
            last_scanned_path,
            // input.max_cards is Some(_) because scan_capped is only set when
            // cards.len() reached max_cards, which requires max_cards < usize::MAX,
            // which requires input.max_cards to be Some(_).
            input.max_cards.unwrap_or(max_cards),
            final_file_timings,
        )
    } else {
        repo_status(
            RepoScanPhase::Complete,
            &started,
            discovered_files,
            files_scanned,
            output.cards.len(),
            last_scanned_path,
            true,
            final_file_timings,
        )
    };
    observer.emit(final_status, || Some(output.clone()))?;
    Ok(output)
}

fn sort_cards(cards: &mut [ReviewCard]) {
    cards.sort_by(|left, right| {
        left.site
            .location
            .file
            .cmp(&right.site.location.file)
            .then(left.site.location.line.cmp(&right.site.location.line))
    });
}

/// Spread-aware card selection under a budget cap (SPEC-0013 §spread).
///
/// When the collected card count exceeds `max_cards`, this two-pass algorithm
/// guarantees breadth: every source file that produced cards gets at least one
/// representative card before the remaining budget is filled by rank.  Without
/// this, a large file early in alphabetical order exhausts the cap and leaves
/// entire subsystems with zero visibility.
///
/// Pass 1 — breadth: for each source file, pick the highest-priority /
/// highest-confidence card (the "best" card per file), in file-path order, up
/// to the budget.
///
/// Pass 2 — depth: if budget remains, fill from the leftover cards (those not
/// selected in pass 1) sorted by rank: priority desc, confidence desc, missing
/// count desc, then file/line asc for stability.
///
/// The final emitted list is re-sorted by file/line (the same order as
/// `sort_cards`) for identity stability — only the SELECTION changes, not the
/// ordering of what is emitted.
///
/// Advisory note: this changes which cards survive the cap, not detection.
/// `partial: true` + `stop_reason: max_cards` are still set by the caller when
/// capping occurs.
fn spread_select_cards(mut all_cards: Vec<ReviewCard>, budget: usize) -> Vec<ReviewCard> {
    if budget == 0 {
        return Vec::new();
    }

    // Rank key for a card: (priority asc, confidence asc, missing-count desc,
    // file asc, line asc).  Lower tuple = higher importance.  Used for both
    // the breadth pass (picking the best card per file) and the depth pass
    // (ordering leftover cards for budget fill).
    //
    // Priority: High=0, Medium=1, Low=2 (lower = more urgent).
    // Confidence: High=0, Medium=1, Low=2, Unknown=3 (lower = more confident).
    // missing_count: Reversed so more gaps sort earlier.
    fn card_rank_key(card: &ReviewCard) -> (u8, u8, std::cmp::Reverse<usize>, usize) {
        let priority_ord = match card.priority {
            crate::domain::Priority::High => 0u8,
            crate::domain::Priority::Medium => 1,
            crate::domain::Priority::Low => 2,
        };
        let confidence_ord = match card.confidence {
            crate::domain::Confidence::High => 0u8,
            crate::domain::Confidence::Medium => 1,
            crate::domain::Confidence::Low => 2,
            crate::domain::Confidence::Unknown => 3,
        };
        (
            priority_ord,
            confidence_ord,
            std::cmp::Reverse(card.missing.len()),
            card.site.location.line,
        )
    }

    // Group card indices by file, preserving the order files were first seen
    // (i.e. discovery order).  This ensures the breadth pass respects the
    // discovery priority heuristic (source roots before miscellaneous files)
    // that the workspace discovery layer already encodes.  We use a separate
    // `file_order` vec to track insertion order and a BTreeMap for O(log n)
    // lookup, rather than a plain BTreeMap which would impose alphabetical order
    // and could bypass the discovery-order preference.
    let mut file_order: Vec<PathBuf> = Vec::new();
    let mut by_file: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
    for (idx, card) in all_cards.iter().enumerate() {
        let file = card.site.location.file.clone();
        let entry = by_file.entry(file.clone()).or_default();
        if entry.is_empty() {
            file_order.push(file);
        }
        entry.push(idx);
    }

    let mut selected_indices: Vec<usize> = Vec::with_capacity(budget);
    let mut selected_set: BTreeSet<usize> = BTreeSet::new();

    // Pass 1 — breadth: one representative per file, chosen by best rank.
    // Iterate files in discovery order (not alphabetical) so the source-roots-
    // first heuristic from workspace discovery is preserved under the cap.
    for file in &file_order {
        if selected_indices.len() >= budget {
            break;
        }
        // file_order only contains files that were inserted into by_file, so
        // by_file.get(file) is always Some here.
        let Some(file_indices) = by_file.get(file) else {
            continue;
        };
        // Pick the highest-importance card in this file.  file_indices is
        // non-empty by construction (we only insert into by_file via push, so
        // each vec has at least one entry).  min_by_key on a non-empty iterator
        // always returns Some; the else branch is a defensive guard.
        let Some(best_idx) = file_indices
            .iter()
            .copied()
            .min_by_key(|&i| card_rank_key(&all_cards[i]))
        else {
            continue;
        };
        selected_indices.push(best_idx);
        selected_set.insert(best_idx);
    }

    // Pass 2 — depth: fill remaining budget with the best leftover cards.
    if selected_indices.len() < budget {
        // Collect remaining card indices (not already selected in pass 1).
        let mut remaining: Vec<usize> = (0..all_cards.len())
            .filter(|i| !selected_set.contains(i))
            .collect();
        // Sort by importance so the highest-priority gaps fill first.
        remaining.sort_by_key(|&i| card_rank_key(&all_cards[i]));
        for idx in remaining {
            if selected_indices.len() >= budget {
                break;
            }
            selected_indices.push(idx);
        }
    }

    // Bring selected cards to the front of `all_cards` via index-stable swaps,
    // then truncate.  We sort `selected_indices` ascending first so that at step
    // k the element at position selected_indices[k] is still the card we want
    // (all earlier swaps moved cards to positions 0..k, and
    // selected_indices[k] >= k holds because the indices were de-duplicated
    // and sorted).
    selected_indices.sort_unstable();
    for (dest, src) in selected_indices.iter().enumerate() {
        all_cards.swap(dest, *src);
    }
    all_cards.truncate(selected_indices.len());

    // Re-sort by file/line for identity-stable output order (same contract as
    // `sort_cards`).  Only the SELECTION changed; the emitted order is stable.
    sort_cards(&mut all_cards);
    all_cards
}

#[allow(
    clippy::too_many_arguments,
    reason = "mirrors summarize() signature; grouping into a struct would add churn without clarity gain"
)]
fn partial_analyze_output(
    input: &AnalyzeInput,
    rust_files: usize,
    changed_files: usize,
    changed_rust_files: usize,
    changed_non_rust_files: usize,
    cards: &[ReviewCard],
    baseline_ids: &BTreeSet<String>,
    policy_state: &PolicyState,
    candidate_files: &[PathBuf],
    unresolved_diff_files: &BTreeSet<PathBuf>,
    rejected_diff_files: &BTreeSet<PathBuf>,
) -> AnalyzeOutput {
    let repo_mode = matches!(input.scope, Scope::Repo) || matches!(input.mode, AnalysisMode::Repo);
    let diff_supplied = !matches!(input.diff, DiffSource::NoneRepoScan);
    let diff_scoped_files_set: BTreeSet<PathBuf> = if !repo_mode && diff_supplied {
        candidate_files.iter().cloned().collect()
    } else {
        BTreeSet::new()
    };
    let mut cards = cards.to_vec();
    sort_cards(&mut cards);
    // For partial events the card slice has not yet been capped, so scanned_sites
    // equals cards.len() — every site found so far has a corresponding card.
    let scanned_sites = cards.len();
    let summary = summarize(
        rust_files,
        changed_files,
        changed_rust_files,
        changed_non_rust_files,
        scanned_sites,
        &cards,
        &input.scope,
        baseline_ids,
        policy_state,
        None,
        // A partial event is emitted mid-scan, before the cap is applied, so it is
        // never a capped result.
        false,
        None,
    );
    AnalyzeOutput {
        analysis_identity: AnalysisIdentity::new(input.scope.as_str()),
        schema_version: "0.1".to_string(),
        tool: "unsafe-review".to_string(),
        root: input.root.clone(),
        scope: input.scope.clone(),
        mode: input.mode.clone(),
        policy: input.policy.clone(),
        summary,
        cards,
        diff_scoped_files: diff_scoped_files_set,
        unresolved_diff_files: unresolved_diff_files.clone(),
        rejected_diff_files: rejected_diff_files.clone(),
        coverage_snapshot: policy_state.coverage_snapshot.clone(),
        // Partial events are emitted only for checkout scans.
        local_source: None,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "file_timings is the last parameter; grouping would obscure the data flow"
)]
fn repo_status(
    phase: RepoScanPhase,
    started: &Instant,
    files_discovered: usize,
    files_scanned: usize,
    cards_found: usize,
    last_path: Option<PathBuf>,
    completed: bool,
    file_timings: Option<Vec<PerFileScanStats>>,
) -> RepoScanStatus {
    RepoScanStatus {
        schema_version: "repo-scan-status/v1".to_string(),
        phase,
        elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
        files_discovered,
        files_scanned,
        cards_found,
        last_path,
        completed,
        partial: false,
        stop_reason: RepoStopReason::None,
        cap: None,
        file_timings,
        output_bytes: None,
    }
}

fn repo_status_capped(
    started: &Instant,
    files_discovered: usize,
    files_scanned: usize,
    cards_found: usize,
    last_path: Option<PathBuf>,
    cap: usize,
    file_timings: Option<Vec<PerFileScanStats>>,
) -> RepoScanStatus {
    RepoScanStatus {
        schema_version: "repo-scan-status/v1".to_string(),
        phase: RepoScanPhase::Complete,
        elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
        files_discovered,
        files_scanned,
        cards_found,
        last_path,
        completed: false,
        partial: true,
        stop_reason: RepoStopReason::MaxCards,
        cap: Some(cap),
        file_timings,
        output_bytes: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{AnalysisMode, DiffSource, DiscoveryOptions, PolicyMode, Scope};
    use crate::domain::{
        CardId, HazardKind, OperationFamily, Priority, ProofPath, ReviewCard, ReviewClass,
        UnsafeSiteKind, WitnessKind, WitnessRoute,
    };
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_witness_route(kind: WitnessKind) -> WitnessRoute {
        WitnessRoute {
            kind,
            reason: "test route".to_string(),
            command: None,
            required: false,
        }
    }

    #[test]
    fn raw_pointer_v1_operation_cards_are_concrete() -> Result<(), String> {
        let cases = [
            (
                "raw_pointer_alignment",
                OperationFamily::RawPointerRead,
                true,
            ),
            ("raw_pointer_deref", OperationFamily::RawPointerDeref, true),
            (
                "raw_pointer_read_unaligned",
                OperationFamily::RawPointerReadUnaligned,
                false,
            ),
            (
                "raw_pointer_read_volatile",
                OperationFamily::RawPointerRead,
                true,
            ),
            (
                "raw_pointer_write_assignment",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_unaligned",
                OperationFamily::RawPointerWriteUnaligned,
                false,
            ),
            (
                "raw_pointer_write_bytes",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_bool_bytes_guard",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_bool_reassigned_byte_not_guard",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_bool_closed_branch_not_guard",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_previous_slice_not_guard",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_previous_u8_not_guard",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_previous_bool_not_guard",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_previous_maybeuninit_not_guard",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_other_u8_not_guard",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_maybeuninit",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_other_maybeuninit_not_guard",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "raw_pointer_write_volatile",
                OperationFamily::RawPointerWrite,
                true,
            ),
            (
                "split_raw_pointer_read_call",
                OperationFamily::RawPointerRead,
                true,
            ),
        ];

        for (fixture, expected_family, expects_alignment) in cases {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(
                card.operation.family, expected_family,
                "{fixture} should emit the concrete operation family"
            );
            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert_eq!(
                card.hazards.contains(&HazardKind::Alignment),
                expects_alignment,
                "{fixture} alignment hazard expectation drifted"
            );
            assert!(card.contract.present);
            // Reach state is not checked here: many raw-pointer fixtures use
            // `stringify!(owner)` rather than a genuine call, so reach may be
            // "unreached" after call-shape enforcement.  The invariant being
            // tested is operation-family detection, class, hazards, and witness
            // routing — not reach state.
            assert!(card.missing.iter().any(|missing| missing.kind == "guard"));
            assert!(
                card.next_action
                    .verify_commands
                    .iter()
                    .any(|command| command.contains("miri test")),
                "{fixture} should recommend a concrete Miri witness"
            );
            assert_no_unknown_wrapper_card(fixture, &output);
        }
        Ok(())
    }

    #[test]
    fn unaligned_raw_pointer_read_does_not_require_alignment_guard() -> Result<(), String> {
        let output = fixture_output("raw_pointer_read_unaligned")?;
        let card = single_card("raw_pointer_read_unaligned", &output)?;

        assert_eq!(
            card.operation.family,
            OperationFamily::RawPointerReadUnaligned
        );
        assert!(!card.hazards.contains(&HazardKind::Alignment));
        assert!(
            card.obligations
                .iter()
                .all(|obligation| obligation.key != "alignment")
        );
        assert!(card.contract.present);
        assert!(
            obligation_discharge_present(card, "bounds"),
            "length evidence should still satisfy the bounds obligation"
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        Ok(())
    }

    #[test]
    fn unaligned_raw_pointer_write_does_not_require_alignment_guard() -> Result<(), String> {
        let output = fixture_output("raw_pointer_write_unaligned")?;
        let card = single_card("raw_pointer_write_unaligned", &output)?;

        assert_eq!(
            card.operation.family,
            OperationFamily::RawPointerWriteUnaligned
        );
        assert!(!card.hazards.contains(&HazardKind::Alignment));
        assert!(
            card.obligations
                .iter()
                .all(|obligation| obligation.key != "alignment")
        );
        assert!(card.contract.present);
        assert!(
            obligation_discharge_present(card, "bounds"),
            "length evidence should still satisfy the bounds obligation"
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        Ok(())
    }

    #[test]
    fn raw_pointer_write_maybeuninit_evidence_requires_target_context() -> Result<(), String> {
        let output = fixture_output("raw_pointer_write_other_maybeuninit_not_guard")?;
        let card = single_card("raw_pointer_write_other_maybeuninit_not_guard", &output)?;

        assert_eq!(card.operation.family, OperationFamily::RawPointerWrite);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(card, "initialized"));
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn raw_pointer_write_u8_evidence_requires_target_pointer() -> Result<(), String> {
        let output = fixture_output("raw_pointer_write_other_u8_not_guard")?;
        let card = single_card("raw_pointer_write_other_u8_not_guard", &output)?;

        assert_eq!(card.operation.family, OperationFamily::RawPointerWrite);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(card, "initialized"));
        assert!(!obligation_discharge_present(card, "alignment"));
        Ok(())
    }

    #[test]
    fn raw_pointer_write_bool_bytes_guard_discharges_byte_obligations() -> Result<(), String> {
        for fixture in [
            "raw_pointer_write_bool_bytes_guard",
            "raw_pointer_write_bool_conjunct_branch_guard",
            "raw_pointer_write_bool_disjunct_return_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.operation.family, OperationFamily::RawPointerWrite);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(obligation_discharge_present(card, "initialized"));
            assert!(obligation_discharge_present(card, "alignment"));
            assert!(!obligation_discharge_present(card, "pointer-live"));
            assert!(!obligation_discharge_present(card, "bounds"));
            assert!(!obligation_discharge_present(card, "allocation"));
        }
        Ok(())
    }

    #[test]
    fn raw_pointer_write_bool_bytes_guard_requires_fresh_byte() -> Result<(), String> {
        let output = fixture_output("raw_pointer_write_bool_reassigned_byte_not_guard")?;
        let card = single_card("raw_pointer_write_bool_reassigned_byte_not_guard", &output)?;

        assert_eq!(card.operation.family, OperationFamily::RawPointerWrite);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(obligation_discharge_present(card, "alignment"));
        assert!(!obligation_discharge_present(card, "initialized"));
        assert!(!obligation_discharge_present(card, "pointer-live"));
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(!obligation_discharge_present(card, "allocation"));
        Ok(())
    }

    #[test]
    fn raw_pointer_write_bool_bytes_guard_requires_open_branch() -> Result<(), String> {
        for fixture in [
            "raw_pointer_write_bool_closed_branch_not_guard",
            "raw_pointer_write_bool_disjunct_branch_not_guard",
            "raw_pointer_write_bool_conjunct_return_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.operation.family, OperationFamily::RawPointerWrite);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(obligation_discharge_present(card, "alignment"));
            assert!(!obligation_discharge_present(card, "initialized"));
            assert!(!obligation_discharge_present(card, "pointer-live"));
            assert!(!obligation_discharge_present(card, "bounds"));
            assert!(!obligation_discharge_present(card, "allocation"));
        }
        Ok(())
    }

    #[test]
    fn raw_pointer_write_bounds_evidence_requires_current_operation() -> Result<(), String> {
        let output = fixture_output("raw_pointer_write_previous_slice_not_guard")?;
        let card = single_card("raw_pointer_write_previous_slice_not_guard", &output)?;

        assert_eq!(card.operation.family, OperationFamily::RawPointerWrite);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(!obligation_discharge_present(card, "initialized"));
        Ok(())
    }

    #[test]
    fn raw_pointer_write_target_evidence_requires_current_operation() -> Result<(), String> {
        for fixture in [
            "raw_pointer_write_previous_u8_not_guard",
            "raw_pointer_write_previous_bool_not_guard",
            "raw_pointer_write_previous_maybeuninit_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.operation.family, OperationFamily::RawPointerWrite);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!obligation_discharge_present(card, "alignment"));
            assert!(!obligation_discharge_present(card, "initialized"));
        }
        Ok(())
    }

    #[test]
    fn raw_pointer_v1_evidence_stays_obligation_specific() -> Result<(), String> {
        for fixture in [
            "raw_pointer_alignment",
            "align_of_only_not_guard",
            "alignment_other_pointer_not_guard",
            "raw_pointer_alignment_post_check_not_guard",
            "raw_pointer_alignment_observed_not_guard",
            "raw_pointer_alignment_closed_branch_not_guard",
            "raw_pointer_alignment_reassigned_pointer_not_guard",
            "raw_pointer_alignment_modulo_observed_not_guard",
            "raw_pointer_alignment_modulo_closed_branch_not_guard",
            "raw_pointer_alignment_modulo_reassigned_pointer_not_guard",
            "comment_alignment_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert!(
                obligation_discharge_present(card, "bounds"),
                "{fixture} should keep length or bounds evidence"
            );
            assert!(
                !obligation_discharge_present(card, "alignment"),
                "{fixture} should not let comments or length checks discharge alignment"
            );
            assert!(!card.discharge.present);
        }
        Ok(())
    }

    #[test]
    fn raw_pointer_read_bounds_evidence_rejects_unenforced_guards() -> Result<(), String> {
        for fixture in [
            "raw_pointer_read_bounds_observed_not_guard",
            "raw_pointer_read_len_capacity_observed_not_guard",
            "raw_pointer_read_assert_shadowed_origin_not_guard",
            "raw_pointer_read_len_capacity_assert_shadowed_origin_not_guard",
            "raw_pointer_read_open_branch_shadowed_origin_not_guard",
            "raw_pointer_read_typed_shadowed_origin_not_guard",
            "raw_pointer_read_other_len_not_guard",
            "raw_pointer_read_reassigned_origin_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.operation.family, OperationFamily::RawPointerRead);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!obligation_discharge_present(card, "bounds"));
            assert!(!obligation_discharge_present(card, "alignment"));
            assert!(!card.discharge.present);
        }
        Ok(())
    }

    #[test]
    fn raw_pointer_read_bounds_evidence_accepts_open_same_origin_branch() -> Result<(), String> {
        let output = fixture_output("raw_pointer_read_open_branch_bounds_guard")?;
        let card = single_card("raw_pointer_read_open_branch_bounds_guard", &output)?;

        assert_eq!(card.operation.family, OperationFamily::RawPointerRead);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(obligation_discharge_present(card, "bounds"));
        assert!(!obligation_discharge_present(card, "alignment"));
        Ok(())
    }

    #[test]
    fn raw_pointer_read_bounds_evidence_accepts_cast_pointer_origin() -> Result<(), String> {
        let output = fixture_output("raw_pointer_read_cast_origin_bounds_guard")?;
        let card = single_card("raw_pointer_read_cast_origin_bounds_guard", &output)?;

        assert_eq!(card.operation.family, OperationFamily::RawPointerRead);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(obligation_discharge_present(card, "bounds"));
        assert!(!obligation_discharge_present(card, "alignment"));
        Ok(())
    }

    #[test]
    fn raw_pointer_read_bounds_evidence_accepts_as_cast_pointer_origin() -> Result<(), String> {
        let output = fixture_output("raw_pointer_read_as_cast_origin_bounds_guard")?;
        let card = single_card("raw_pointer_read_as_cast_origin_bounds_guard", &output)?;

        assert_eq!(card.operation.family, OperationFamily::RawPointerRead);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(obligation_discharge_present(card, "bounds"));
        assert!(!obligation_discharge_present(card, "alignment"));
        Ok(())
    }

    #[test]
    fn raw_pointer_alignment_evidence_accepts_enforced_same_pointer_guard() -> Result<(), String> {
        for fixture in [
            "raw_pointer_alignment_is_aligned_guard",
            "raw_pointer_alignment_modulo_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.operation.family, OperationFamily::RawPointerRead);
            assert!(obligation_discharge_present(card, "bounds"));
            assert!(obligation_discharge_present(card, "alignment"));
            assert!(!obligation_discharge_present(card, "pointer-live"));
            assert!(!obligation_discharge_present(card, "initialized"));
            assert!(!obligation_discharge_present(card, "allocation"));
        }
        Ok(())
    }

    #[test]
    fn raw_pointer_v1_negative_cases_stay_pinned() -> Result<(), String> {
        let safe_reference = fixture_output("safe_reference_deref_no_cards")?;
        assert_eq!(safe_reference.summary.cards, 0);
        assert!(safe_reference.cards.is_empty());

        let split_unknown = fixture_output("split_unsafe_block")?;
        let card = single_card("split_unsafe_block", &split_unknown)?;
        assert_eq!(card.site.kind, UnsafeSiteKind::UnsafeBlock);
        assert_eq!(card.operation.family, OperationFamily::Unknown);
        assert_eq!(card.class, ReviewClass::ContractMissing);
        Ok(())
    }

    #[test]
    fn specialist_review_classes_get_routed_next_actions() {
        for (class, expected) in [
            (ReviewClass::RequiresSanitizer, "sanitizer"),
            (ReviewClass::RequiresKaniOrCrux, "Kani/Crux"),
            (ReviewClass::ReachableUnwitnessed, "witness receipt"),
            (ReviewClass::WitnessMismatch, "matching receipt"),
            (ReviewClass::StaticUnknown, "witness route"),
        ] {
            let summary = next_action_summary(
                &class,
                "raw_pointer_read",
                false,
                "private",
                &[],
                &[],
                false,
                None,
                &[],
                "pending",
            );
            assert!(
                summary.contains(expected),
                "`{}` next action `{summary}` should mention `{expected}`",
                class.as_str()
            );
        }
    }

    #[test]
    fn guarded_cards_get_route_specific_witness_next_actions() {
        let human_route = [test_witness_route(WitnessKind::HumanDeepReview)];
        let summary = next_action_summary(
            &ReviewClass::GuardedUnwitnessed,
            "unknown",
            false,
            "private",
            &human_route,
            &[],
            false,
            None,
            &[],
            "pending",
        );
        assert!(
            summary.contains("human deep-review witness receipt"),
            "human-routed guarded card next action `{summary}` should route to human deep-review receipt evidence"
        );
        assert!(summary.contains("static limitation"));

        let miri_careful_routes = [
            test_witness_route(WitnessKind::Miri),
            test_witness_route(WitnessKind::CargoCareful),
        ];
        let miri_supported = next_action_summary(
            &ReviewClass::GuardedUnwitnessed,
            "raw_pointer_read",
            false,
            "private",
            &miri_careful_routes,
            &[],
            false,
            None,
            &[],
            "pending",
        );
        assert!(miri_supported.contains("Miri"));
        assert!(miri_supported.contains("cargo-careful"));
        assert!(miri_supported.contains("witness receipt"));
        assert!(!miri_supported.contains("human deep-review"));
    }

    #[test]
    fn inline_asm_guard_missing_next_action_routes_to_manual_invariant_review() {
        let human_route = [test_witness_route(WitnessKind::HumanDeepReview)];
        let summary = next_action_summary(
            &ReviewClass::GuardMissing,
            "inline_asm",
            false,
            "private",
            &human_route,
            &[],
            false,
            None,
            &[],
            "pending",
        );

        assert!(summary.contains("inline_asm"));
        assert!(summary.contains("manually"));
        assert!(summary.contains("guard evidence"));
        assert!(summary.contains("human deep-review receipt"));
        assert!(!summary.contains("local guard that discharges"));
    }

    #[test]
    fn asm_contradiction_cards_route_to_code_fix_next_action() {
        use crate::domain::{EvidenceState, ObligationEvidence, SafetyObligation};

        let contradiction = |summary: &str| {
            vec![ObligationEvidence {
                obligation: SafetyObligation::new("asm", "inline asm obligations"),
                contract: EvidenceState::missing("contract"),
                discharge: EvidenceState::missing(summary),
                reach: EvidenceState::missing("reach"),
                witness: EvidenceState::missing("witness"),
            }]
        };
        for (class, summary, public) in [
            (
                ReviewClass::ContractMissing,
                "asm template addresses memory while options declare nomem",
                true,
            ),
            (
                ReviewClass::GuardMissing,
                "asm template writes memory through its destination operand while options declare readonly",
                false,
            ),
        ] {
            let evidence = contradiction(summary);
            let action = next_action_summary(
                &class,
                "inline_asm",
                public,
                "private",
                &[],
                &evidence,
                false,
                None,
                &[],
                "pending",
            );
            assert!(
                action.contains("Review the self-contradictory `asm!` options manually and remove"),
                "{class:?} contradiction next action `{action}` should route to the code fix"
            );
            assert!(!action.contains("# Safety"));
            assert!(!action.contains("human deep-review receipt"));
        }

        // Sound inline_asm evidence keeps the existing manual-review routing.
        let sound = contradiction("No obligation-specific guard code was detected");
        let action = next_action_summary(
            &ReviewClass::GuardMissing,
            "inline_asm",
            false,
            "private",
            &[],
            &sound,
            false,
            None,
            &[],
            "pending",
        );
        assert!(
            action.contains("register, memory, and target invariants"),
            "sound asm action `{action}` should keep the manual invariant review"
        );
        assert!(!action.contains("self-contradictory"));
    }

    #[test]
    fn pin_unchecked_guard_missing_next_action_routes_to_manual_invariant_review() {
        let human_route = [test_witness_route(WitnessKind::HumanDeepReview)];
        let summary = next_action_summary(
            &ReviewClass::GuardMissing,
            "pin_unchecked",
            false,
            "private",
            &human_route,
            &[],
            false,
            None,
            &[],
            "pending",
        );

        assert!(summary.contains("pin_unchecked"));
        assert!(summary.contains("move-prevention"));
        assert!(summary.contains("projection invariants"));
        assert!(summary.contains("guard evidence"));
        assert!(summary.contains("human deep-review receipt"));
        assert!(!summary.contains("local guard that discharges"));
    }

    #[test]
    fn unsafe_fn_call_guard_missing_next_action_routes_to_callee_contract_review() {
        let human_route = [test_witness_route(WitnessKind::HumanDeepReview)];
        let summary = next_action_summary(
            &ReviewClass::GuardMissing,
            "unsafe_fn_call",
            false,
            "private",
            &human_route,
            &[],
            false,
            None,
            &[],
            "pending",
        );

        assert!(summary.contains("unsafe_fn_call"));
        assert!(summary.contains("callee contract"));
        assert!(summary.contains("obligation-specific guard evidence"));
        assert!(!summary.contains("local guard that discharges"));
    }

    #[test]
    fn capped_repo_scan_prefers_source_roots_before_miscellaneous_rust_files() -> Result<(), String>
    {
        let root = unique_temp_dir("unsafe-review-capped-repo")?;
        fs::create_dir_all(root.join("benchmarks/haystacks/code"))
            .map_err(|err| format!("create benchmark dirs failed: {err}"))?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"capped-repo-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("benchmarks/haystacks/code/rust-library.rs"),
            "pub unsafe fn fixture_data() {}\n",
        )
        .map_err(|err| format!("write benchmark file failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), "pub unsafe fn source_root() {}\n")
            .map_err(|err| format!("write src file failed: {err}"))?;

        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: Some(1),
        })?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(output.cards.len(), 1);
        assert_eq!(output.summary.cards, 1);
        assert_eq!(
            output.cards[0].site.location.file,
            PathBuf::from("src/lib.rs")
        );
        assert_eq!(output.cards[0].site.owner, Some("source_root".to_string()));
        Ok(())
    }

    /// First narrow measured claim, #2231: within the declared aperture —
    /// single-line `NonNull::new_unchecked(ident)` with a plain identifier
    /// argument in the `nonnull_*` guard-shape fixtures — every seam is
    /// enumerated source-first (analyzer output is never consulted for the
    /// denominator), then each seam must produce exactly one
    /// `NonNullUnchecked` card whose non-nullness evidence is correct for
    /// the same pointer: present and naming the pointer on positive guard
    /// fixtures, absent on negative controls (reassigned, shadowed, or
    /// unrelated-pointer guards).
    ///
    /// The `nonnull_*` family scope is load-bearing, not a convenience:
    /// positivity is inferred from the guard-shape fixture name, which is
    /// only meaningful inside that family. A role-taxonomy fixture such as
    /// `mixed_source_roles` (#2227) holds a `SAFETY`-comment-only production
    /// seam with no code guard; the name rule would mislabel it positive
    /// while the analyzer correctly leaves its evidence missing (a `SAFETY`
    /// comment is not a guard). That seam is pinned by #2227's inventory
    /// test, not by this aperture.
    ///
    /// Fixture-bound by construction: this measures the pinned corpus, not
    /// unfamiliar code, and earns no global recall claim.
    #[test]
    fn nonnull_aperture_denominator_measures_same_pointer_evidence() -> Result<(), String> {
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let fixture_root = workspace.join("fixtures");
        let mut seams: Vec<(String, PathBuf, usize, String, bool)> = Vec::new();
        let mut entries = fs::read_dir(&fixture_root)
            .map_err(|err| format!("read fixtures failed: {err}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("read fixtures failed: {err}"))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if !entry.path().is_dir() {
                continue;
            }
            let fixture = entry.file_name().to_string_lossy().into_owned();
            if !fixture.starts_with("nonnull_") {
                continue;
            }
            collect_aperture_seams(&entry.path(), &entry.path(), &fixture, &mut seams)?;
        }
        assert!(!seams.is_empty(), "aperture denominator must not be empty");

        let mut recalled = 0usize;
        let mut evidence_correct = 0usize;
        let mut failures: Vec<String> = Vec::new();
        for (fixture, rel, line, pointer, positive) in &seams {
            let output = fixture_output(fixture)?;
            let cards: Vec<&ReviewCard> = output
                .cards
                .iter()
                .filter(|card| {
                    card.operation.family == OperationFamily::NonNullUnchecked
                        && card.site.location.line == *line
                })
                .collect();
            if cards.len() != 1 {
                failures.push(format!(
                    "{fixture} {}:{line}: expected 1 NonNullUnchecked card, found {}",
                    rel.display(),
                    cards.len()
                ));
                continue;
            }
            recalled += 1;
            let card = cards[0];
            let evidence = card
                .obligation_evidence
                .iter()
                .find(|evidence| evidence.obligation.key == "non-null");
            match (positive, evidence) {
                (true, Some(evidence))
                    if evidence.discharge.present
                        && evidence.discharge.summary.contains(pointer.as_str()) =>
                {
                    evidence_correct += 1;
                }
                (false, None) => {
                    evidence_correct += 1;
                }
                (false, Some(evidence)) if !evidence.discharge.present => {
                    evidence_correct += 1;
                }
                _ => failures.push(format!(
                    "{fixture} {}:{line}: same-pointer evidence wrong for pointer `{pointer}` (positive={positive})",
                    rel.display()
                )),
            }
        }
        assert!(
            failures.is_empty(),
            "aperture misses (denominator {}):\n{}",
            seams.len(),
            failures.join("\n")
        );
        assert_eq!(recalled, seams.len());
        assert_eq!(evidence_correct, seams.len());
        Ok(())
    }

    fn collect_aperture_seams(
        root: &std::path::Path,
        dir: &std::path::Path,
        fixture: &str,
        seams: &mut Vec<(String, PathBuf, usize, String, bool)>,
    ) -> Result<(), String> {
        let mut entries = fs::read_dir(dir)
            .map_err(|err| format!("read {} failed: {err}", dir.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("read {} failed: {err}", dir.display()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                collect_aperture_seams(root, &path, fixture, seams)?;
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            let text = fs::read_to_string(&path)
                .map_err(|err| format!("read {} failed: {err}", path.display()))?;
            for (idx, line) in text.lines().enumerate() {
                if let Some(pointer) = aperture_pointer(line) {
                    seams.push((
                        fixture.to_string(),
                        path.strip_prefix(root).unwrap_or(&path).to_path_buf(),
                        idx + 1,
                        pointer,
                        !fixture.contains("not_guard") && !fixture.contains("not_evidence"),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Declared aperture: one line contains `NonNull::new_unchecked(ident)`
    /// with a plain identifier argument and no turbofish. Returns the pointer
    /// identifier lowercased, matching the discharge summary convention
    /// (`nullability_guard_pointer` lowercases before summarizing), so the
    /// same-pointer substring check is case-stable. Everything else
    /// (multiline, turbofish, UFCS, macros, non-ident arguments) is outside
    /// the aperture by construction.
    fn aperture_pointer(line: &str) -> Option<String> {
        let marker = "NonNull::new_unchecked(";
        let start = line.find(marker)? + marker.len();
        let rest = &line[start..];
        let end = rest.find(')')?;
        let arg = rest[..end].trim();
        if arg.is_empty()
            || !arg
                .chars()
                .all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
            || arg.chars().next().is_some_and(|ch| ch.is_ascii_digit())
        {
            return None;
        }
        Some(arg.to_ascii_lowercase())
    }

    #[test]
    fn repo_scan_honors_discovery_filters_before_analysis() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-filtered-repo")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::create_dir_all(root.join("packages/pkg/src"))
            .map_err(|err| format!("create package src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"filtered-repo-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), "pub unsafe fn selected() {}\n")
            .map_err(|err| format!("write src file failed: {err}"))?;
        fs::write(
            root.join("packages/pkg/src/lib.rs"),
            "pub unsafe fn excluded() {}\n",
        )
        .map_err(|err| format!("write package file failed: {err}"))?;

        let output = analyze_with_discovery(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Repo,
                diff: DiffSource::NoneRepoScan,
                mode: AnalysisMode::Repo,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: None,
            },
            DiscoveryOptions {
                include: vec!["src/**/*.rs".to_string(), "packages/**/*.rs".to_string()],
                exclude: vec!["packages/**".to_string()],
                ..DiscoveryOptions::repo_defaults()
            },
        )?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(output.summary.rust_files, 1);
        assert_eq!(output.summary.changed_rust_files, 1);
        assert_eq!(output.cards.len(), 1);
        assert_eq!(
            output.cards[0].site.location.file,
            PathBuf::from("src/lib.rs")
        );
        Ok(())
    }

    #[test]
    fn repo_scan_status_reports_discovery_scanning_and_completion() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-repo-status")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"repo-status-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn read_header(ptr: *const u8) -> u32 { unsafe { ptr.cast::<u32>().read() } }\n",
        )
        .map_err(|err| format!("write src file failed: {err}"))?;

        let mut statuses = Vec::new();
        let output = analyze_with_discovery_and_progress(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Repo,
                diff: DiffSource::NoneRepoScan,
                mode: AnalysisMode::Repo,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: None,
            },
            DiscoveryOptions::repo_defaults(),
            |status| {
                statuses.push(status.clone());
                Ok(())
            },
        )?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            statuses
                .iter()
                .any(|status| status.phase == RepoScanPhase::Discovering)
        );
        assert!(
            statuses
                .iter()
                .any(|status| status.phase == RepoScanPhase::Scanning)
        );
        let complete = statuses
            .last()
            .ok_or_else(|| "expected at least one repo scan status".to_string())?;
        assert_eq!(complete.phase, RepoScanPhase::Complete);
        assert!(complete.completed);
        assert_eq!(complete.files_discovered, 1);
        assert_eq!(complete.files_scanned, 1);
        assert_eq!(complete.cards_found, output.cards.len());
        assert_eq!(complete.last_path, Some(PathBuf::from("src/lib.rs")));
        Ok(())
    }

    #[test]
    fn repo_scan_events_include_completed_file_snapshots() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-repo-events")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"repo-event-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), "pub unsafe fn source_root() {}\n")
            .map_err(|err| format!("write src file failed: {err}"))?;
        fs::write(root.join("src/z.rs"), "pub fn safe() {}\n")
            .map_err(|err| format!("write safe source failed: {err}"))?;

        let mut partials = Vec::new();
        let output = analyze_with_discovery_and_repo_events(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Repo,
                diff: DiffSource::NoneRepoScan,
                mode: AnalysisMode::Repo,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: Some(1),
            },
            DiscoveryOptions::repo_defaults(),
            |event| {
                if let Some(partial) = &event.partial_output
                    && event.status.phase == RepoScanPhase::Scanning
                    && event.status.files_scanned == 1
                {
                    partials.push(partial.clone());
                }
                Ok(())
            },
        )?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let first_partial = partials
            .first()
            .ok_or_else(|| "expected a partial snapshot after the first file".to_string())?;
        assert_eq!(first_partial.summary.rust_files, 2);
        assert_eq!(first_partial.summary.changed_rust_files, 2);
        assert_eq!(first_partial.cards.len(), 1);
        assert_eq!(
            first_partial.cards[0].site.location.file,
            PathBuf::from("src/lib.rs")
        );
        assert_eq!(output.cards.len(), 1);
        Ok(())
    }

    #[test]
    fn diff_summary_reports_mixed_language_scope_without_scanning_non_rust_files()
    -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-mixed-diff-summary")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"mixed-diff-summary-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), "pub unsafe fn source_root() {}\n")
            .map_err(|err| format!("write src file failed: {err}"))?;
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,0 +1,1 @@
+pub unsafe fn source_root() {}
diff --git a/src/js/buffer.ts b/src/js/buffer.ts
--- a/src/js/buffer.ts
+++ b/src/js/buffer.ts
@@ -1,0 +1,1 @@
+export const changed = true;
diff --git a/src/binding.cpp b/src/binding.cpp
--- a/src/binding.cpp
+++ b/src/binding.cpp
@@ -1,0 +1,1 @@
+void changed() {}
"#;

        let mut partials = Vec::new();
        let output = analyze_with_discovery_and_repo_events(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Diff,
                diff: DiffSource::Text(diff.to_string()),
                mode: AnalysisMode::Draft,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: None,
            },
            DiscoveryOptions::default(),
            |event| {
                if let Some(partial) = &event.partial_output
                    && event.status.phase == RepoScanPhase::Scanning
                    && event.status.files_scanned == 1
                {
                    partials.push(partial.clone());
                }
                Ok(())
            },
        )?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(output.summary.rust_files, 1);
        assert_eq!(output.summary.changed_files, 3);
        assert_eq!(output.summary.changed_rust_files, 1);
        assert_eq!(output.summary.changed_non_rust_files, 2);
        assert_eq!(output.cards.len(), 1);

        let first_partial = partials
            .first()
            .ok_or_else(|| "expected a partial snapshot after the first file".to_string())?;
        assert_eq!(first_partial.summary.changed_files, 3);
        assert_eq!(first_partial.summary.changed_rust_files, 1);
        assert_eq!(first_partial.summary.changed_non_rust_files, 2);
        assert_eq!(first_partial.cards.len(), 1);
        Ok(())
    }

    #[test]
    fn diff_scope_records_changed_rust_files_missing_from_the_root() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-unresolved-diff")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"unresolved-diff-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), "pub unsafe fn present() {}\n")
            .map_err(|err| format!("write src file failed: {err}"))?;
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,0 +1,1 @@
+pub unsafe fn present() {}
diff --git a/src/missing.rs b/src/missing.rs
--- a/src/missing.rs
+++ b/src/missing.rs
@@ -1,0 +1,1 @@
+pub unsafe fn absent() {}
"#;

        let mut partials = Vec::new();
        let output = analyze_with_discovery_and_repo_events(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Diff,
                diff: DiffSource::Text(diff.to_string()),
                mode: AnalysisMode::Draft,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: None,
            },
            DiscoveryOptions::default(),
            |event| {
                if let Some(partial) = &event.partial_output
                    && event.status.phase == RepoScanPhase::Scanning
                {
                    partials.push(partial.clone());
                }
                Ok(())
            },
        )?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(output.summary.changed_rust_files, 2);
        assert_eq!(
            output.unresolved_diff_files,
            BTreeSet::from([PathBuf::from("src/missing.rs")]),
            "the absent diff path must be recorded, not silently dropped"
        );
        assert!(
            output
                .diff_scoped_files
                .contains(&PathBuf::from("src/lib.rs")),
            "the present file must still resolve and scan"
        );
        assert!(
            partials
                .iter()
                .all(|partial| partial.unresolved_diff_files == output.unresolved_diff_files),
            "partial snapshots must carry the same narrowed-scope truth"
        );
        Ok(())
    }

    #[test]
    fn diff_scope_rejects_traversal_paths_without_failing() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-rejected-diff")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"rejected-diff-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), "pub unsafe fn present() {}\n")
            .map_err(|err| format!("write src file failed: {err}"))?;
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,0 +1,1 @@
+pub unsafe fn present() {}
diff --git a/etc/passwd.rs b/../../../../etc/passwd.rs
--- a/etc/passwd.rs
+++ b/../../../../etc/passwd.rs
@@ -1,0 +1,1 @@
+pub unsafe fn hostile() {}
"#;

        let output = analyze_with_discovery(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Diff,
                diff: DiffSource::Text(diff.to_string()),
                mode: AnalysisMode::Draft,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: None,
            },
            DiscoveryOptions::default(),
        )?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(output.summary.changed_rust_files, 2);
        assert!(
            output.unresolved_diff_files.is_empty(),
            "traversal paths are refusals, not wrong-root evidence: {:?}",
            output.unresolved_diff_files
        );
        assert_eq!(
            output.rejected_diff_files,
            BTreeSet::from([PathBuf::from("../../../../etc/passwd.rs")]),
        );
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn diff_scope_rejects_symlink_escaping_paths() -> Result<(), String> {
        let outside = unique_temp_dir("unsafe-review-rejected-outside")?;
        fs::create_dir_all(outside.join("src"))
            .map_err(|err| format!("create src failed: {err}"))?;
        let root = unique_temp_dir("unsafe-review-rejected-link-root")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"rejected-link-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), "pub unsafe fn present() {}\n")
            .map_err(|err| format!("write src file failed: {err}"))?;
        std::os::unix::fs::symlink(&outside, root.join("external-link"))
            .map_err(|err| format!("create symlink failed: {err}"))?;
        let diff = r#"diff --git a/external-link/src/lib.rs b/external-link/src/lib.rs
--- a/external-link/src/lib.rs
+++ b/external-link/src/lib.rs
@@ -1,0 +1,1 @@
+pub unsafe fn hostile() {}
"#;

        let output = analyze_with_discovery(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Diff,
                diff: DiffSource::Text(diff.to_string()),
                mode: AnalysisMode::Draft,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: None,
            },
            DiscoveryOptions::default(),
        )?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        fs::remove_dir_all(&outside).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(output.summary.changed_rust_files, 1);
        assert!(
            output.unresolved_diff_files.is_empty(),
            "symlink escapes are refusals, not wrong-root evidence: {:?}",
            output.unresolved_diff_files
        );
        assert_eq!(
            output.rejected_diff_files,
            BTreeSet::from([PathBuf::from("external-link/src/lib.rs")]),
        );
        Ok(())
    }

    #[test]
    fn operation_cards_inside_unsafe_fn_inherit_owner_safety_docs() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-owner-contract")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create src failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"owner-contract-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            r#"/// Advances a raw pointer.
///
/// # Safety
///
/// Caller must ensure `ptr.add(offset)` remains within the same allocation.
pub unsafe fn advance(ptr: *const u8, offset: usize) -> *const u8 {
    let _padding0 = offset;
    let _padding1 = offset;
    let _padding2 = offset;
    let _padding3 = offset;
    let _padding4 = offset;
    let _padding5 = offset;
    let _padding6 = offset;
    unsafe { ptr.add(offset) }
}
"#,
        )
        .map_err(|err| format!("write src file failed: {err}"))?;

        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let Some(card) = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::PointerArithmetic)
        else {
            return Err(format!(
                "expected pointer arithmetic card: {:#?}",
                output.cards
            ));
        };
        assert_eq!(card.site.owner, Some("advance".to_string()));
        assert!(
            card.contract.present,
            "operation card should inherit enclosing unsafe fn # Safety docs"
        );
        Ok(())
    }

    #[test]
    fn responsibility_safe_wrapper_bounds_evidence_requires_local_guard() -> Result<(), String> {
        // #2332: caller prose on a safe API cannot establish the local bounds obligation.
        for (guard, expected) in [
            ("assert!(i < bytes.len());", true),
            ("assert!(i < other.len());", false),
            ("", false),
        ] {
            let source = format!(
                r#"/// # Safety
/// The caller must ensure i < bytes.len().
pub fn read_at(bytes: &[u8], other: &[u8], i: usize) -> u8 {{
    {guard}
    // SAFETY: The caller guarantees the index is in bounds.
    unsafe {{ *bytes.get_unchecked(i) }}
}}
"#
            );
            let output = temp_source_output("unsafe-review-safe-wrapper-bounds", &source)?;
            let card = single_card("read_at", &output)?;
            assert_eq!(card.site.owner.as_deref(), Some("read_at"));
            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            let bounds = card
                .obligation_evidence
                .iter()
                .find(|row| row.obligation.key == "bounds")
                .ok_or_else(|| format!("missing bounds obligation for {guard:?}"))?;
            assert_eq!(bounds.discharge.present, expected, "guard: {guard:?}");
        }
        Ok(())
    }

    #[test]
    fn deref_of_get_unchecked_emits_only_the_get_unchecked_card() -> Result<(), String> {
        // Drift-lock for #2238: dereferencing the `&T`/`&mut T` returned by
        // `get_unchecked` cannot be UB by itself, so the deref arm must not
        // emit a second card for the same expression.
        let output = temp_source_output(
            "unsafe-review-deref-get-unchecked-dedup",
            r#"pub fn read_at(slice: &[u8], i: usize) -> u8 {
    assert!(i < slice.len());
    unsafe { *slice.get_unchecked(i) }
}

pub fn write_at(slice: &mut [u8], i: usize, v: u8) {
    assert!(i < slice.len());
    unsafe { *slice.get_unchecked_mut(i) = v; }
}

pub fn read_raw(ptr: *const u8) -> u8 {
    unsafe { *ptr }
}
"#,
        )?;
        let owned: Vec<(Option<String>, OperationFamily)> = output
            .cards
            .iter()
            .map(|card| (card.site.owner.clone(), card.operation.family.clone()))
            .collect();
        for owner in ["read_at", "write_at"] {
            let owner_families: Vec<OperationFamily> = owned
                .iter()
                .filter(|(name, _)| name.as_deref() == Some(owner))
                .map(|(_, family)| family.clone())
                .collect();
            assert_eq!(
                owner_families,
                vec![OperationFamily::GetUnchecked],
                "`{owner}` should emit only its get_unchecked card, got: {owner_families:?}"
            );
        }
        assert!(
            owned.contains(&(
                Some("read_raw".to_string()),
                OperationFamily::RawPointerDeref
            )),
            "genuine raw deref `*ptr` must still card, got: {owned:?}"
        );
        Ok(())
    }

    #[test]
    fn guard_missing_inside_documented_unsafe_fn_routes_to_caller_contract() -> Result<(), String> {
        // Drift-lock for #2236: an unguarded operation inside a documented
        // `unsafe fn` is GuardMissing (comment != guard), but the repair
        // direction must be caller-contract review of the named owner, not
        // local-guard construction.
        let output = temp_source_output(
            "unsafe-review-caller-contract-next-action",
            r#"/// Reads one byte.
///
/// # Safety
///
/// `ptr` must be valid for reads of one byte.
pub unsafe fn read_one(ptr: *const u8) -> u8 {
    unsafe { *ptr }
}

/// Reads one byte through a safe wrapper.
pub fn read_wrapped(ptr: *const u8) -> u8 {
    // SAFETY: ptr is live for this test fixture.
    unsafe { *ptr }
}
"#,
        )?;
        let Some(card) = output.cards.iter().find(|card| {
            card.operation.family == OperationFamily::RawPointerDeref
                && card.site.owner.as_deref() == Some("read_one")
        }) else {
            return Err(format!(
                "expected deref card owned by read_one: {:#?}",
                output.cards
            ));
        };
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(
            card.contract.present,
            "test pre-condition: enclosing # Safety docs should be inherited"
        );
        let na = &card.next_action.summary;
        assert!(
            na.contains("read_one") && na.contains("caller"),
            "inner-site next_action must route to caller-contract review of the owner; got: `{na}`"
        );
        assert!(
            !na.contains("local guard"),
            "inner-site next_action must not ask for a local guard; got: `{na}`"
        );

        // Safe-fn interior site with only a local rationale keeps the
        // local-guard repair direction.
        let Some(wrapped) = output.cards.iter().find(|card| {
            card.operation.family == OperationFamily::RawPointerDeref
                && card.site.owner.as_deref() == Some("read_wrapped")
        }) else {
            return Err(format!(
                "expected deref card owned by read_wrapped: {:#?}",
                output.cards
            ));
        };
        assert_eq!(wrapped.class, ReviewClass::GuardMissing);
        assert!(
            wrapped.next_action.summary.contains("local guard"),
            "safe-fn site must keep the local-guard repair direction; got: `{}`",
            wrapped.next_action.summary
        );
        Ok(())
    }

    #[test]
    fn unreached_card_cues_gate_commands_behind_test_first() -> Result<(), String> {
        // Drift-lock for #2240: a `miri test <owner>` command cannot work when
        // no test reaches the owner, so the confirmation cue must lead with
        // the test-first precondition instead of presenting the command as
        // directly runnable.
        let output = temp_source_output(
            "unsafe-review-unreached-test-first-cue",
            r#"pub fn lonely(ptr: *const u8) -> u8 {
    unsafe { *ptr }
}

pub fn accompanied(ptr: *const u8) -> u8 {
    unsafe { *ptr }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaches_accompanied() {
        let value = 7u8;
        assert_eq!(accompanied(&value as *const u8), 7);
    }
}
"#,
        )?;
        let cue_for = |owner: &str| -> Result<String, String> {
            let card = output
                .cards
                .iter()
                .find(|card| {
                    card.operation.family == OperationFamily::RawPointerDeref
                        && card.site.owner.as_deref() == Some(owner)
                })
                .ok_or_else(|| format!("expected deref card owned by {owner}"))?;
            Ok(crate::output::confirmation::build_this_first(card)
                .summary()
                .to_string())
        };
        let lonely_cue = cue_for("lonely")?;
        assert!(
            lonely_cue.contains("lonely") && lonely_cue.contains("test"),
            "unreached cue must gate behind a test-first step naming the owner; got: `{lonely_cue}`"
        );
        assert!(
            !lonely_cue.starts_with("Build/run"),
            "unreached cue must not present the command as directly runnable; got: `{lonely_cue}`"
        );
        let accompanied_cue = cue_for("accompanied")?;
        assert!(
            accompanied_cue.starts_with("Build/run"),
            "reached cue must keep the direct command; got: `{accompanied_cue}`"
        );
        Ok(())
    }

    #[test]
    fn public_unsafe_api_contract_evidence_requires_safety_docs() -> Result<(), String> {
        for fixture in [
            "public_unsafe_fn_missing_safety",
            "public_unsafe_trait_missing_safety",
            "public_unsafe_fn_safety_comment_not_docs",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.class, ReviewClass::ContractMissing);
            assert!(card.site.public_api_surface);
            assert!(!card.contract.present);
            assert!(
                card.contract.summary.contains("# Safety"),
                "{fixture} should ask for public safety docs"
            );
            assert!(
                card.missing.iter().any(|missing| missing.kind == "contract"
                    && missing.message.contains("public `# Safety`")),
                "{fixture} should not accept local SAFETY prose as public API docs"
            );
            assert!(
                card.next_action.summary.contains("public `# Safety`")
                    && !card.next_action.summary.contains("SAFETY:"),
                "{fixture} next action should require public safety docs, not a local SAFETY comment"
            );
            assert!(
                card.site.owner.is_some(),
                "{fixture} should preserve the public API owner in the card"
            );
        }
        Ok(())
    }

    #[test]
    fn documented_public_unsafe_api_does_not_require_local_guard() -> Result<(), String> {
        for fixture in [
            "public_unsafe_fn_with_safety_docs",
            "public_unsafe_fn_safety_colon_docs",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            // The fixture's test scope may or may not call the owner; either
            // GuardedUnwitnessed (reach + discharge present, witness missing) or
            // UnsafeUnreached (discharge present, reach missing) is acceptable here.
            // The invariant being tested: a documented public unsafe fn with guard
            // evidence must NOT produce a `guard` entry in `missing`.
            assert!(
                matches!(
                    card.class,
                    ReviewClass::GuardedUnwitnessed | ReviewClass::UnsafeUnreached
                ),
                "{fixture} should classify as guarded_unwitnessed or unsafe_unreached, got {:?}",
                card.class
            );
            assert!(card.site.public_api_surface);
            assert!(card.contract.present);
            assert!(card.discharge.present);
            assert!(
                !card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture} should not ask for local declaration guard evidence"
            );
            assert!(
                card.missing.iter().any(|missing| missing.kind == "witness"),
                "{fixture} should still preserve witness prompts"
            );
        }
        Ok(())
    }

    #[test]
    fn documented_private_unsafe_fn_does_not_require_local_guard() -> Result<(), String> {
        let output = fixture_output("documented_private_unsafe_fn")?;
        let card = single_card("documented_private_unsafe_fn", &output)?;

        // The fixture's test scope only uses `stringify!(private_ctrl)` — a bare
        // mention, not a call shape — so reach is correctly missing after the
        // call-shape enforcement.  GuardedUnwitnessed or UnsafeUnreached are both
        // valid; the invariant is that guard evidence does NOT appear in `missing`.
        assert!(
            matches!(
                card.class,
                ReviewClass::GuardedUnwitnessed | ReviewClass::UnsafeUnreached
            ),
            "documented_private_unsafe_fn should classify as guarded_unwitnessed or unsafe_unreached, got {:?}",
            card.class
        );
        assert!(!card.site.public_api_surface);
        assert!(card.contract.present);
        assert!(card.discharge.present);
        assert!(
            !card.missing.iter().any(|missing| missing.kind == "guard"),
            "documented private unsafe declarations should not ask for local declaration guard evidence"
        );
        assert!(
            card.missing.iter().any(|missing| missing.kind == "witness"),
            "documented private unsafe declarations should still preserve witness prompts"
        );
        Ok(())
    }

    #[test]
    fn unsafe_call_wrapper_uses_concrete_operation_family() -> Result<(), String> {
        let output = fixture_output("unsafe_fn_call_wrapper")?;
        let card = single_card("unsafe_fn_call_wrapper", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::UnsafeFnCall);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.id.0.contains("encode-utf8"));
        Ok(())
    }

    #[test]
    fn multiline_unsafe_call_wrapper_uses_concrete_operation_family() -> Result<(), String> {
        let output = fixture_output("multiline_unsafe_fn_call_wrapper")?;
        let card = single_card("multiline_unsafe_fn_call_wrapper", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::UnsafeFnCall);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.id.0.contains("encode-utf8"));
        Ok(())
    }

    #[test]
    fn unsafe_call_path_prefers_inner_unchecked_constructor_callee() {
        assert_eq!(
            unsafe_call_path("unsafe { Some(One::new_unchecked(needle)) }"),
            "new_unchecked"
        );
        assert_eq!(
            unsafe_call_path("unsafe { Some(One::new_unchecked::<Needle>(needle)) }"),
            "new_unchecked"
        );
        assert_eq!(
            unsafe_call_path("unsafe { self.reserve_rehash(hasher) }"),
            "reserve_rehash"
        );
    }

    #[test]
    fn unsafe_call_path_strips_trailing_turbofish_from_callee() {
        assert_eq!(
            unsafe_call_path("unsafe { crate::ffi::call_unchecked::<Header>(ptr) }"),
            "call_unchecked"
        );
        assert_eq!(
            unsafe_call_path("unsafe { self.call_unchecked::<Header>(ptr) }"),
            "call_unchecked"
        );
        assert_eq!(
            unsafe_call_path("unsafe { call_unchecked::<Header>(ptr) }"),
            "call_unchecked"
        );
        assert_eq!(
            unsafe_call_path("unsafe { crate::ffi::call_unchecked::<Option<Header>>(ptr) }"),
            "call_unchecked"
        );
    }

    #[test]
    fn unchecked_constructor_availability_guard_is_unsafe_call_evidence() -> Result<(), String> {
        for fixture in [
            "unchecked_constructor_availability_guard",
            "unchecked_constructor_availability_assert_guard",
            "unchecked_constructor_unavailable_return_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnsafeFnCall);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(card.discharge.present);
            assert!(obligation_discharge_present(card, "callee-contract"));
            assert!(card.site.snippet.contains("new_unchecked"));
            assert!(card.id.0.contains("new-unchecked"));
            assert!(!card.id.0.contains("-some-"));
        }
        Ok(())
    }

    #[test]
    fn unchecked_constructor_availability_guard_requires_same_receiver() -> Result<(), String> {
        for fixture in [
            "unchecked_constructor_other_availability_not_guard",
            "unchecked_constructor_availability_observed_not_guard",
            "unchecked_constructor_availability_closed_branch_not_guard",
            "unchecked_constructor_unavailable_return_comment_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnsafeFnCall);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "callee-contract"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture} must not resolve this card's guard prompt"
            );
            assert!(card.site.snippet.contains("One::new_unchecked"));
        }
        Ok(())
    }

    #[test]
    fn nonnull_new_guard_discharges_non_null_obligation() -> Result<(), String> {
        let output = fixture_output("nonnull_new_guard")?;
        let card = single_card("nonnull_new_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::NonNullUnchecked);
        // The fixture's test scope uses `stringify!(expose_nonnull)` — a bare mention,
        // not a call shape — so reach is correctly missing after call-shape enforcement.
        // The invariant: discharge is present (same-pointer null check) and guard is not
        // in the missing list.
        assert!(
            matches!(
                card.class,
                ReviewClass::GuardedUnwitnessed | ReviewClass::UnsafeUnreached
            ),
            "nonnull_new_guard should classify as guarded_unwitnessed or unsafe_unreached, got {:?}",
            card.class
        );
        assert!(card.discharge.present);
        assert!(obligation_discharge_present(card, "non-null"));
        assert!(
            card.missing.iter().all(|missing| missing.kind != "guard"),
            "NonNull::new guard evidence should resolve the local guard prompt"
        );
        assert!(card.id.0.contains("nonnull-unchecked"));
        Ok(())
    }

    #[test]
    fn nonnull_new_guard_variants_require_same_pointer_applicability() -> Result<(), String> {
        for fixture in [
            "nonnull_new_guard",
            "nonnull_if_let_new_guard",
            "nonnull_let_else_new_guard",
            "nonnull_match_new_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::NonNullUnchecked);
            // These fixtures use `stringify!(expose_nonnull)` — a bare mention,
            // not a call shape — so reach is correctly missing after call-shape
            // enforcement.  The invariant being tested is that a same-pointer
            // null check discharges the guard obligation; UnsafeUnreached still
            // satisfies that (discharge present, guard not in missing list).
            assert!(
                matches!(
                    card.class,
                    ReviewClass::GuardedUnwitnessed | ReviewClass::UnsafeUnreached
                ),
                "{fixture} should classify as guarded_unwitnessed or unsafe_unreached, got {:?}",
                card.class
            );
            assert!(card.discharge.present);
            assert!(obligation_discharge_present(card, "non-null"));
            assert!(
                card.missing.iter().all(|missing| missing.kind != "guard"),
                "{fixture} should resolve the local guard prompt with same-pointer evidence"
            );
            assert!(card.id.0.contains("nonnull-unchecked"));
        }
        Ok(())
    }

    #[test]
    fn nullability_keeps_pointer_live_open() -> Result<(), String> {
        // A same-receiver null check is genuine non-nullness evidence, but it
        // must not discharge the pointer-live obligation: the allocation may
        // still be dead, small, misaligned, or invalid to access.
        let output = fixture_output("raw_pointer_read_same_receiver_is_null_guard")?;
        let card = single_card("raw_pointer_read_same_receiver_is_null_guard", &output)?;

        assert!(
            !obligation_discharge_present(card, "pointer-live"),
            "null-only guard must leave pointer-live open"
        );
        let live = card
            .obligation_evidence
            .iter()
            .find(|evidence| evidence.obligation.key == "pointer-live")
            .ok_or_else(|| "card must carry a pointer-live obligation".to_string())?;
        assert!(
            live.discharge
                .summary
                .contains("Nullability guard code was detected"),
            "the observed null check must be retained as a true fact: {}",
            live.discharge.summary
        );
        assert!(
            live.discharge
                .summary
                .contains("liveness remains unresolved"),
            "the residual obligation must stay visible: {}",
            live.discharge.summary
        );
        assert!(
            card.next_action.summary.contains("pointer is live"),
            "next action must still require liveness evidence: {}",
            card.next_action.summary
        );
        Ok(())
    }

    #[test]
    fn same_origin_keeps_pointer_live_present() -> Result<(), String> {
        // Genuine same-origin evidence still discharges pointer-live with
        // unchanged wording.
        let output = fixture_output("vec_from_raw_parts_manuallydrop_origin")?;
        let card = single_card("vec_from_raw_parts_manuallydrop_origin", &output)?;

        assert!(
            obligation_discharge_present(card, "pointer-live"),
            "same-origin evidence must keep pointer-live present"
        );
        let live = card
            .obligation_evidence
            .iter()
            .find(|evidence| evidence.obligation.key == "pointer-live")
            .ok_or_else(|| "card must carry a pointer-live obligation".to_string())?;
        assert_eq!(
            live.discharge.summary,
            "Vec::from_raw_parts same-origin pointer/capacity evidence was detected"
        );
        Ok(())
    }

    #[test]
    fn nonnull_new_guard_for_other_pointer_is_not_evidence() -> Result<(), String> {
        let output = fixture_output("nonnull_other_guard_not_evidence")?;
        let card = single_card("nonnull_other_guard_not_evidence", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::NonNullUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "non-null"));
        assert!(
            card.missing.iter().any(|missing| missing.kind == "guard"),
            "checking a different pointer must not resolve this card's guard prompt"
        );
        assert!(card.id.0.contains("nonnull-unchecked"));
        Ok(())
    }

    #[test]
    fn nonnull_is_null_branch_must_exit_to_count_as_guard() -> Result<(), String> {
        for fixture in [
            "nonnull_is_null_nonreturning_not_guard",
            "nonnull_is_null_return_comment_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::NonNullUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "non-null"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture}: observing null without exiting must not resolve this card's guard prompt"
            );
            assert!(card.id.0.contains("nonnull-unchecked"));
        }
        Ok(())
    }

    #[test]
    fn nonnull_new_observation_is_not_guard_evidence() -> Result<(), String> {
        let output = fixture_output("nonnull_observed_not_guard")?;
        let card = single_card("nonnull_observed_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::NonNullUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "non-null"));
        assert!(
            card.missing.iter().any(|missing| missing.kind == "guard"),
            "observing NonNull::new without checking the result must not resolve this card's guard prompt"
        );
        assert!(card.id.0.contains("nonnull-unchecked"));
        Ok(())
    }

    #[test]
    fn nonnull_post_check_is_not_guard_evidence() -> Result<(), String> {
        let output = fixture_output("nonnull_post_check_not_guard")?;
        let card = single_card("nonnull_post_check_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::NonNullUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "non-null"));
        assert!(
            card.missing.iter().any(|missing| missing.kind == "guard"),
            "checking the pointer after NonNull::new_unchecked must not resolve this card's guard prompt"
        );
        assert!(card.id.0.contains("new-unchecked"));
        Ok(())
    }

    #[test]
    fn nonnull_pointer_evidence_rejects_stale_reassignment_shadowing_or_cast_target()
    -> Result<(), String> {
        for fixture in [
            "nonnull_new_reassigned_ptr_not_guard",
            "nonnull_new_shadowed_ptr_not_guard",
            "nonnull_cast_checked_pointer_not_guard",
            "nonnull_method_receiver_reassigned_not_guard",
            "nonnull_method_receiver_shadowed_not_guard",
            "nonnull_is_null_reassigned_ptr_not_guard",
            "nonnull_is_null_shadowed_ptr_not_guard",
            "nonnull_is_null_open_branch_shadowed_ptr_not_guard",
            "nonnull_if_let_new_reassigned_ptr_not_guard",
            "nonnull_if_let_new_shadowed_ptr_not_guard",
            "nonnull_let_else_new_reassigned_ptr_not_guard",
            "nonnull_let_else_new_shadowed_ptr_not_guard",
            "nonnull_match_new_reassigned_ptr_not_guard",
            "nonnull_match_new_shadowed_ptr_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::NonNullUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "non-null"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture} must keep stale pointer evidence from resolving the guard prompt"
            );
            assert!(card.id.0.contains("nonnull-unchecked"));
        }
        Ok(())
    }

    #[test]
    fn nested_unsafe_operation_does_not_emit_parent_duplicate() -> Result<(), String> {
        let output = fixture_output("nested_unsafe_operation_call_dedupe")?;
        let card = single_card("nested_unsafe_operation_call_dedupe", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::NonNullUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(card, "non-null"));
        assert!(card.id.0.contains("nonnull-unchecked"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_uses_bounds_operation_family() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_bounds")?;
        let card = single_card("get_unchecked_mut_bounds", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::Bounds));
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(card.id.0.contains("get-unchecked-mut"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_bounds_evidence_is_discharged() -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_get_probe_guard",
            "get_unchecked_mut_get_probe_early_return_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(card.discharge.present);
            assert!(obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_pattern_evidence_is_discharged() -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_if_let_get_guard",
            "get_unchecked_mut_let_else_get_guard",
            "get_unchecked_mut_match_get_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(card.discharge.present);
            assert!(obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_len_branch_evidence_respects_branch_shape() -> Result<(), String> {
        let conjunct = fixture_output("get_unchecked_mut_conjunct_len_guard")?;
        let conjunct_card = single_card("get_unchecked_mut_conjunct_len_guard", &conjunct)?;
        assert_eq!(conjunct_card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(
            conjunct_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(conjunct_card.class, ReviewClass::GuardedUnwitnessed);
        assert!(conjunct_card.discharge.present);
        assert!(obligation_discharge_present(conjunct_card, "bounds"));

        let disjunct = fixture_output("get_unchecked_mut_disjunct_len_not_guard")?;
        let disjunct_card = single_card("get_unchecked_mut_disjunct_len_not_guard", &disjunct)?;
        assert_eq!(disjunct_card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(
            disjunct_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(disjunct_card.class, ReviewClass::GuardMissing);
        assert!(!disjunct_card.discharge.present);
        assert!(!obligation_discharge_present(disjunct_card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_len_evidence_rejects_comment_only_return() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_return_comment_not_guard")?;
        let card = single_card("get_unchecked_mut_return_comment_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_len_evidence_rejects_other_receiver() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_other_len_not_guard")?;
        let card = single_card("get_unchecked_mut_other_len_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_len_evidence_rejects_post_check() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_post_check_not_guard")?;
        let card = single_card("get_unchecked_mut_post_check_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_len_evidence_rejects_observed_bounds() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_bounds_observed_not_guard")?;
        let card = single_card("get_unchecked_mut_bounds_observed_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_len_evidence_rejects_closed_bounds() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_closed_bounds_not_guard")?;
        let card = single_card("get_unchecked_mut_closed_bounds_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_len_evidence_rejects_reassigned_index() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_reassigned_index_not_guard")?;
        let card = single_card("get_unchecked_mut_reassigned_index_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_len_evidence_rejects_compound_reassigned_index() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_compound_reassigned_index_not_guard")?;
        let card = single_card(
            "get_unchecked_mut_compound_reassigned_index_not_guard",
            &output,
        )?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_len_evidence_rejects_shadowed_index() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_shadowed_index_not_guard")?;
        let card = single_card("get_unchecked_mut_shadowed_index_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_evidence_rejects_reassigned_index() -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_get_probe_reassigned_index_not_guard",
            "get_unchecked_mut_get_probe_early_return_reassigned_index_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_evidence_rejects_shadowed_index() -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_get_probe_shadowed_index_not_guard",
            "get_unchecked_mut_get_probe_early_return_shadowed_index_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_evidence_rejects_reassigned_receiver() -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_get_probe_reassigned_receiver_not_guard",
            "get_unchecked_mut_get_probe_early_return_reassigned_receiver_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_evidence_rejects_shadowed_receiver() -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_get_probe_shadowed_receiver_not_guard",
            "get_unchecked_mut_get_probe_early_return_shadowed_receiver_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_evidence_rejects_reassigned_receiver_path() -> Result<(), String>
    {
        let output =
            fixture_output("get_unchecked_mut_get_probe_reassigned_receiver_path_not_guard")?;
        let card = single_card(
            "get_unchecked_mut_get_probe_reassigned_receiver_path_not_guard",
            &output,
        )?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_evidence_rejects_shadowed_receiver_path() -> Result<(), String> {
        let output =
            fixture_output("get_unchecked_mut_get_probe_shadowed_receiver_path_not_guard")?;
        let card = single_card(
            "get_unchecked_mut_get_probe_shadowed_receiver_path_not_guard",
            &output,
        )?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_evidence_rejects_other_slice() -> Result<(), String> {
        let output = fixture_output("get_unchecked_mut_get_probe_other_slice_not_guard")?;
        let card = single_card("get_unchecked_mut_get_probe_other_slice_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_pattern_evidence_rejects_reassigned_index() -> Result<(), String>
    {
        for fixture in [
            "get_unchecked_mut_if_let_get_reassigned_index_not_guard",
            "get_unchecked_mut_let_else_get_reassigned_index_not_guard",
            "get_unchecked_mut_match_get_reassigned_index_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_pattern_evidence_rejects_shadowed_index() -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_if_let_get_shadowed_index_not_guard",
            "get_unchecked_mut_let_else_get_shadowed_index_not_guard",
            "get_unchecked_mut_match_get_shadowed_index_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_pattern_evidence_rejects_reassigned_receiver()
    -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_if_let_get_reassigned_receiver_not_guard",
            "get_unchecked_mut_let_else_get_reassigned_receiver_not_guard",
            "get_unchecked_mut_match_get_reassigned_receiver_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_pattern_evidence_rejects_shadowed_receiver() -> Result<(), String>
    {
        for fixture in [
            "get_unchecked_mut_if_let_get_shadowed_receiver_not_guard",
            "get_unchecked_mut_let_else_get_shadowed_receiver_not_guard",
            "get_unchecked_mut_match_get_shadowed_receiver_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_pattern_evidence_rejects_reassigned_receiver_path()
    -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_if_let_get_reassigned_receiver_path_not_guard",
            "get_unchecked_mut_let_else_get_reassigned_receiver_path_not_guard",
            "get_unchecked_mut_match_get_reassigned_receiver_path_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_get_probe_pattern_evidence_rejects_shadowed_receiver_path()
    -> Result<(), String> {
        for fixture in [
            "get_unchecked_mut_if_let_get_shadowed_receiver_path_not_guard",
            "get_unchecked_mut_let_else_get_shadowed_receiver_path_not_guard",
            "get_unchecked_mut_match_get_shadowed_receiver_path_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::GetUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "bounds"));
        }
        Ok(())
    }

    #[test]
    fn get_unchecked_mut_bounds_evidence_requires_same_receiver() -> Result<(), String> {
        let guarded = fixture_output("get_unchecked_mut_len_guard")?;
        let guarded_card = single_card("get_unchecked_mut_len_guard", &guarded)?;
        assert_eq!(guarded_card.operation.family, OperationFamily::GetUnchecked);
        assert_eq!(guarded_card.class, ReviewClass::GuardedUnwitnessed);
        assert!(obligation_discharge_present(guarded_card, "bounds"));

        let other_guard = fixture_output("get_unchecked_mut_other_len_not_guard")?;
        let other_guard_card = single_card("get_unchecked_mut_other_len_not_guard", &other_guard)?;
        assert_eq!(
            other_guard_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(other_guard_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(other_guard_card, "bounds"));

        let post_check = fixture_output("get_unchecked_mut_post_check_not_guard")?;
        let post_check_card = single_card("get_unchecked_mut_post_check_not_guard", &post_check)?;
        assert_eq!(
            post_check_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(post_check_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(post_check_card, "bounds"));

        let observed_bounds = fixture_output("get_unchecked_mut_bounds_observed_not_guard")?;
        let observed_bounds_card = single_card(
            "get_unchecked_mut_bounds_observed_not_guard",
            &observed_bounds,
        )?;
        assert_eq!(
            observed_bounds_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(observed_bounds_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(
            observed_bounds_card,
            "bounds"
        ));

        let closed_bounds = fixture_output("get_unchecked_mut_closed_bounds_not_guard")?;
        let closed_bounds_card =
            single_card("get_unchecked_mut_closed_bounds_not_guard", &closed_bounds)?;
        assert_eq!(
            closed_bounds_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(closed_bounds_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(closed_bounds_card, "bounds"));

        let reassigned_index = fixture_output("get_unchecked_mut_reassigned_index_not_guard")?;
        let reassigned_index_card = single_card(
            "get_unchecked_mut_reassigned_index_not_guard",
            &reassigned_index,
        )?;
        assert_eq!(
            reassigned_index_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(reassigned_index_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(
            reassigned_index_card,
            "bounds"
        ));

        let compound_reassigned_index =
            fixture_output("get_unchecked_mut_compound_reassigned_index_not_guard")?;
        let compound_reassigned_index_card = single_card(
            "get_unchecked_mut_compound_reassigned_index_not_guard",
            &compound_reassigned_index,
        )?;
        assert_eq!(
            compound_reassigned_index_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            compound_reassigned_index_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            compound_reassigned_index_card,
            "bounds"
        ));

        let shadowed_index = fixture_output("get_unchecked_mut_shadowed_index_not_guard")?;
        let shadowed_index_card = single_card(
            "get_unchecked_mut_shadowed_index_not_guard",
            &shadowed_index,
        )?;
        assert_eq!(
            shadowed_index_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(shadowed_index_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(shadowed_index_card, "bounds"));

        let shadowed_probe_index =
            fixture_output("get_unchecked_mut_get_probe_shadowed_index_not_guard")?;
        let shadowed_probe_index_card = single_card(
            "get_unchecked_mut_get_probe_shadowed_index_not_guard",
            &shadowed_probe_index,
        )?;
        assert_eq!(
            shadowed_probe_index_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(shadowed_probe_index_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(
            shadowed_probe_index_card,
            "bounds"
        ));

        let reassigned_receiver =
            fixture_output("get_unchecked_mut_reassigned_receiver_not_guard")?;
        let reassigned_receiver_card = single_card(
            "get_unchecked_mut_reassigned_receiver_not_guard",
            &reassigned_receiver,
        )?;
        assert_eq!(
            reassigned_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(reassigned_receiver_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(
            reassigned_receiver_card,
            "bounds"
        ));

        let reassigned_receiver_path =
            fixture_output("get_unchecked_mut_reassigned_receiver_path_not_guard")?;
        let reassigned_receiver_path_card = single_card(
            "get_unchecked_mut_reassigned_receiver_path_not_guard",
            &reassigned_receiver_path,
        )?;
        assert_eq!(
            reassigned_receiver_path_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            reassigned_receiver_path_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            reassigned_receiver_path_card,
            "bounds"
        ));

        let shadowed_receiver = fixture_output("get_unchecked_mut_shadowed_receiver_not_guard")?;
        let shadowed_receiver_card = single_card(
            "get_unchecked_mut_shadowed_receiver_not_guard",
            &shadowed_receiver,
        )?;
        assert_eq!(
            shadowed_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(shadowed_receiver_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(
            shadowed_receiver_card,
            "bounds"
        ));

        let reassigned_probe_receiver =
            fixture_output("get_unchecked_mut_get_probe_reassigned_receiver_not_guard")?;
        let reassigned_probe_receiver_card = single_card(
            "get_unchecked_mut_get_probe_reassigned_receiver_not_guard",
            &reassigned_probe_receiver,
        )?;
        assert_eq!(
            reassigned_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            reassigned_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            reassigned_probe_receiver_card,
            "bounds"
        ));

        let reassigned_probe_receiver_path =
            fixture_output("get_unchecked_mut_get_probe_reassigned_receiver_path_not_guard")?;
        let reassigned_probe_receiver_path_card = single_card(
            "get_unchecked_mut_get_probe_reassigned_receiver_path_not_guard",
            &reassigned_probe_receiver_path,
        )?;
        assert_eq!(
            reassigned_probe_receiver_path_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            reassigned_probe_receiver_path_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            reassigned_probe_receiver_path_card,
            "bounds"
        ));

        let shadowed_probe_receiver_path =
            fixture_output("get_unchecked_mut_get_probe_shadowed_receiver_path_not_guard")?;
        let shadowed_probe_receiver_path_card = single_card(
            "get_unchecked_mut_get_probe_shadowed_receiver_path_not_guard",
            &shadowed_probe_receiver_path,
        )?;
        assert_eq!(
            shadowed_probe_receiver_path_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_probe_receiver_path_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_probe_receiver_path_card,
            "bounds"
        ));

        let shadowed_probe_receiver =
            fixture_output("get_unchecked_mut_get_probe_shadowed_receiver_not_guard")?;
        let shadowed_probe_receiver_card = single_card(
            "get_unchecked_mut_get_probe_shadowed_receiver_not_guard",
            &shadowed_probe_receiver,
        )?;
        assert_eq!(
            shadowed_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_probe_receiver_card,
            "bounds"
        ));

        let stale_return_probe_receiver = fixture_output(
            "get_unchecked_mut_get_probe_early_return_reassigned_receiver_not_guard",
        )?;
        let stale_return_probe_receiver_card = single_card(
            "get_unchecked_mut_get_probe_early_return_reassigned_receiver_not_guard",
            &stale_return_probe_receiver,
        )?;
        assert_eq!(
            stale_return_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            stale_return_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            stale_return_probe_receiver_card,
            "bounds"
        ));

        let shadowed_return_probe_index =
            fixture_output("get_unchecked_mut_get_probe_early_return_shadowed_index_not_guard")?;
        let shadowed_return_probe_index_card = single_card(
            "get_unchecked_mut_get_probe_early_return_shadowed_index_not_guard",
            &shadowed_return_probe_index,
        )?;
        assert_eq!(
            shadowed_return_probe_index_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_return_probe_index_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_return_probe_index_card,
            "bounds"
        ));

        let shadowed_return_probe_receiver =
            fixture_output("get_unchecked_mut_get_probe_early_return_shadowed_receiver_not_guard")?;
        let shadowed_return_probe_receiver_card = single_card(
            "get_unchecked_mut_get_probe_early_return_shadowed_receiver_not_guard",
            &shadowed_return_probe_receiver,
        )?;
        assert_eq!(
            shadowed_return_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_return_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_return_probe_receiver_card,
            "bounds"
        ));

        let shadowed_if_let_probe_index =
            fixture_output("get_unchecked_mut_if_let_get_shadowed_index_not_guard")?;
        let shadowed_if_let_probe_index_card = single_card(
            "get_unchecked_mut_if_let_get_shadowed_index_not_guard",
            &shadowed_if_let_probe_index,
        )?;
        assert_eq!(
            shadowed_if_let_probe_index_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_if_let_probe_index_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_if_let_probe_index_card,
            "bounds"
        ));

        let stale_if_let_probe_receiver =
            fixture_output("get_unchecked_mut_if_let_get_reassigned_receiver_not_guard")?;
        let stale_if_let_probe_receiver_card = single_card(
            "get_unchecked_mut_if_let_get_reassigned_receiver_not_guard",
            &stale_if_let_probe_receiver,
        )?;
        assert_eq!(
            stale_if_let_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            stale_if_let_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            stale_if_let_probe_receiver_card,
            "bounds"
        ));

        let stale_if_let_probe_receiver_path =
            fixture_output("get_unchecked_mut_if_let_get_reassigned_receiver_path_not_guard")?;
        let stale_if_let_probe_receiver_path_card = single_card(
            "get_unchecked_mut_if_let_get_reassigned_receiver_path_not_guard",
            &stale_if_let_probe_receiver_path,
        )?;
        assert_eq!(
            stale_if_let_probe_receiver_path_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            stale_if_let_probe_receiver_path_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            stale_if_let_probe_receiver_path_card,
            "bounds"
        ));

        let shadowed_if_let_probe_receiver_path =
            fixture_output("get_unchecked_mut_if_let_get_shadowed_receiver_path_not_guard")?;
        let shadowed_if_let_probe_receiver_path_card = single_card(
            "get_unchecked_mut_if_let_get_shadowed_receiver_path_not_guard",
            &shadowed_if_let_probe_receiver_path,
        )?;
        assert_eq!(
            shadowed_if_let_probe_receiver_path_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_if_let_probe_receiver_path_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_if_let_probe_receiver_path_card,
            "bounds"
        ));

        let shadowed_if_let_probe_receiver =
            fixture_output("get_unchecked_mut_if_let_get_shadowed_receiver_not_guard")?;
        let shadowed_if_let_probe_receiver_card = single_card(
            "get_unchecked_mut_if_let_get_shadowed_receiver_not_guard",
            &shadowed_if_let_probe_receiver,
        )?;
        assert_eq!(
            shadowed_if_let_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_if_let_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_if_let_probe_receiver_card,
            "bounds"
        ));

        let shadowed_let_else_probe_index =
            fixture_output("get_unchecked_mut_let_else_get_shadowed_index_not_guard")?;
        let shadowed_let_else_probe_index_card = single_card(
            "get_unchecked_mut_let_else_get_shadowed_index_not_guard",
            &shadowed_let_else_probe_index,
        )?;
        assert_eq!(
            shadowed_let_else_probe_index_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_let_else_probe_index_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_let_else_probe_index_card,
            "bounds"
        ));

        let stale_let_else_probe_receiver =
            fixture_output("get_unchecked_mut_let_else_get_reassigned_receiver_not_guard")?;
        let stale_let_else_probe_receiver_card = single_card(
            "get_unchecked_mut_let_else_get_reassigned_receiver_not_guard",
            &stale_let_else_probe_receiver,
        )?;
        assert_eq!(
            stale_let_else_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            stale_let_else_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            stale_let_else_probe_receiver_card,
            "bounds"
        ));

        let stale_let_else_probe_receiver_path =
            fixture_output("get_unchecked_mut_let_else_get_reassigned_receiver_path_not_guard")?;
        let stale_let_else_probe_receiver_path_card = single_card(
            "get_unchecked_mut_let_else_get_reassigned_receiver_path_not_guard",
            &stale_let_else_probe_receiver_path,
        )?;
        assert_eq!(
            stale_let_else_probe_receiver_path_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            stale_let_else_probe_receiver_path_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            stale_let_else_probe_receiver_path_card,
            "bounds"
        ));

        let shadowed_let_else_probe_receiver_path =
            fixture_output("get_unchecked_mut_let_else_get_shadowed_receiver_path_not_guard")?;
        let shadowed_let_else_probe_receiver_path_card = single_card(
            "get_unchecked_mut_let_else_get_shadowed_receiver_path_not_guard",
            &shadowed_let_else_probe_receiver_path,
        )?;
        assert_eq!(
            shadowed_let_else_probe_receiver_path_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_let_else_probe_receiver_path_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_let_else_probe_receiver_path_card,
            "bounds"
        ));

        let shadowed_let_else_probe_receiver =
            fixture_output("get_unchecked_mut_let_else_get_shadowed_receiver_not_guard")?;
        let shadowed_let_else_probe_receiver_card = single_card(
            "get_unchecked_mut_let_else_get_shadowed_receiver_not_guard",
            &shadowed_let_else_probe_receiver,
        )?;
        assert_eq!(
            shadowed_let_else_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_let_else_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_let_else_probe_receiver_card,
            "bounds"
        ));

        let shadowed_match_probe_index =
            fixture_output("get_unchecked_mut_match_get_shadowed_index_not_guard")?;
        let shadowed_match_probe_index_card = single_card(
            "get_unchecked_mut_match_get_shadowed_index_not_guard",
            &shadowed_match_probe_index,
        )?;
        assert_eq!(
            shadowed_match_probe_index_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_match_probe_index_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_match_probe_index_card,
            "bounds"
        ));

        let stale_match_probe_receiver =
            fixture_output("get_unchecked_mut_match_get_reassigned_receiver_not_guard")?;
        let stale_match_probe_receiver_card = single_card(
            "get_unchecked_mut_match_get_reassigned_receiver_not_guard",
            &stale_match_probe_receiver,
        )?;
        assert_eq!(
            stale_match_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            stale_match_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            stale_match_probe_receiver_card,
            "bounds"
        ));

        let stale_match_probe_receiver_path =
            fixture_output("get_unchecked_mut_match_get_reassigned_receiver_path_not_guard")?;
        let stale_match_probe_receiver_path_card = single_card(
            "get_unchecked_mut_match_get_reassigned_receiver_path_not_guard",
            &stale_match_probe_receiver_path,
        )?;
        assert_eq!(
            stale_match_probe_receiver_path_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            stale_match_probe_receiver_path_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            stale_match_probe_receiver_path_card,
            "bounds"
        ));

        let shadowed_match_probe_receiver_path =
            fixture_output("get_unchecked_mut_match_get_shadowed_receiver_path_not_guard")?;
        let shadowed_match_probe_receiver_path_card = single_card(
            "get_unchecked_mut_match_get_shadowed_receiver_path_not_guard",
            &shadowed_match_probe_receiver_path,
        )?;
        assert_eq!(
            shadowed_match_probe_receiver_path_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_match_probe_receiver_path_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_match_probe_receiver_path_card,
            "bounds"
        ));

        let shadowed_match_probe_receiver =
            fixture_output("get_unchecked_mut_match_get_shadowed_receiver_not_guard")?;
        let shadowed_match_probe_receiver_card = single_card(
            "get_unchecked_mut_match_get_shadowed_receiver_not_guard",
            &shadowed_match_probe_receiver,
        )?;
        assert_eq!(
            shadowed_match_probe_receiver_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(
            shadowed_match_probe_receiver_card.class,
            ReviewClass::GuardMissing
        );
        assert!(!obligation_discharge_present(
            shadowed_match_probe_receiver_card,
            "bounds"
        ));

        let other_slice_probe =
            fixture_output("get_unchecked_mut_get_probe_other_slice_not_guard")?;
        let other_slice_probe_card = single_card(
            "get_unchecked_mut_get_probe_other_slice_not_guard",
            &other_slice_probe,
        )?;
        assert_eq!(
            other_slice_probe_card.operation.family,
            OperationFamily::GetUnchecked
        );
        assert_eq!(other_slice_probe_card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(
            other_slice_probe_card,
            "bounds"
        ));
        Ok(())
    }

    #[test]
    fn pin_new_unchecked_uses_pin_operation_family() -> Result<(), String> {
        let output = fixture_output("pin_new_unchecked")?;
        let card = single_card("pin_new_unchecked", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PinUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::PinInvariant));
        assert!(!obligation_discharge_present(card, "pin"));
        assert!(
            card.next_action.verify_commands.is_empty(),
            "Pin invariant review should not invent a generic witness command"
        );
        assert!(card.id.0.contains("new-unchecked"));
        Ok(())
    }

    #[test]
    fn adjacent_unchanged_unsafe_fn_is_not_reported_by_neighboring_change() -> Result<(), String> {
        let output = fixture_output("adjacent_unchanged_unsafe_fn_no_card")?;

        assert!(
            output.cards.is_empty(),
            "neighboring safe-code changes should not report an unchanged unsafe declaration"
        );
        Ok(())
    }

    #[test]
    fn slice_from_raw_parts_mut_uses_slice_operation_family() -> Result<(), String> {
        let output = fixture_output("slice_from_raw_parts_mut")?;
        let card = single_card("slice_from_raw_parts_mut", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::SliceFromRawParts);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.id.0.contains("from-raw-parts-mut"));
        Ok(())
    }

    #[test]
    fn slice_from_raw_parts_mut_maybeuninit_evidence_requires_slice_context() -> Result<(), String>
    {
        let output = fixture_output("slice_from_raw_parts_mut_other_maybeuninit_not_guard")?;
        let card = single_card(
            "slice_from_raw_parts_mut_other_maybeuninit_not_guard",
            &output,
        )?;

        assert_eq!(card.operation.family, OperationFamily::SliceFromRawParts);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(card, "initialized"));
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_after_descriptor_capture_emits_advisory_card() -> Result<(), String> {
        let output = temp_source_output(
            "unsafe-review-js-buffer-reentry",
            r#"
pub struct JSValue;
pub struct GlobalObject;
pub struct Options;
pub struct StringOrBuffer;

impl StringOrBuffer {
    pub fn from_js(_global: &mut GlobalObject, _value: JSValue) -> Result<Self, ()> {
        Ok(Self)
    }

    pub fn byte_slice(&self) -> &[u8] {
        &[]
    }
}

impl Options {
    pub fn get(&self, _global: &mut GlobalObject, _name: &str) -> Result<i32, ()> {
        Ok(1)
    }
}

pub fn zstd_sync(
    global: &mut GlobalObject,
    arg0: JSValue,
    options: Options,
) -> Result<usize, ()> {
    let input = StringOrBuffer::from_js(global, arg0)?;
    let level = options.get(global, "level")?;
    native_compress(&input, level)
}

fn native_compress(input: &StringOrBuffer, level: i32) -> Result<usize, ()> {
    let bytes = input.byte_slice();
    Ok(bytes.len() + level as usize)
}
"#,
        )?;
        let card = single_card("js_buffer_reentry", &output)?;

        assert_eq!(
            card.operation.family,
            OperationFamily::StableByteSourceGetterReentry
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert_eq!(card.proof_path, ProofPath::ObservableRedGreen);
        assert_eq!(card.site.owner.as_deref(), Some("zstd_sync"));
        assert!(
            card.operation
                .expression
                .contains("stable-byte-source-getter-reentry")
        );
        assert!(
            card.operation
                .expression
                .contains("StringOrBuffer::from_js")
        );
        assert!(card.operation.expression.contains("options.get"));
        assert!(card.operation.expression.contains("native_compress"));
        assert!(
            card.next_action
                .summary
                .contains("observable-red-green proof path")
        );
        assert!(
            card.routes
                .iter()
                .any(|route| route.kind == WitnessKind::HumanDeepReview)
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_heuristic_respects_capture_before_reentry_order() -> Result<(), String> {
        let output = temp_source_output(
            "unsafe-review-js-buffer-reentry-negative",
            r#"
pub struct JSValue;
pub struct GlobalObject;
pub struct Options;
pub struct StringOrBuffer;

impl StringOrBuffer {
    pub fn from_js(_global: &mut GlobalObject, _value: JSValue) -> Result<Self, ()> {
        Ok(Self)
    }

    pub fn byte_slice(&self) -> &[u8] {
        &[]
    }
}

impl Options {
    pub fn get(&self, _global: &mut GlobalObject, _name: &str) -> Result<i32, ()> {
        Ok(1)
    }
}

pub fn zstd_sync(
    global: &mut GlobalObject,
    arg0: JSValue,
    options: Options,
) -> Result<usize, ()> {
    let level = options.get(global, "level")?;
    let input = StringOrBuffer::from_js(global, arg0)?;
    let bytes = input.byte_slice();
    Ok(bytes.len() + level as usize)
}
"#,
        )?;

        assert!(
            output.cards.is_empty(),
            "parsing options before descriptor capture should not trigger the reentry heuristic"
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_pins_sync_compression_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_sync_compression")?;
        let card = single_card("js_buffer_reentry_sync_compression", &output)?;

        assert_eq!(
            card.operation.family,
            OperationFamily::StableByteSourceGetterReentry
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert_eq!(card.proof_path, ProofPath::ObservableRedGreen);
        assert_eq!(card.site.owner.as_deref(), Some("zstd_sync"));
        assert!(card.hazards.contains(&HazardKind::StableByteSource));
        assert!(
            card.operation
                .expression
                .contains("stable-byte-source-getter-reentry")
        );
        assert!(
            card.next_action
                .summary
                .contains("observable-red-green proof path")
        );
        assert!(
            card.routes
                .iter()
                .any(|route| route.kind == WitnessKind::HumanDeepReview)
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_pins_async_helper_capture_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_async_helper_capture")?;
        let card = single_card("js_buffer_reentry_async_helper_capture", &output)?;

        assert_eq!(
            card.operation.family,
            OperationFamily::StableByteSourceRabAsync
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert_eq!(card.proof_path, ProofPath::ObservableRedGreen);
        assert_eq!(card.site.owner.as_deref(), Some("async_rab_input"));
        assert!(
            card.operation
                .expression
                .contains("stable-byte-source-rab-async")
        );
        assert!(
            card.operation
                .expression
                .contains("from_js_maybe_async_into")
        );
        assert!(card.operation.expression.contains("callback.call"));
        assert!(card.operation.expression.contains("finish_async_input"));
        assert!(
            card.next_action
                .summary
                .contains("observable-red-green proof path")
        );
        assert!(
            card.routes
                .iter()
                .any(|route| route.kind == WitnessKind::HumanDeepReview)
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_pins_node_fs_rab_scalar_write_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_node_fs_rab_scalar_write")?;
        let card = single_card("js_buffer_reentry_node_fs_rab_scalar_write", &output)?;

        assert_eq!(
            card.operation.family,
            OperationFamily::StableByteSourceRabAsync
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert_eq!(card.proof_path, ProofPath::ObservableRedGreen);
        assert_eq!(card.site.owner.as_deref(), Some("node_fs_rab_scalar_write"));
        assert_eq!(card.site.location.line, 36);
        assert!(
            card.operation
                .expression
                .contains("stable-byte-source-rab-async")
        );
        assert!(card.operation.expression.contains("dispatch_async_worker"));
        assert!(card.operation.expression.contains("write_scalar_worker"));
        assert!(
            card.next_action
                .summary
                .contains("observable-red-green proof path")
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_pins_node_fs_rab_encoded_write_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_node_fs_rab_encoded_write_file")?;
        let card = single_card("js_buffer_reentry_node_fs_rab_encoded_write_file", &output)?;

        assert_eq!(
            card.operation.family,
            OperationFamily::StableByteSourceRabAsync
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert_eq!(card.proof_path, ProofPath::ObservableRedGreen);
        assert_eq!(
            card.site.owner.as_deref(),
            Some("node_fs_rab_encoded_write_file")
        );
        assert_eq!(card.site.location.line, 42);
        assert!(
            card.operation
                .expression
                .contains("stable-byte-source-rab-async")
        );
        assert!(
            card.operation
                .expression
                .contains("from_js_with_encoding_maybe_async_into")
        );
        assert!(card.operation.expression.contains("dispatch_async_worker"));
        assert!(card.operation.expression.contains("write_file_worker"));
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_pins_raw_parts_materialization_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_raw_parts_materialization")?;
        assert_eq!(output.cards.len(), 2);
        let raw_parts_card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::SliceFromRawParts)
            .ok_or_else(|| "fixture should retain the raw-parts operation card".to_string())?;
        let reentry_card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::StableByteSourceGetterReentry)
            .ok_or_else(|| "fixture should emit the JS-backed reentry card".to_string())?;

        assert_eq!(raw_parts_card.site.owner.as_deref(), Some("zstd_raw_parts"));
        assert_eq!(reentry_card.site.owner.as_deref(), Some("zstd_raw_parts"));
        assert_eq!(raw_parts_card.site.location.line, 32);
        assert_eq!(reentry_card.site.location.line, 32);
        assert!(
            raw_parts_card
                .operation
                .expression
                .contains("core::slice::from_raw_parts")
        );
        assert!(
            reentry_card
                .operation
                .expression
                .contains("stable-byte-source-getter-reentry")
        );
        assert!(
            reentry_card
                .operation
                .expression
                .contains("core::slice::from_raw_parts")
        );
        assert!(reentry_card.operation.expression.contains("options.get"));
        assert!(
            reentry_card
                .next_action
                .summary
                .contains("observable-red-green proof path")
        );
        assert!(
            reentry_card
                .routes
                .iter()
                .any(|route| route.kind == WitnessKind::HumanDeepReview)
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_pins_as_array_buffer_coercion_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_coerce_after_as_array_buffer")?;
        let card = single_card("js_buffer_reentry_coerce_after_as_array_buffer", &output)?;

        assert_eq!(
            card.operation.family,
            OperationFamily::StableByteSourceGetterReentry
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert_eq!(card.proof_path, ProofPath::ObservableRedGreen);
        assert_eq!(card.site.owner.as_deref(), Some("index_of_line"));
        assert_eq!(card.site.location.line, 30);
        assert!(card.hazards.contains(&HazardKind::StableByteSource));
        assert!(
            card.operation
                .expression
                .contains("stable-byte-source-getter-reentry")
        );
        assert!(card.operation.expression.contains("as_array_buffer"));
        assert!(card.operation.expression.contains("coerce_to_int64"));
        assert!(card.operation.expression.contains("byte_slice"));
        assert!(
            card.next_action
                .summary
                .contains("observable-red-green proof path")
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_pins_vector_materialization_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_vector_materialization")?;
        let vector_card = single_card("js_buffer_reentry_vector_materialization", &output)?;

        assert_eq!(
            vector_card.operation.family,
            OperationFamily::StableByteSourceGetterReentry
        );
        assert_eq!(vector_card.class, ReviewClass::GuardMissing);
        assert_eq!(vector_card.proof_path, ProofPath::ObservableRedGreen);
        assert_eq!(vector_card.site.owner.as_deref(), Some("vector_route"));
        assert_eq!(vector_card.site.location.line, 30);
        assert!(vector_card.operation.expression.contains("vector"));
        assert!(vector_card.operation.expression.contains("as_array_buffer"));
        assert!(vector_card.operation.expression.contains("coerce_to_int64"));
        assert!(
            vector_card
                .routes
                .iter()
                .any(|route| route.kind == WitnessKind::HumanDeepReview)
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_pins_as_ptr_materialization_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_as_ptr_materialization")?;
        let as_ptr_card = single_card("js_buffer_reentry_as_ptr_materialization", &output)?;

        assert_eq!(
            as_ptr_card.operation.family,
            OperationFamily::StableByteSourceGetterReentry
        );
        assert_eq!(as_ptr_card.class, ReviewClass::GuardMissing);
        assert_eq!(as_ptr_card.proof_path, ProofPath::ObservableRedGreen);
        assert_eq!(as_ptr_card.site.owner.as_deref(), Some("pointer_route"));
        assert_eq!(as_ptr_card.site.location.line, 30);
        assert!(as_ptr_card.operation.expression.contains("as_ptr"));
        assert!(as_ptr_card.operation.expression.contains("as_array_buffer"));
        assert!(as_ptr_card.operation.expression.contains("coerce_to_int64"));
        assert!(
            as_ptr_card
                .routes
                .iter()
                .any(|route| route.kind == WitnessKind::HumanDeepReview)
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_keeps_options_before_capture_no_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_options_before_capture_no_card")?;

        assert!(
            output.cards.is_empty(),
            "parsing options before descriptor capture should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_keeps_async_options_before_capture_no_card() -> Result<(), String>
    {
        let output = fixture_output("js_buffer_reentry_async_options_before_capture_no_card")?;

        assert!(
            output.cards.is_empty(),
            "callback reentry before async descriptor capture should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_keeps_node_fs_schedule_before_capture_no_card()
    -> Result<(), String> {
        let output = fixture_output(
            "js_buffer_reentry_node_fs_rab_scalar_write_scheduled_before_capture_no_card",
        )?;

        assert!(
            output.cards.is_empty(),
            "async scheduling before scalar write capture should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_keeps_node_fs_encoded_recapture_after_dispatch_no_card()
    -> Result<(), String> {
        let output = fixture_output(
            "js_buffer_reentry_node_fs_rab_encoded_write_recapture_after_dispatch_no_card",
        )?;

        assert!(
            output.cards.is_empty(),
            "encoded write input recaptured after dispatch should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_keeps_recapture_after_reentry_no_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_recapture_after_reentry_no_card")?;

        assert!(
            output.cards.is_empty(),
            "materialization of a descriptor recaptured after reentry should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_keeps_refetch_after_coercion_no_card() -> Result<(), String> {
        let output = fixture_output("js_buffer_reentry_refetch_after_coercion_no_card")?;

        assert!(
            output.cards.is_empty(),
            "re-fetching an ArrayBuffer descriptor after coercion should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_keeps_vector_refetch_after_coercion_no_card() -> Result<(), String>
    {
        let output = fixture_output("js_buffer_reentry_vector_refetch_after_coercion_no_card")?;

        assert!(
            output.cards.is_empty(),
            "vector materialization of a re-fetched descriptor after coercion should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_keeps_as_ptr_refetch_after_coercion_no_card() -> Result<(), String>
    {
        let output = fixture_output("js_buffer_reentry_as_ptr_refetch_after_coercion_no_card")?;

        assert!(
            output.cards.is_empty(),
            "as_ptr materialization of a re-fetched descriptor after coercion should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn js_buffer_reentry_fixture_keeps_async_recapture_after_reentry_no_card() -> Result<(), String>
    {
        let output = fixture_output("js_buffer_reentry_async_recapture_after_reentry_no_card")?;

        assert!(
            output.cards.is_empty(),
            "materialization of an async descriptor recaptured after reentry should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn stable_byte_sab_fixture_pins_borrowed_slice_card() -> Result<(), String> {
        let output = fixture_output("stable_byte_sab_borrowed_slice")?;
        assert_eq!(output.cards.len(), 2);
        let raw_parts_card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::SliceFromRawParts)
            .ok_or_else(|| "fixture should retain the raw-parts operation card".to_string())?;
        let stable_byte_card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::StableByteSourceSabRace)
            .ok_or_else(|| "fixture should emit the SAB stable-byte card".to_string())?;

        assert_eq!(
            raw_parts_card.site.owner.as_deref(),
            Some("textdecoder_sab_decode")
        );
        assert_eq!(
            stable_byte_card.site.owner.as_deref(),
            Some("textdecoder_sab_decode")
        );
        assert_eq!(raw_parts_card.site.location.line, 23);
        assert_eq!(stable_byte_card.site.location.line, 23);
        assert_eq!(stable_byte_card.class, ReviewClass::GuardMissing);
        assert_eq!(stable_byte_card.proof_path, ProofPath::MutationMiriModel);
        assert!(
            stable_byte_card
                .operation
                .expression
                .contains("stable-byte-source-sab-race")
        );
        assert!(
            stable_byte_card
                .next_action
                .summary
                .contains("mutation-plus-Miri/model proof path")
        );
        Ok(())
    }

    #[test]
    fn stable_byte_sab_fixture_pins_mysql_blob_rawslice_card() -> Result<(), String> {
        let output = fixture_output("stable_byte_sab_mysql_blob_rawslice")?;
        assert_eq!(output.cards.len(), 2);
        let raw_parts_card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::SliceFromRawParts)
            .ok_or_else(|| "fixture should retain the raw-parts operation card".to_string())?;
        let stable_byte_card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::StableByteSourceSabRace)
            .ok_or_else(|| "fixture should emit the SAB stable-byte card".to_string())?;

        assert_eq!(
            raw_parts_card.site.owner.as_deref(),
            Some("mysql_blob_sab_bind")
        );
        assert_eq!(
            stable_byte_card.site.owner.as_deref(),
            Some("mysql_blob_sab_bind")
        );
        assert_eq!(raw_parts_card.site.location.line, 30);
        assert_eq!(stable_byte_card.site.location.line, 30);
        assert_eq!(stable_byte_card.class, ReviewClass::GuardMissing);
        assert_eq!(stable_byte_card.proof_path, ProofPath::MutationMiriModel);
        assert!(
            stable_byte_card
                .operation
                .expression
                .contains("stable-byte-source-sab-race")
        );
        assert!(
            stable_byte_card
                .next_action
                .summary
                .contains("mutation-plus-Miri/model proof path")
        );
        Ok(())
    }

    #[test]
    fn stable_byte_sab_fixture_keeps_snapshot_no_card() -> Result<(), String> {
        let output = fixture_output("stable_byte_sab_snapshot_no_card")?;

        assert!(
            output.cards.is_empty(),
            "copying shared bytes into owned storage should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn stable_byte_sab_fixture_keeps_mysql_blob_owned_copy_no_card() -> Result<(), String> {
        let output = fixture_output("stable_byte_sab_mysql_blob_owned_copy_no_card")?;

        assert!(
            output.cards.is_empty(),
            "copying MySQL BLOB shared bytes into owned storage should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn stable_byte_native_ffi_after_js_capture_emits_advisory_card() -> Result<(), String> {
        let output = temp_source_output(
            "unsafe-review-stable-byte-native-ffi",
            r#"
pub struct JSValue;
pub struct GlobalObject;
pub struct JSArrayBufferView {
    ptr: *const u8,
    len: usize,
}

impl JSArrayBufferView {
    pub fn from_js(_global: &mut GlobalObject, _value: JSValue) -> Result<Self, ()> {
        Ok(Self {
            ptr: core::ptr::null(),
            len: 0,
        })
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.ptr
    }

    pub fn len(&self) -> usize {
        self.len
    }
}

unsafe extern "C" {
    fn zstd_compress_into(
        src: *const u8,
        src_len: usize,
        dst: *mut u8,
        dst_len: usize,
    ) -> usize;
}

pub fn zstd_overlap_handoff(
    global: &mut GlobalObject,
    value: JSValue,
    output: &mut [u8],
) -> Result<usize, ()> {
    let input = JSArrayBufferView::from_js(global, value)?;
    Ok(unsafe {
        zstd_compress_into(input.as_ptr(), input.len(), output.as_mut_ptr(), output.len())
    })
}
"#,
        )?;

        let stable_byte_card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::StableByteSourceNativeFfiRead)
            .ok_or_else(|| "native FFI stable-byte card should be emitted".to_string())?;

        assert_eq!(stable_byte_card.class, ReviewClass::GuardMissing);
        assert_eq!(stable_byte_card.proof_path, ProofPath::ObservableRedGreen);
        assert_eq!(
            stable_byte_card.site.owner.as_deref(),
            Some("zstd_overlap_handoff")
        );
        assert!(
            stable_byte_card
                .operation
                .expression
                .contains("stable-byte-source-native-ffi-read")
        );
        assert!(
            stable_byte_card
                .operation
                .expression
                .contains("JSArrayBufferView::from_js")
        );
        assert!(
            stable_byte_card
                .operation
                .expression
                .contains("zstd_compress_into")
        );
        assert!(
            stable_byte_card
                .hazards
                .contains(&HazardKind::StableByteSource)
        );
        assert!(
            stable_byte_card
                .next_action
                .summary
                .contains("observable-red-green proof path")
        );
        assert!(
            stable_byte_card
                .routes
                .iter()
                .any(|route| route.kind == WitnessKind::HumanDeepReview)
        );
        Ok(())
    }

    #[test]
    fn stable_byte_native_ffi_fixture_pins_zstd_handoff_card() -> Result<(), String> {
        let output = fixture_output("stable_byte_native_ffi_zstd_handoff")?;
        assert_eq!(output.cards.len(), 2);
        let ffi_card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::Ffi)
            .ok_or_else(|| "fixture should retain the generic FFI card".to_string())?;
        let stable_byte_card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::StableByteSourceNativeFfiRead)
            .ok_or_else(|| "fixture should emit the native FFI stable-byte card".to_string())?;

        assert_eq!(ffi_card.site.owner.as_deref(), Some("zstd_overlap_handoff"));
        assert_eq!(
            stable_byte_card.site.owner.as_deref(),
            Some("zstd_overlap_handoff")
        );
        assert_eq!(stable_byte_card.class, ReviewClass::GuardMissing);
        assert_eq!(stable_byte_card.proof_path, ProofPath::ObservableRedGreen);
        assert!(
            stable_byte_card
                .operation
                .expression
                .contains("stable-byte-source-native-ffi-read")
        );
        assert!(
            stable_byte_card
                .next_action
                .summary
                .contains("native FFI aperture")
        );
        Ok(())
    }

    #[test]
    fn stable_byte_native_ffi_fixture_keeps_owned_copy_control_to_ffi_only() -> Result<(), String> {
        let output = fixture_output("stable_byte_native_ffi_zstd_owned_copy_control")?;
        assert_eq!(output.cards.len(), 1);
        assert!(
            output.cards.iter().all(|card| card.operation.family
                != OperationFamily::StableByteSourceNativeFfiRead),
            "owned copy before native FFI should not trigger the native FFI stable-byte heuristic"
        );
        assert!(
            output
                .cards
                .iter()
                .any(|card| card.operation.family == OperationFamily::Ffi),
            "owned-copy control should still retain the generic FFI seam card"
        );
        Ok(())
    }

    #[test]
    fn panic_from_safe_js_direct_try_from_expect_emits_guard_missing_card() -> Result<(), String> {
        let output = temp_source_output(
            "unsafe-review-panic-from-safe-js-direct",
            r#"
pub struct JSValue;

impl JSValue {
    pub fn to_int32(&self) -> i32 {
        0
    }
}

pub fn read_at(arguments: &[JSValue]) -> Result<usize, ()> {
    let offset = usize::try_from(arguments[0].to_int32()).expect("offset");
    Ok(offset)
}
"#,
        )?;
        let card = single_card("panic_from_safe_js_direct", &output)?;

        assert_eq!(card.operation.family, OperationFamily::PanicFromSafeJs);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert_eq!(card.site.owner.as_deref(), Some("read_at"));
        assert!(card.hazards.contains(&HazardKind::PanicSafety));
        assert!(!obligation_discharge_present(card, "panic-guard"));
        assert!(
            card.missing
                .iter()
                .all(|missing| missing.kind != "contract"),
            "panic-from-safe-JS cards should ask for guards, not unsafe API safety docs"
        );
        assert_eq!(card.proof_path, crate::domain::ProofPath::HumanReviewOnly);
        assert!(
            card.next_action.summary.contains("sign/range guard"),
            "next action should steer toward a safe JS boundary"
        );
        Ok(())
    }

    #[test]
    fn panic_from_safe_js_bound_try_from_unwrap_emits_guard_missing_card() -> Result<(), String> {
        let output = temp_source_output(
            "unsafe-review-panic-from-safe-js-bound",
            r#"
pub struct JSValue;

impl JSValue {
    pub fn to_int32(&self) -> i32 {
        0
    }
}

pub fn resize(arguments: &[JSValue]) -> Result<usize, ()> {
    let new_len = arguments[0].to_int32();
    let new_len = usize::try_from(new_len).unwrap();
    Ok(new_len)
}
"#,
        )?;
        let card = single_card("panic_from_safe_js_bound", &output)?;

        assert_eq!(card.operation.family, OperationFamily::PanicFromSafeJs);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert_eq!(card.site.owner.as_deref(), Some("resize"));
        assert!(card.operation.expression.contains("new_len"));
        Ok(())
    }

    #[test]
    fn panic_from_safe_js_return_guard_emits_no_card() -> Result<(), String> {
        let output = temp_source_output(
            "unsafe-review-panic-from-safe-js-return-guard",
            r#"
pub struct JSValue;

impl JSValue {
    pub fn to_int32(&self) -> i32 {
        0
    }
}

pub fn read_at(arguments: &[JSValue]) -> Result<usize, ()> {
    let offset = arguments[0].to_int32();
    if offset < 0 { return Err(()); }
    let offset = usize::try_from(offset).expect("offset");
    Ok(offset)
}
"#,
        )?;

        assert!(
            output.cards.is_empty(),
            "an explicit negative-value error return should satisfy the local panic guard"
        );
        Ok(())
    }

    #[test]
    fn panic_from_safe_js_inline_max_guard_emits_no_card() -> Result<(), String> {
        let output = temp_source_output(
            "unsafe-review-panic-from-safe-js-inline-max",
            r#"
pub struct JSValue;

impl JSValue {
    pub fn to_int32(&self) -> i32 {
        0
    }
}

pub fn read_at(arguments: &[JSValue]) -> Result<usize, ()> {
    let offset = usize::try_from(arguments[0].to_int32().max(0)).expect("offset");
    Ok(offset)
}
"#,
        )?;

        assert!(
            output.cards.is_empty(),
            "inline nonnegative clamping should stay a no-card control"
        );
        Ok(())
    }

    #[test]
    fn panic_from_safe_js_observed_negative_branch_still_emits_card() -> Result<(), String> {
        let output = temp_source_output(
            "unsafe-review-panic-from-safe-js-observed-only",
            r#"
pub struct JSValue;

impl JSValue {
    pub fn to_int32(&self) -> i32 {
        0
    }
}

pub fn read_at(arguments: &[JSValue]) -> Result<usize, ()> {
    let offset = arguments[0].to_int32();
    if offset < 0 { record_negative(offset); }
    let offset = usize::try_from(offset).expect("offset");
    Ok(offset)
}

fn record_negative(_offset: i32) {}
"#,
        )?;
        let card = single_card("panic_from_safe_js_observed_only", &output)?;

        assert_eq!(card.operation.family, OperationFamily::PanicFromSafeJs);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        Ok(())
    }

    #[test]
    fn panic_from_safe_js_non_js_signed_local_emits_no_card() -> Result<(), String> {
        let output = temp_source_output(
            "unsafe-review-panic-from-safe-js-non-js",
            r#"
pub fn read_at(offset: i32) -> Result<usize, ()> {
    let offset = usize::try_from(offset).expect("offset");
    Ok(offset)
}
"#,
        )?;

        assert!(
            output.cards.is_empty(),
            "ordinary signed Rust locals are outside the JS-derived safe-caller heuristic"
        );
        Ok(())
    }

    #[test]
    fn vec_from_raw_parts_uses_vec_operation_family() -> Result<(), String> {
        let output = fixture_output("vec_from_raw_parts_manuallydrop_origin")?;
        let card = single_card("vec_from_raw_parts_manuallydrop_origin", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::VecFromRawParts);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::DropOrDeallocation));
        assert!(card.id.0.contains("from-raw-parts"));
        Ok(())
    }

    #[test]
    fn vec_from_raw_parts_manuallydrop_origin_marks_same_origin_evidence() -> Result<(), String> {
        let output = fixture_output("vec_from_raw_parts_manuallydrop_origin")?;
        let card = single_card("vec_from_raw_parts_manuallydrop_origin", &output)?;

        assert_eq!(card.operation.family, OperationFamily::VecFromRawParts);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(obligation_discharge_present(card, "pointer-live"));
        assert!(obligation_discharge_present(card, "ownership"));
        assert!(!obligation_discharge_present(card, "alignment"));
        assert!(obligation_discharge_present(card, "capacity"));
        assert!(obligation_discharge_present(card, "initialized"));
        Ok(())
    }

    #[test]
    fn vec_from_raw_parts_capacity_evidence_requires_enforced_len_cap_guard() -> Result<(), String>
    {
        for fixture in [
            "vec_from_raw_parts_capacity_guard",
            "vec_from_raw_parts_capacity_assert_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.operation.family, OperationFamily::VecFromRawParts);
            assert!(obligation_discharge_present(card, "capacity"));
        }

        for fixture in [
            "vec_from_raw_parts_capacity_observed_not_guard",
            "vec_from_raw_parts_capacity_value_observed_not_guard",
            "vec_from_raw_parts_capacity_closed_branch_not_guard",
            "vec_from_raw_parts_capacity_reassigned_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.operation.family, OperationFamily::VecFromRawParts);
            assert!(!obligation_discharge_present(card, "capacity"));
        }
        Ok(())
    }

    #[test]
    fn box_from_raw_uses_ownership_operation_family() -> Result<(), String> {
        let output = fixture_output("box_from_raw")?;
        let card = single_card("box_from_raw", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::BoxFromRaw);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::DropOrDeallocation));
        assert!(card.id.0.contains("from-raw"));
        assert!(
            card.obligation_evidence
                .iter()
                .any(|evidence| evidence.obligation.key == "ownership"
                    && !evidence.discharge.present),
            "Box::from_raw ownership obligation should remain missing without allocator proof"
        );
        Ok(())
    }

    #[test]
    fn box_origin_evidence_rejects_reassigned_pointers() -> Result<(), String> {
        for (fixture, family) in [
            (
                "box_from_raw_reassigned_origin_not_guard",
                OperationFamily::BoxFromRaw,
            ),
            (
                "drop_in_place_reassigned_origin_not_guard",
                OperationFamily::DropInPlace,
            ),
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, family);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(card.hazards.contains(&HazardKind::DropOrDeallocation));
            assert!(!obligation_discharge_present(card, "ownership"));
        }
        Ok(())
    }

    #[test]
    fn static_mut_global_state_routes_to_concurrency_review() -> Result<(), String> {
        let output = fixture_output("static_mut_global_state")?;
        let card = single_card("static_mut_global_state", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::StaticMut);
        assert_eq!(card.operation.family, OperationFamily::StaticMut);
        assert_eq!(card.class, ReviewClass::RequiresLoom);
        assert!(card.hazards.contains(&HazardKind::StaticMutGlobalState));
        assert!(
            card.routes
                .iter()
                .any(|route| route.kind == WitnessKind::Loom)
        );
        assert!(
            card.routes
                .iter()
                .any(|route| route.kind == WitnessKind::Shuttle)
        );
        assert!(
            card.next_action.summary.contains("Loom/Shuttle"),
            "static mut global state should route reviewers to concurrency witnesses"
        );
        Ok(())
    }

    #[test]
    fn copy_nonoverlapping_uses_copy_operation_family() -> Result<(), String> {
        let output = fixture_output("copy_nonoverlapping")?;
        let card = single_card("copy_nonoverlapping", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::CopyNonOverlapping);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::AliasingOrProvenance));
        assert!(card.id.0.contains("copy-nonoverlapping"));
        Ok(())
    }

    #[test]
    fn guard_missing_multi_obligation_next_action_enumerates_missing_obligations()
    -> Result<(), String> {
        // copy_nonoverlapping has two obligations: non-overlap and valid-range.
        // When BOTH are undischarged, next_action must name each one so reviewers
        // know exactly what guards to add.  This is the drift-lock for #1597.
        let output = fixture_output("copy_nonoverlapping")?;
        let card = single_card("copy_nonoverlapping", &output)?;

        assert_eq!(card.class, ReviewClass::GuardMissing);
        let na = &card.next_action.summary;
        assert!(
            na.contains("non-overlap") || na.contains("source and destination do not overlap"),
            "multi-obligation next_action must name the non-overlap obligation; got: `{na}`"
        );
        assert!(
            na.contains("valid-range") || na.contains("both ranges are valid for count elements"),
            "multi-obligation next_action must name the valid-range obligation; got: `{na}`"
        );
        assert!(
            na.contains("obligations"),
            "multi-obligation next_action should use plural 'obligations'; got: `{na}`"
        );
        Ok(())
    }

    #[test]
    fn guard_missing_single_obligation_next_action_uses_singular_wording() -> Result<(), String> {
        // copy_nonoverlapping_slice_range_guard discharges the valid-range obligation but
        // leaves non-overlap undischarged — exactly one missing obligation.
        // The singular wording must be byte-identical to the pre-#1597 form.
        let output = fixture_output("copy_nonoverlapping_slice_range_guard")?;
        let card = single_card("copy_nonoverlapping_slice_range_guard", &output)?;

        assert_eq!(card.class, ReviewClass::GuardMissing);
        // Exactly one obligation is undischarged (non-overlap).
        let missing_count = card
            .obligation_evidence
            .iter()
            .filter(|ev| !ev.discharge.present)
            .count();
        assert_eq!(
            missing_count, 1,
            "test pre-condition: fixture should have exactly one undischarged obligation"
        );
        let na = &card.next_action.summary;
        assert_eq!(
            na,
            "Add or expose the local guard that discharges the `copy_nonoverlapping` safety obligation.",
            "single-obligation next_action wording must be unchanged from pre-#1597 form"
        );
        Ok(())
    }

    #[test]
    fn ptr_copy_uses_overlapping_copy_operation_family() -> Result<(), String> {
        let output = fixture_output("ptr_copy_overlapping")?;
        let card = single_card("ptr_copy_overlapping", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PtrCopy);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::PointerValidity));
        assert!(!card.hazards.contains(&HazardKind::AliasingOrProvenance));
        assert!(
            card.obligations
                .iter()
                .all(|obligation| obligation.key != "non-overlap"),
            "ptr::copy permits overlap and should not inherit the copy_nonoverlapping obligation"
        );
        assert!(card.id.0.contains("ptr-copy"));
        Ok(())
    }

    #[test]
    fn copy_range_evidence_rejects_unrelated_length_guards() -> Result<(), String> {
        for fixture in [
            "copy_nonoverlapping_other_len_not_guard",
            "ptr_copy_other_len_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert!(
                !obligation_discharge_present(card, "valid-range"),
                "{fixture} should not accept an unrelated length assertion as copy range evidence"
            );
        }
        Ok(())
    }

    #[test]
    fn copy_range_evidence_rejects_one_sided_slice_length_guards() -> Result<(), String> {
        for fixture in [
            "copy_nonoverlapping_slice_range_src_only_not_guard",
            "copy_nonoverlapping_slice_range_dst_only_not_guard",
            "ptr_copy_slice_range_src_only_not_guard",
            "ptr_copy_slice_range_dst_only_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert!(
                !obligation_discharge_present(card, "valid-range"),
                "{fixture} should require both source and destination slice range evidence"
            );
        }
        Ok(())
    }

    #[test]
    fn copy_range_evidence_rejects_closed_slice_length_branches() -> Result<(), String> {
        for fixture in [
            "copy_nonoverlapping_slice_range_closed_branch_not_guard",
            "ptr_copy_slice_range_closed_branch_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert!(
                !obligation_discharge_present(card, "valid-range"),
                "{fixture} should not accept closed branch observations as active range evidence"
            );
        }
        Ok(())
    }

    #[test]
    fn copy_range_evidence_rejects_or_slice_length_branches() -> Result<(), String> {
        for fixture in [
            "copy_nonoverlapping_slice_range_or_branch_not_guard",
            "ptr_copy_slice_range_or_branch_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert!(
                !obligation_discharge_present(card, "valid-range"),
                "{fixture} should not accept disjunctive range branches as full range evidence"
            );
        }
        Ok(())
    }

    #[test]
    fn copy_range_evidence_rejects_comment_only_early_returns() -> Result<(), String> {
        for fixture in [
            "copy_nonoverlapping_slice_range_disjunctive_early_return_block_comment_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_block_comment_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert!(
                !obligation_discharge_present(card, "valid-range"),
                "{fixture} should not accept commented return text as copy range evidence"
            );
        }
        Ok(())
    }

    #[test]
    fn copy_range_evidence_accepts_slice_length_guards() -> Result<(), String> {
        let copy_nonoverlapping = fixture_output("copy_nonoverlapping_slice_range_guard")?;
        let copy_nonoverlapping_card = single_card(
            "copy_nonoverlapping_slice_range_guard",
            &copy_nonoverlapping,
        )?;
        assert!(obligation_discharge_present(
            copy_nonoverlapping_card,
            "valid-range"
        ));
        assert!(
            !obligation_discharge_present(copy_nonoverlapping_card, "non-overlap"),
            "slice range guards should not prove non-overlap"
        );

        let ptr_copy = fixture_output("ptr_copy_slice_range_guard")?;
        let ptr_copy_card = single_card("ptr_copy_slice_range_guard", &ptr_copy)?;
        assert!(obligation_discharge_present(ptr_copy_card, "valid-range"));
        assert!(
            !obligation_discharge_present(ptr_copy_card, "initialized"),
            "range guards should not prove initialized memory"
        );
        Ok(())
    }

    #[test]
    fn copy_range_evidence_accepts_conjunctive_slice_length_guards() -> Result<(), String> {
        for (fixture, missing_key) in [
            (
                "copy_nonoverlapping_slice_range_conjunctive_assert_guard",
                "non-overlap",
            ),
            (
                "copy_nonoverlapping_slice_range_conjunctive_open_branch_guard",
                "non-overlap",
            ),
            (
                "ptr_copy_slice_range_conjunctive_assert_guard",
                "initialized",
            ),
            (
                "ptr_copy_slice_range_conjunctive_open_branch_guard",
                "initialized",
            ),
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;
            assert!(
                obligation_discharge_present(card, "valid-range"),
                "{fixture} should accept conjunctive source/destination slice range evidence"
            );
            assert!(
                !obligation_discharge_present(card, missing_key),
                "{fixture} should not prove {missing_key}"
            );
        }
        Ok(())
    }

    #[test]
    fn copy_range_evidence_accepts_slice_length_early_returns() -> Result<(), String> {
        let copy_nonoverlapping =
            fixture_output("copy_nonoverlapping_slice_range_early_return_guard")?;
        let copy_nonoverlapping_card = single_card(
            "copy_nonoverlapping_slice_range_early_return_guard",
            &copy_nonoverlapping,
        )?;
        assert!(obligation_discharge_present(
            copy_nonoverlapping_card,
            "valid-range"
        ));
        assert!(
            !obligation_discharge_present(copy_nonoverlapping_card, "non-overlap"),
            "early-return range guards should not prove non-overlap"
        );

        let ptr_copy = fixture_output("ptr_copy_slice_range_early_return_guard")?;
        let ptr_copy_card = single_card("ptr_copy_slice_range_early_return_guard", &ptr_copy)?;
        assert!(obligation_discharge_present(ptr_copy_card, "valid-range"));
        assert!(
            !obligation_discharge_present(ptr_copy_card, "initialized"),
            "early-return range guards should not prove initialized memory"
        );
        Ok(())
    }

    #[test]
    fn copy_range_evidence_accepts_disjunctive_slice_length_early_returns() -> Result<(), String> {
        for (fixture, missing_key) in [
            (
                "copy_nonoverlapping_slice_range_disjunctive_early_return_guard",
                "non-overlap",
            ),
            (
                "ptr_copy_slice_range_disjunctive_early_return_guard",
                "initialized",
            ),
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;
            assert!(
                obligation_discharge_present(card, "valid-range"),
                "{fixture} should accept disjunctive invalid-range early returns as range evidence"
            );
            assert!(
                !obligation_discharge_present(card, missing_key),
                "{fixture} should not prove {missing_key}"
            );
        }
        Ok(())
    }

    #[test]
    fn copy_range_evidence_accepts_open_slice_length_branches() -> Result<(), String> {
        let copy_nonoverlapping =
            fixture_output("copy_nonoverlapping_slice_range_open_branch_guard")?;
        let copy_nonoverlapping_card = single_card(
            "copy_nonoverlapping_slice_range_open_branch_guard",
            &copy_nonoverlapping,
        )?;
        assert!(obligation_discharge_present(
            copy_nonoverlapping_card,
            "valid-range"
        ));
        assert!(
            !obligation_discharge_present(copy_nonoverlapping_card, "non-overlap"),
            "open-branch range guards should not prove non-overlap"
        );

        let ptr_copy = fixture_output("ptr_copy_slice_range_open_branch_guard")?;
        let ptr_copy_card = single_card("ptr_copy_slice_range_open_branch_guard", &ptr_copy)?;
        assert!(obligation_discharge_present(ptr_copy_card, "valid-range"));
        assert!(
            !obligation_discharge_present(ptr_copy_card, "initialized"),
            "open-branch range guards should not prove initialized memory"
        );
        Ok(())
    }

    #[test]
    fn copy_range_evidence_rejects_stale_slice_length_guards() -> Result<(), String> {
        for fixture in [
            "copy_nonoverlapping_slice_range_open_branch_reassigned_count_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_compound_reassigned_count_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_shadowed_count_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_reassigned_src_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_reassigned_src_path_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_shadowed_src_path_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_shadowed_src_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_reassigned_dst_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_reassigned_dst_path_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_shadowed_dst_path_not_guard",
            "copy_nonoverlapping_slice_range_open_branch_shadowed_dst_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_reassigned_count_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_compound_reassigned_count_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_shadowed_count_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_reassigned_src_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_reassigned_src_path_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_shadowed_src_path_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_shadowed_src_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_reassigned_dst_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_reassigned_dst_path_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_shadowed_dst_path_not_guard",
            "copy_nonoverlapping_slice_range_disjunctive_early_return_shadowed_dst_not_guard",
            "copy_nonoverlapping_slice_range_reassigned_count_not_guard",
            "copy_nonoverlapping_slice_range_shadowed_count_not_guard",
            "copy_nonoverlapping_slice_range_reassigned_src_not_guard",
            "copy_nonoverlapping_slice_range_reassigned_src_path_not_guard",
            "copy_nonoverlapping_slice_range_shadowed_src_path_not_guard",
            "copy_nonoverlapping_slice_range_shadowed_src_not_guard",
            "copy_nonoverlapping_slice_range_reassigned_dst_not_guard",
            "copy_nonoverlapping_slice_range_reassigned_dst_path_not_guard",
            "copy_nonoverlapping_slice_range_shadowed_dst_path_not_guard",
            "copy_nonoverlapping_slice_range_shadowed_dst_not_guard",
            "ptr_copy_slice_range_open_branch_reassigned_count_not_guard",
            "ptr_copy_slice_range_open_branch_reassigned_dst_not_guard",
            "ptr_copy_slice_range_open_branch_reassigned_src_path_not_guard",
            "ptr_copy_slice_range_open_branch_reassigned_dst_path_not_guard",
            "ptr_copy_slice_range_open_branch_shadowed_src_path_not_guard",
            "ptr_copy_slice_range_open_branch_shadowed_dst_path_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_reassigned_count_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_compound_reassigned_count_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_shadowed_count_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_reassigned_src_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_reassigned_src_path_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_shadowed_src_path_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_shadowed_src_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_reassigned_dst_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_reassigned_dst_path_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_shadowed_dst_path_not_guard",
            "ptr_copy_slice_range_disjunctive_early_return_shadowed_dst_not_guard",
            "ptr_copy_slice_range_reassigned_count_not_guard",
            "ptr_copy_slice_range_shadowed_count_not_guard",
            "ptr_copy_slice_range_open_branch_reassigned_src_not_guard",
            "ptr_copy_slice_range_open_branch_compound_reassigned_count_not_guard",
            "ptr_copy_slice_range_open_branch_shadowed_count_not_guard",
            "ptr_copy_slice_range_open_branch_shadowed_src_not_guard",
            "ptr_copy_slice_range_open_branch_shadowed_dst_not_guard",
            "ptr_copy_slice_range_reassigned_src_not_guard",
            "ptr_copy_slice_range_reassigned_src_path_not_guard",
            "ptr_copy_slice_range_shadowed_src_path_not_guard",
            "ptr_copy_slice_range_shadowed_src_not_guard",
            "ptr_copy_slice_range_reassigned_dst_not_guard",
            "ptr_copy_slice_range_reassigned_dst_path_not_guard",
            "ptr_copy_slice_range_shadowed_dst_path_not_guard",
            "ptr_copy_slice_range_shadowed_dst_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert!(
                !obligation_discharge_present(card, "valid-range"),
                "{fixture} should not accept stale slice length evidence after reassignment"
            );
        }
        Ok(())
    }

    #[test]
    fn ptr_replace_uses_replacement_operation_family() -> Result<(), String> {
        let output = fixture_output("ptr_replace_value")?;
        let card = single_card("ptr_replace_value", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PtrReplace);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::PointerValidity));
        assert!(card.hazards.contains(&HazardKind::DropOrDeallocation));
        assert!(
            card.obligations
                .iter()
                .any(|obligation| obligation.key == "ownership"),
            "ptr::replace should preserve drop/ownership review evidence"
        );
        assert!(card.id.0.contains("ptr-replace"));
        Ok(())
    }

    #[test]
    fn maybeuninit_assume_init_accepts_same_slot_initialization_evidence() -> Result<(), String> {
        for fixture in [
            "maybeuninit_assume_init_write_guard",
            "maybeuninit_assume_init_read_write_guard",
            "maybeuninit_assume_init_ref_write_guard",
            "maybeuninit_assume_init_mut_write_guard",
            "maybeuninit_assume_init_drop_write_guard",
            "maybeuninit_assume_init_open_branch_write_guard",
            "maybeuninit_assume_init_read_open_branch_write_guard",
            "maybeuninit_assume_init_ref_open_branch_write_guard",
            "maybeuninit_assume_init_mut_open_branch_write_guard",
            "maybeuninit_assume_init_drop_open_branch_write_guard",
            "maybeuninit_assume_init_open_branch_new_guard",
            "maybeuninit_assume_init_read_open_branch_new_guard",
            "maybeuninit_assume_init_ref_open_branch_new_guard",
            "maybeuninit_assume_init_mut_open_branch_new_guard",
            "maybeuninit_assume_init_drop_open_branch_new_guard",
            "maybeuninit_assume_init_new_guard",
            "maybeuninit_assume_init_read_new_guard",
            "maybeuninit_assume_init_ref_new_guard",
            "maybeuninit_assume_init_mut_method_new_guard",
            "maybeuninit_assume_init_mut_new_guard",
            "maybeuninit_assume_init_drop_new_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(
                card.operation.family,
                OperationFamily::MaybeUninitAssumeInit
            );
            // Some fixtures in this list use `stringify!(owner)` rather than a
            // genuine owner call in test scope, so reach may be missing after
            // call-shape enforcement.  The invariant being tested is that same-slot
            // initialization evidence discharges the guard obligation regardless of
            // reach state.  Both GuardedUnwitnessed and UnsafeUnreached are
            // acceptable; what must NOT appear is a guard entry in `missing`.
            assert!(
                matches!(
                    card.class,
                    ReviewClass::GuardedUnwitnessed | ReviewClass::UnsafeUnreached
                ),
                "{fixture} should classify as guarded_unwitnessed or unsafe_unreached, got {:?}",
                card.class
            );
            assert!(obligation_discharge_present(card, "initialized"));
            assert!(
                card.missing.iter().all(|missing| missing.kind != "guard"),
                "{fixture} should resolve the local initialized-memory guard prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn maybeuninit_assume_init_rejects_non_dominating_or_stale_slot_evidence() -> Result<(), String>
    {
        for fixture in [
            "maybeuninit_assume_init_comment_not_guard",
            "maybeuninit_assume_init_closed_branch_write_not_guard",
            "maybeuninit_assume_init_read_closed_branch_write_not_guard",
            "maybeuninit_assume_init_ref_closed_branch_write_not_guard",
            "maybeuninit_assume_init_mut_closed_branch_write_not_guard",
            "maybeuninit_assume_init_drop_closed_branch_write_not_guard",
            "maybeuninit_assume_init_closed_branch_new_not_guard",
            "maybeuninit_assume_init_read_closed_branch_new_not_guard",
            "maybeuninit_assume_init_ref_closed_branch_new_not_guard",
            "maybeuninit_assume_init_mut_closed_branch_new_not_guard",
            "maybeuninit_assume_init_drop_closed_branch_new_not_guard",
            "maybeuninit_assume_init_other_slot_write_not_guard",
            "maybeuninit_assume_init_stale_write_not_guard",
            "maybeuninit_assume_init_read_stale_write_not_guard",
            "maybeuninit_assume_init_ref_stale_write_not_guard",
            "maybeuninit_assume_init_mut_stale_write_not_guard",
            "maybeuninit_assume_init_drop_stale_write_not_guard",
            "maybeuninit_assume_init_read_other_slot_write_not_guard",
            "maybeuninit_assume_init_ref_other_slot_write_not_guard",
            "maybeuninit_assume_init_mut_other_slot_write_not_guard",
            "maybeuninit_assume_init_drop_other_slot_write_not_guard",
            "maybeuninit_assume_init_stale_field_write_not_guard",
            "maybeuninit_assume_init_stale_new_not_guard",
            "maybeuninit_assume_init_read_stale_new_not_guard",
            "maybeuninit_assume_init_ref_stale_new_not_guard",
            "maybeuninit_assume_init_mut_stale_new_not_guard",
            "maybeuninit_assume_init_drop_stale_new_not_guard",
            "maybeuninit_assume_init_shadowed_slot_not_guard",
            "maybeuninit_assume_init_read_shadowed_slot_not_guard",
            "maybeuninit_assume_init_ref_shadowed_slot_not_guard",
            "maybeuninit_assume_init_mut_shadowed_slot_not_guard",
            "maybeuninit_assume_init_drop_shadowed_slot_not_guard",
            "maybeuninit_assume_init_mutslot_new_not_guard",
            "maybeuninit_assume_init_read_mutslot_new_not_guard",
            "maybeuninit_assume_init_ref_mutslot_new_not_guard",
            "maybeuninit_assume_init_mut_mutslot_new_not_guard",
            "maybeuninit_assume_init_drop_mutslot_new_not_guard",
            "maybeuninit_assume_init_partial_field_not_guard",
            "maybeuninit_assume_init_partial_array_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(
                card.operation.family,
                OperationFamily::MaybeUninitAssumeInit
            );
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!obligation_discharge_present(card, "initialized"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture} must not resolve the initialized-memory guard prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn maybeuninit_assume_init_drop_credits_dominating_state_bit_guard() -> Result<(), String> {
        // The Crossbeam shape carries a second (deref) card, so select the
        // drop card by family instead of asserting a single card.
        let output = fixture_output("maybeuninit_assume_init_drop_state_bit_guard")?;
        let Some(card) = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::MaybeUninitAssumeInit)
        else {
            return Err("state-bit guard fixture should emit a drop card".to_string());
        };

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert!(
            matches!(
                card.class,
                ReviewClass::GuardedUnwitnessed | ReviewClass::UnsafeUnreached
            ),
            "guard fixture should classify as guarded, got {:?}",
            card.class
        );
        assert!(obligation_discharge_present(card, "initialized"));
        let Some(evidence) = card
            .obligation_evidence
            .iter()
            .find(|evidence| evidence.obligation.key == "initialized")
        else {
            return Err("state-bit guard fixture should carry initialized evidence".to_string());
        };
        assert!(
            evidence.discharge.summary.contains("WRITE")
                || evidence.discharge.summary.contains("write"),
            "summary names the bit: {}",
            evidence.discharge.summary
        );
        Ok(())
    }

    #[test]
    fn maybeuninit_assume_init_drop_rejects_ungoverning_state_bit_guards() -> Result<(), String> {
        for (fixture, owner) in [
            (
                "maybeuninit_assume_init_drop_state_bit_other_slot_not_guard",
                "drop_unrelated_state",
            ),
            (
                "maybeuninit_assume_init_drop_state_bit_wrong_arm_not_guard",
                "drop_when_unset",
            ),
        ] {
            let output = fixture_output(fixture)?;
            let Some(card) = output.cards.iter().find(|card| {
                card.operation.family == OperationFamily::MaybeUninitAssumeInit
                    && card.site.owner.as_deref() == Some(owner)
            }) else {
                return Err(format!("{fixture} should emit a drop card"));
            };

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!obligation_discharge_present(card, "initialized"));
        }
        Ok(())
    }

    #[test]
    fn maybeuninit_assume_init_read_uses_assume_init_operation_family() -> Result<(), String> {
        let output = fixture_output("maybeuninit_assume_init_read")?;
        let card = single_card("maybeuninit_assume_init_read", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(
            card.operation.family,
            OperationFamily::MaybeUninitAssumeInit
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::InitializedMemory));
        assert!(
            card.obligation_evidence.iter().any(|evidence| {
                evidence.obligation.key == "initialized" && !evidence.discharge.present
            }),
            "assume_init_read should keep initialized-memory evidence missing without proof"
        );
        assert!(card.id.0.contains("assume-init-read"));
        Ok(())
    }

    #[test]
    fn maybeuninit_assume_init_ref_uses_assume_init_operation_family() -> Result<(), String> {
        let output = fixture_output("maybeuninit_assume_init_ref")?;
        let card = single_card("maybeuninit_assume_init_ref", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(
            card.operation.family,
            OperationFamily::MaybeUninitAssumeInit
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::InitializedMemory));
        assert!(
            card.obligation_evidence.iter().any(|evidence| {
                evidence.obligation.key == "initialized" && !evidence.discharge.present
            }),
            "assume_init_ref should keep initialized-memory evidence missing without proof"
        );
        assert!(card.id.0.contains("assume-init-ref"));
        Ok(())
    }

    #[test]
    fn maybeuninit_assume_init_mut_uses_assume_init_operation_family() -> Result<(), String> {
        let output = fixture_output("maybeuninit_assume_init_mut")?;
        let card = single_card("maybeuninit_assume_init_mut", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(
            card.operation.family,
            OperationFamily::MaybeUninitAssumeInit
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::InitializedMemory));
        assert!(
            card.obligation_evidence.iter().any(|evidence| {
                evidence.obligation.key == "initialized" && !evidence.discharge.present
            }),
            "assume_init_mut should keep initialized-memory evidence missing without proof"
        );
        assert!(card.id.0.contains("assume-init-mut"));
        Ok(())
    }

    #[test]
    fn maybeuninit_assume_init_drop_uses_assume_init_operation_family() -> Result<(), String> {
        let output = fixture_output("maybeuninit_assume_init_drop")?;
        let card = single_card("maybeuninit_assume_init_drop", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(
            card.operation.family,
            OperationFamily::MaybeUninitAssumeInit
        );
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::InitializedMemory));
        assert!(
            card.obligation_evidence.iter().any(|evidence| {
                evidence.obligation.key == "initialized" && !evidence.discharge.present
            }),
            "assume_init_drop should keep initialized-memory evidence missing without proof"
        );
        assert!(card.id.0.contains("assume-init-drop"));
        Ok(())
    }

    #[test]
    fn vec_set_len_capacity_observation_is_not_capacity_guard() -> Result<(), String> {
        for fixture in [
            "vec_set_len_capacity_observed_not_guard",
            "vec_set_len_unrelated_capacity_comparison_not_guard",
            "vec_set_len_cap_argument_not_guard",
            "vec_set_len_stale_capacity_binding_not_guard",
            "vec_set_len_stale_start_bound_shrink_not_guard",
            "vec_set_len_stale_last_index_shrink_not_guard",
            "vec_set_len_reassigned_receiver_not_guard",
            "vec_set_len_reassigned_new_len_not_guard",
            "vec_set_len_compound_reassigned_new_len_not_guard",
            "vec_set_len_shadowed_new_len_not_guard",
            "vec_set_len_reserve_reassigned_additional_not_guard",
            "vec_set_len_try_reserve_reassigned_additional_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::VecSetLen);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!obligation_discharge_present(card, "capacity"));
            assert!(!obligation_discharge_present(card, "initialized"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "observing capacity without bounding new_len must keep the guard prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn vec_set_len_self_new_const_cap_keeps_capacity_missing() -> Result<(), String> {
        let output = fixture_output("vec_set_len_self_new_const_cap_not_guard")?;
        let card = single_card("vec_set_len_self_new_const_cap_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::VecSetLen);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(card, "capacity"));
        assert!(obligation_discharge_present(card, "initialized"));
        assert!(
            card.missing.iter().any(|missing| missing.kind == "guard"),
            "opaque Self::new capacity evidence must keep the guard prompt"
        );
        Ok(())
    }

    #[test]
    fn vec_set_len_accepts_pre_call_initialized_range_evidence() -> Result<(), String> {
        for fixture in [
            "vec_set_len_initialized_loop",
            "vec_set_len_slice_binding_initialized_loop",
            "vec_set_len_call_result_init",
            "vec_set_len_shrink",
            "vec_set_len_last_index_shrink",
            "vec_set_len_start_bound_shrink",
            "vec_set_len_zero_clear",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::VecSetLen);
            assert!(
                matches!(
                    card.class,
                    ReviewClass::GuardedUnwitnessed | ReviewClass::UnsafeUnreached
                ),
                "{fixture} should have initialized-range evidence without an open guard prompt"
            );
            assert!(obligation_discharge_present(card, "initialized"));
            assert!(
                card.missing.iter().all(|missing| missing.kind != "guard"),
                "{fixture} should resolve the local initialized-range guard prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn vec_set_len_capacity_only_evidence_keeps_initialized_range_gap() -> Result<(), String> {
        for fixture in [
            "vec_set_len_capacity_binding",
            "vec_set_len_with_capacity",
            "vec_set_len_reserve_capacity",
            "vec_set_len_try_reserve_capacity",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::VecSetLen);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(obligation_discharge_present(card, "capacity"));
            assert!(!obligation_discharge_present(card, "initialized"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture} should keep the initialized-range guard prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn vec_set_len_post_initialization_is_not_guard_evidence() -> Result<(), String> {
        for fixture in [
            "vec_set_len_post_init_not_guard",
            "vec_set_len_unrelated_initialization_not_guard",
            "vec_set_len_other_slice_binding_not_guard",
            "vec_set_len_partial_slice_binding_not_guard",
            "vec_set_len_stale_slice_binding_not_guard",
            "vec_set_len_single_index_init_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::VecSetLen);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(obligation_discharge_present(card, "capacity"));
            assert!(!obligation_discharge_present(card, "initialized"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture} must keep the initialization guard prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn str_from_utf8_unchecked_uses_utf8_operation_family() -> Result<(), String> {
        for fixture in [
            "str_from_utf8_unchecked",
            "str_from_utf8_unchecked_comment_not_guard",
            "str_from_utf8_unchecked_post_validation_not_guard",
            "str_from_utf8_unchecked_other_buffer_not_guard",
            "str_from_utf8_unchecked_prefix_validation_not_guard",
            "str_from_utf8_unchecked_suffix_validation_not_guard",
            "str_from_utf8_unchecked_if_let_err_return_comment_not_guard",
            "str_from_utf8_unchecked_if_let_err_return_string_not_guard",
            "str_from_utf8_unchecked_is_err_return_comment_not_guard",
            "str_from_utf8_unchecked_is_err_return_string_not_guard",
            "str_from_utf8_unchecked_is_ok_observed_not_guard",
            "str_from_utf8_unchecked_is_ok_comment_not_guard",
            "str_from_utf8_unchecked_is_ok_string_not_guard",
            "str_from_utf8_unchecked_guard_then_reassigned_not_guard",
            "str_from_utf8_unchecked_guard_then_mutated_not_guard",
            "str_from_utf8_unchecked_guard_then_shadowed_not_guard",
            "str_from_utf8_unchecked_is_err_return_reassigned_not_guard",
            "str_from_utf8_unchecked_is_err_return_shadowed_not_guard",
            "str_from_utf8_unchecked_if_let_ok_comment_not_guard",
            "str_from_utf8_unchecked_if_let_ok_string_not_guard",
            "str_from_utf8_unchecked_question_mark_comment_not_guard",
            "str_from_utf8_unchecked_question_mark_string_not_guard",
            "str_from_utf8_unchecked_match_return_comment_not_guard",
            "str_from_utf8_unchecked_match_return_string_not_guard",
            "str_from_utf8_unchecked_if_let_ok_reassigned_not_guard",
            "str_from_utf8_unchecked_if_let_ok_shadowed_not_guard",
            "str_from_utf8_unchecked_if_let_err_reassigned_not_guard",
            "str_from_utf8_unchecked_if_let_err_shadowed_not_guard",
            "str_from_utf8_unchecked_match_err_reassigned_not_guard",
            "str_from_utf8_unchecked_match_err_shadowed_not_guard",
            "str_from_utf8_unchecked_let_else_ok_comment_not_guard",
            "str_from_utf8_unchecked_let_else_ok_string_not_guard",
            "str_from_utf8_unchecked_let_else_ok_reassigned_not_guard",
            "str_from_utf8_unchecked_let_else_ok_shadowed_not_guard",
            "str_from_utf8_unchecked_match_ok_comment_not_guard",
            "str_from_utf8_unchecked_match_ok_string_not_guard",
            "str_from_utf8_unchecked_match_ok_reassigned_not_guard",
            "str_from_utf8_unchecked_match_ok_shadowed_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::StrFromUtf8Unchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(card.hazards.contains(&HazardKind::InvalidValue));
            assert!(card.id.0.contains("from-utf8-unchecked"));
            assert!(
                card.obligation_evidence.iter().any(
                    |evidence| evidence.obligation.key == "utf8" && !evidence.discharge.present
                ),
                "UTF-8 validation obligation should remain missing without a visible guard"
            );
        }
        Ok(())
    }

    #[test]
    fn str_from_utf8_unchecked_validation_guards_are_discharged() -> Result<(), String> {
        for fixture in [
            "str_from_utf8_unchecked_is_ok_guard",
            "str_from_utf8_unchecked_if_let_ok_guard",
            "str_from_utf8_unchecked_if_let_err_return_guard",
            "str_from_utf8_unchecked_is_err_return_guard",
            "str_from_utf8_unchecked_question_mark_guard",
            "str_from_utf8_unchecked_match_return_guard",
            "str_from_utf8_unchecked_let_else_ok_guard",
            "str_from_utf8_unchecked_match_ok_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::StrFromUtf8Unchecked);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(
                card.obligation_evidence.iter().any(
                    |evidence| evidence.obligation.key == "utf8" && evidence.discharge.present
                ),
                "{fixture} should discharge same-buffer UTF-8 validation evidence"
            );
        }
        Ok(())
    }

    #[test]
    fn transmute_bool_value_observation_is_not_guard_evidence() -> Result<(), String> {
        for fixture in [
            "transmute_layout_size_guard",
            "transmute_bool_comment_not_guard",
            "transmute_bool_other_value_not_guard",
            "transmute_bool_prior_guarded_call_not_guard",
            "transmute_bool_disjunct_branch_not_guard",
            "transmute_bool_conjunct_return_not_guard",
            "transmute_bool_value_observed_not_guard",
            "transmute_bool_closed_if_observed_not_guard",
            "transmute_bool_invalid_return_comment_not_guard",
            "transmute_bool_guard_then_reassigned_not_guard",
            "transmute_bool_guard_then_compound_reassigned_not_guard",
            "transmute_bool_guard_then_shadowed_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::Transmute);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(obligation_discharge_present(card, "layout"));
            assert!(!obligation_discharge_present(card, "valid-value"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture} must not resolve this card's guard prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn transmute_layout_branch_evidence_requires_top_level_conjunct() -> Result<(), String> {
        for fixture in [
            "transmute_layout_conjunct_branch_guard",
            "transmute_copy_layout_conjunct_branch_guard",
        ] {
            let guarded = fixture_output(fixture)?;
            let guarded_card = single_card(fixture, &guarded)?;

            assert_eq!(guarded_card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(guarded_card.operation.family, OperationFamily::Transmute);
            assert_eq!(guarded_card.class, ReviewClass::GuardMissing);
            assert!(obligation_discharge_present(guarded_card, "layout"));
            assert!(!obligation_discharge_present(guarded_card, "valid-value"));
        }

        for fixture in [
            "transmute_layout_disjunct_branch_not_guard",
            "transmute_layout_closed_branch_not_guard",
            "transmute_layout_observed_not_guard",
            "transmute_copy_layout_disjunct_branch_not_guard",
        ] {
            let disjunct = fixture_output(fixture)?;
            let disjunct_card = single_card(fixture, &disjunct)?;

            assert_eq!(disjunct_card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(disjunct_card.operation.family, OperationFamily::Transmute);
            assert_eq!(disjunct_card.class, ReviewClass::GuardMissing);
            assert!(!obligation_discharge_present(disjunct_card, "layout"));
            assert!(!obligation_discharge_present(disjunct_card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn transmute_layout_mismatch_return_requires_top_level_disjunct() -> Result<(), String> {
        for fixture in [
            "transmute_layout_mismatch_return_guard",
            "transmute_copy_layout_mismatch_return_guard",
        ] {
            let guarded = fixture_output(fixture)?;
            let guarded_card = single_card(fixture, &guarded)?;

            assert_eq!(guarded_card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(guarded_card.operation.family, OperationFamily::Transmute);
            assert_eq!(guarded_card.class, ReviewClass::GuardMissing);
            assert!(obligation_discharge_present(guarded_card, "layout"));
            assert!(!obligation_discharge_present(guarded_card, "valid-value"));
        }

        for fixture in [
            "transmute_layout_conjunct_return_not_guard",
            "transmute_layout_mismatch_return_comment_not_guard",
            "transmute_copy_layout_conjunct_return_not_guard",
            "transmute_copy_layout_mismatch_return_comment_not_guard",
        ] {
            let conjunct = fixture_output(fixture)?;
            let conjunct_card = single_card(fixture, &conjunct)?;

            assert_eq!(conjunct_card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(conjunct_card.operation.family, OperationFamily::Transmute);
            assert_eq!(conjunct_card.class, ReviewClass::GuardMissing);
            assert!(!obligation_discharge_present(conjunct_card, "layout"));
            assert!(!obligation_discharge_present(conjunct_card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn transmute_bool_value_domain_guards_are_discharged() -> Result<(), String> {
        for fixture in [
            "transmute_bool_valid_value_guard",
            "transmute_bool_conjunct_branch_guard",
            "transmute_bool_invalid_return_guard",
            "transmute_bool_disjunct_return_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::Transmute);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(obligation_discharge_present(card, "layout"));
            assert!(obligation_discharge_present(card, "valid-value"));
            assert!(
                card.missing.iter().all(|missing| missing.kind != "guard"),
                "{fixture} should resolve the local valid-value guard prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn transmute_copy_bool_value_observation_is_not_guard_evidence() -> Result<(), String> {
        // Fixtures whose layout obligation is discharged by a real `assert_eq!` (release-runtime).
        // valid-value is still missing because the value-domain guard is absent or inapplicable.
        for fixture in [
            "transmute_copy_bool_comment_not_guard",
            "transmute_copy_bool_disjunct_branch_not_guard",
            "transmute_copy_bool_conjunct_return_not_guard",
            "transmute_copy_bool_closed_if_observed_not_guard",
            "transmute_copy_bool_guard_then_reassigned_not_guard",
            "transmute_copy_bool_guard_then_compound_reassigned_not_guard",
            "transmute_copy_bool_guard_then_shadowed_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::Transmute);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(obligation_discharge_present(card, "layout"));
            assert!(!obligation_discharge_present(card, "valid-value"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture} must not resolve this card's guard prompt"
            );
        }
        // Fixtures that use only `debug_assert_eq!` for the layout obligation.  `debug_assert_eq!`
        // is compiled out in release builds and cannot satisfy a runtime layout obligation, so both
        // layout and valid-value obligations remain missing.
        for fixture in [
            "transmute_copy_layout_size_guard",
            "transmute_copy_bool_other_value_not_guard",
            "transmute_copy_bool_prior_guarded_call_not_guard",
            "transmute_copy_bool_value_observed_not_guard",
            "transmute_copy_bool_invalid_return_comment_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::Transmute);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(
                !obligation_discharge_present(card, "layout"),
                "{fixture}: debug_assert_eq! must NOT discharge the layout obligation"
            );
            assert!(!obligation_discharge_present(card, "valid-value"));
            assert!(
                card.missing.iter().any(|missing| missing.kind == "guard"),
                "{fixture} must not resolve this card's guard prompt"
            );
        }
        Ok(())
    }

    #[test]
    fn transmute_copy_bool_value_domain_guards_are_discharged() -> Result<(), String> {
        // Fixtures whose layout obligation is discharged by a real `assert_eq!` and whose
        // valid-value obligation is also discharged — fully guarded, awaiting witness only.
        for fixture in [
            "transmute_copy_bool_conjunct_branch_guard",
            "transmute_copy_bool_disjunct_return_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::Transmute);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(obligation_discharge_present(card, "layout"));
            assert!(obligation_discharge_present(card, "valid-value"));
            assert!(
                card.missing.iter().all(|missing| missing.kind != "guard"),
                "{fixture} should resolve the local valid-value guard prompt"
            );
        }
        // Fixtures whose layout obligation uses only `debug_assert_eq!` — layout obligation
        // remains missing, so the class is `guard_missing` despite a valid-value guard being
        // present.  `debug_assert_eq!` is compiled out in release builds.
        for fixture in [
            "transmute_copy_bool_valid_value_guard",
            "transmute_copy_bool_invalid_return_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::Transmute);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(
                !obligation_discharge_present(card, "layout"),
                "{fixture}: debug_assert_eq! must NOT discharge the layout obligation"
            );
            assert!(obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn zeroed_uses_valid_zero_operation_family() -> Result<(), String> {
        let output = fixture_output("zeroed_invalid_value")?;
        let card = single_card("zeroed_invalid_value", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::Zeroed);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::InvalidValue));
        assert!(card.id.0.contains("zeroed"));
        assert!(
            card.obligation_evidence.iter().any(|evidence| {
                evidence.obligation.key == "valid-zero" && !evidence.discharge.present
            }),
            "valid-zero obligation should remain missing without target-type evidence"
        );

        let valid_output = fixture_output("zeroed_valid_u32")?;
        let valid_card = single_card("zeroed_valid_u32", &valid_output)?;

        assert_eq!(valid_card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(valid_card.operation.family, OperationFamily::Zeroed);
        assert_eq!(valid_card.class, ReviewClass::GuardedUnwitnessed);
        assert!(valid_card.hazards.contains(&HazardKind::InvalidValue));
        assert!(valid_card.id.0.contains("zeroed"));
        assert!(
            valid_card.obligation_evidence.iter().any(|evidence| {
                evidence.obligation.key == "valid-zero" && evidence.discharge.present
            }),
            "valid-zero obligation should be discharged for known valid-zero target types"
        );
        Ok(())
    }

    #[test]
    fn inline_asm_uses_inline_asm_operation_family() -> Result<(), String> {
        let output = fixture_output("inline_asm_human_review")?;
        let card = single_card("inline_asm_human_review", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::InlineAsm);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::InlineAsm));
        assert!(card.hazards.contains(&HazardKind::TargetFeature));
        assert!(
            card.routes
                .iter()
                .any(|route| route.kind == WitnessKind::HumanDeepReview),
            "inline asm should route to human deep review"
        );
        assert!(
            card.next_action.verify_commands.is_empty(),
            "human-review-only inline asm route should not invent a witness command"
        );
        Ok(())
    }

    #[test]
    fn pointer_arithmetic_num_ctrl_bytes_debug_assert_not_credited() -> Result<(), String> {
        // The fixture uses only `debug_assert!(index < self.num_ctrl_bytes())` as its bounds guard.
        // `debug_assert!` is compiled out in release builds and cannot satisfy a runtime bounds
        // obligation, so the card class must be `guard_missing` with discharge absent.
        let output = fixture_output("pointer_arithmetic_num_ctrl_bytes_guard")?;
        let card = single_card("pointer_arithmetic_num_ctrl_bytes_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PointerArithmetic);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(card.id.0.contains("add"));
        Ok(())
    }

    #[test]
    fn pointer_arithmetic_other_offset_guard_is_not_discharged() -> Result<(), String> {
        let output = fixture_output("pointer_arithmetic_other_offset_not_guard")?;
        let card = single_card("pointer_arithmetic_other_offset_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PointerArithmetic);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(card.id.0.contains("add"));
        Ok(())
    }

    #[test]
    fn pointer_arithmetic_reassigned_offset_guard_is_not_discharged() -> Result<(), String> {
        let output = fixture_output("pointer_arithmetic_reassigned_offset_not_guard")?;
        let card = single_card("pointer_arithmetic_reassigned_offset_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PointerArithmetic);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(card.id.0.contains("add"));
        Ok(())
    }

    #[test]
    fn pointer_arithmetic_shadowed_offset_guard_is_not_discharged() -> Result<(), String> {
        let output = fixture_output("pointer_arithmetic_shadowed_offset_not_guard")?;
        let card = single_card("pointer_arithmetic_shadowed_offset_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PointerArithmetic);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(card.id.0.contains("add"));
        Ok(())
    }

    #[test]
    fn pointer_arithmetic_compound_offset_guard_is_not_discharged() -> Result<(), String> {
        let output = fixture_output("pointer_arithmetic_compound_offset_not_guard")?;
        let card = single_card("pointer_arithmetic_compound_offset_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PointerArithmetic);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(card.id.0.contains("add"));
        Ok(())
    }

    #[test]
    fn pointer_arithmetic_stale_bound_guard_is_not_discharged() -> Result<(), String> {
        let output = fixture_output("pointer_arithmetic_stale_bound_not_guard")?;
        let card = single_card("pointer_arithmetic_stale_bound_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PointerArithmetic);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(card.id.0.contains("add"));
        Ok(())
    }

    #[test]
    fn pointer_arithmetic_disjunctive_bounds_branch_is_not_discharged() -> Result<(), String> {
        let output = fixture_output("pointer_arithmetic_disjunct_bounds_not_guard")?;
        let card = single_card("pointer_arithmetic_disjunct_bounds_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PointerArithmetic);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(card.id.0.contains("add"));
        Ok(())
    }

    #[test]
    fn pointer_arithmetic_closed_bounds_branch_is_not_discharged() -> Result<(), String> {
        let output = fixture_output("pointer_arithmetic_closed_branch_not_guard")?;
        let card = single_card("pointer_arithmetic_closed_branch_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PointerArithmetic);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "bounds"));
        assert!(card.id.0.contains("add"));
        Ok(())
    }

    #[test]
    fn pointer_arithmetic_slice_end_guard_is_discharged() -> Result<(), String> {
        let output = fixture_output("pointer_arithmetic_slice_end")?;
        let card = single_card("pointer_arithmetic_slice_end", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::PointerArithmetic);
        assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
        assert!(card.discharge.present);
        assert!(obligation_discharge_present(card, "bounds"));
        assert!(card.id.0.contains("add"));
        Ok(())
    }

    #[test]
    fn documented_target_feature_declaration_is_guarded() -> Result<(), String> {
        let output = fixture_output("target_feature_safety_docs")?;
        let card = single_card("target_feature_safety_docs", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::TargetFeature);
        // The fixture's test scope only stores the owner name in a string literal,
        // not a call shape, so reach is correctly missing after call-shape enforcement.
        // Both GuardedUnwitnessed (reach present) and UnsafeUnreached (reach missing)
        // are acceptable here; the invariant is that contract and discharge are present.
        assert!(
            matches!(
                card.class,
                ReviewClass::GuardedUnwitnessed | ReviewClass::UnsafeUnreached
            ),
            "target_feature_safety_docs should classify as guarded_unwitnessed or unsafe_unreached, got {:?}",
            card.class
        );
        assert!(card.contract.present);
        assert!(card.discharge.present);
        assert!(obligation_discharge_present(card, "target-feature"));
        Ok(())
    }

    #[test]
    fn undocumented_target_feature_declaration_requires_contract() -> Result<(), String> {
        let output = fixture_output("target_feature_missing_safety_docs")?;
        let card = single_card("target_feature_missing_safety_docs", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::TargetFeature);
        assert_eq!(card.class, ReviewClass::ContractMissing);
        assert!(!card.contract.present);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "target-feature"));
        assert!(
            card.routes
                .iter()
                .any(|route| route.kind == WitnessKind::HumanDeepReview),
            "undocumented target_feature sites should route to manual contract review"
        );
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_uses_concrete_operation_family() -> Result<(), String> {
        let output = fixture_output("unwrap_unchecked_result")?;
        let card = single_card("unwrap_unchecked_result", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::InvalidValue));
        assert!(card.id.0.contains("unwrap-unchecked"));
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_infallible_result_evidence_is_discharged() -> Result<(), String> {
        let output = fixture_output("unwrap_unchecked_infallible_result")?;
        let card = single_card("unwrap_unchecked_infallible_result", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
        assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
        assert!(card.discharge.present);
        assert!(obligation_discharge_present(card, "valid-value"));
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_infallible_result_evidence_requires_same_receiver() -> Result<(), String> {
        let output = fixture_output("unwrap_unchecked_other_infallible_not_guard")?;
        let card = single_card("unwrap_unchecked_other_infallible_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!obligation_discharge_present(card, "valid-value"));
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_direct_state_evidence_is_discharged() -> Result<(), String> {
        for fixture in [
            "unwrap_unchecked_is_some_guard",
            "unwrap_unchecked_is_ok_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(card.discharge.present);
            assert!(obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_if_let_as_ref_evidence_is_discharged() -> Result<(), String> {
        for fixture in [
            "unwrap_unchecked_if_let_some_guard",
            "unwrap_unchecked_if_let_ok_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_let_else_state_evidence_is_discharged() -> Result<(), String> {
        for fixture in [
            "unwrap_unchecked_let_else_some_guard",
            "unwrap_unchecked_let_else_ok_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(card.discharge.present);
            assert!(obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_match_state_evidence_is_discharged() -> Result<(), String> {
        for fixture in [
            "unwrap_unchecked_match_some_guard",
            "unwrap_unchecked_match_ok_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(card.discharge.present);
            assert!(obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_early_return_state_evidence_is_discharged() -> Result<(), String> {
        for fixture in [
            "unwrap_unchecked_is_none_return_guard",
            "unwrap_unchecked_is_err_return_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert!(card.discharge.present);
            assert!(obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_early_return_state_evidence_rejects_comment_only_return()
    -> Result<(), String> {
        let output = fixture_output("unwrap_unchecked_is_none_return_comment_not_guard")?;
        let card = single_card("unwrap_unchecked_is_none_return_comment_not_guard", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.discharge.present);
        assert!(!obligation_discharge_present(card, "valid-value"));
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_direct_state_evidence_rejects_reassignment() -> Result<(), String> {
        for fixture in [
            "unwrap_unchecked_is_some_reassigned_not_guard",
            "unwrap_unchecked_is_ok_reassigned_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_let_else_state_evidence_rejects_reassignment() -> Result<(), String> {
        for fixture in [
            "unwrap_unchecked_let_else_some_reassigned_not_guard",
            "unwrap_unchecked_let_else_ok_reassigned_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_match_state_evidence_rejects_reassignment() -> Result<(), String> {
        for fixture in [
            "unwrap_unchecked_match_some_reassigned_not_guard",
            "unwrap_unchecked_match_ok_reassigned_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!card.discharge.present);
            assert!(!obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn unwrap_unchecked_state_evidence_rejects_wrong_receiver_or_post_check() -> Result<(), String>
    {
        for fixture in [
            "unwrap_unchecked_is_some_observed_not_guard",
            "unwrap_unchecked_is_ok_observed_not_guard",
            "unwrap_unchecked_other_if_let_not_guard",
            "unwrap_unchecked_other_if_let_ok_not_guard",
            "unwrap_unchecked_post_check_not_guard",
            "unwrap_unchecked_guard_then_reassigned_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnwrapUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!obligation_discharge_present(card, "valid-value"));
        }
        Ok(())
    }

    #[test]
    fn unreachable_unchecked_uses_concrete_operation_family() -> Result<(), String> {
        let output = fixture_output("unreachable_unchecked_path")?;
        let card = single_card("unreachable_unchecked_path", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::UnreachableUnchecked);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(card.hazards.contains(&HazardKind::InvalidValue));
        assert!(card.id.0.contains("unreachable-unchecked"));
        Ok(())
    }

    #[test]
    fn unreachable_unchecked_infallible_path_evidence_is_discharged() -> Result<(), String> {
        let output = fixture_output("unreachable_unchecked_infallible_path")?;
        let card = single_card("unreachable_unchecked_infallible_path", &output)?;

        assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
        assert_eq!(card.operation.family, OperationFamily::UnreachableUnchecked);
        assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
        assert!(card.discharge.present);
        assert!(obligation_discharge_present(card, "unreachable"));
        Ok(())
    }

    #[test]
    fn unreachable_unchecked_infallible_path_evidence_requires_same_match() -> Result<(), String> {
        for fixture in [
            "unreachable_unchecked_other_infallible_not_guard",
            "unreachable_unchecked_post_infallible_not_guard",
            "unreachable_unchecked_closed_infallible_match_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.site.kind, UnsafeSiteKind::Operation);
            assert_eq!(card.operation.family, OperationFamily::UnreachableUnchecked);
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert!(!obligation_discharge_present(card, "unreachable"));
        }
        Ok(())
    }

    #[test]
    fn impl_trait_bound_owner_inference_uses_function_owner() -> Result<(), String> {
        let output = fixture_output("impl_trait_bound_owner_inference")?;
        let card = single_card("impl_trait_bound_owner_inference", &output)?;

        assert_eq!(card.operation.family, OperationFamily::UnsafeFnCall);
        assert_eq!(card.site.owner, Some("try_reserve".to_string()));
        assert!(card.id.0.contains("try-reserve"));
        assert!(
            card.reach.summary.contains("try_reserve"),
            "reach evidence should use the function owner, not the impl Trait bound"
        );
        Ok(())
    }

    #[test]
    fn long_unsafe_fn_owner_inference_uses_enclosing_function_owner() -> Result<(), String> {
        let output = fixture_output("long_unsafe_fn_owner_inference")?;
        let card = output
            .cards
            .iter()
            .find(|card| card.operation.family == OperationFamily::DropInPlace)
            .ok_or_else(|| {
                format!(
                    "long_unsafe_fn_owner_inference should emit a drop_in_place card: {:#?}",
                    output.cards
                )
            })?;

        assert_eq!(card.operation.family, OperationFamily::DropInPlace);
        assert_eq!(card.site.owner, Some("run".to_string()));
        assert!(
            card.id.0.contains("-run-operation-drop_in_place-"),
            "card identity should include the enclosing owner: {}",
            card.id.0
        );
        Ok(())
    }

    #[test]
    fn macro_rules_owner_inference_uses_macro_name() -> Result<(), String> {
        let output = fixture_output("macro_rules_owner_inference")?;
        let card = single_card("macro_rules_owner_inference", &output)?;

        assert_eq!(card.operation.family, OperationFamily::BoxFromRaw);
        assert_eq!(card.site.owner, Some("spawn_unchecked".to_string()));
        assert!(
            card.id
                .0
                .contains("-spawn-unchecked-operation-box_from_raw-"),
            "card identity should include the macro owner: {}",
            card.id.0
        );
        Ok(())
    }

    #[test]
    fn private_unsafe_helper_can_use_local_safety_comment() -> Result<(), String> {
        let output = fixture_output("private_unsafe_helper_safety_comment")?;
        let card = single_card("private_unsafe_helper_safety_comment", &output)?;

        assert_eq!(card.class, ReviewClass::GuardMissing);
        assert!(!card.site.public_api_surface);
        assert!(card.contract.present);
        assert_eq!(card.reach.state, "owner_reached");
        assert!(
            !card
                .missing
                .iter()
                .any(|missing| missing.kind == "contract")
        );
        assert!(
            !card.next_action.summary.contains("`unknown`"),
            "unknown operation next action should not ask reviewers to discharge an unknown obligation"
        );
        assert!(card.next_action.summary.contains("unsafe declaration"));
        assert!(
            card.next_action
                .summary
                .contains("obligation-specific guard")
        );
        Ok(())
    }

    #[test]
    fn card_identity_is_stable_across_line_drift() -> Result<(), String> {
        let original = fixture_output("raw_pointer_alignment")?;
        let drifted = fixture_output("raw_pointer_alignment_line_drift")?;
        let original_card = single_card("raw_pointer_alignment", &original)?;
        let drifted_card = single_card("raw_pointer_alignment_line_drift", &drifted)?;

        assert_ne!(
            original_card.site.location.line, drifted_card.site.location.line,
            "fixture should prove line drift occurred"
        );
        assert_eq!(
            original_card.id, drifted_card.id,
            "card identity should not include the line number"
        );
        Ok(())
    }

    #[test]
    fn card_identity_includes_exact_policy_matching_components() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment")?;
        let card = single_card("raw_pointer_alignment", &output)?;

        assert_eq!(
            card.id.0,
            "UR-raw-pointer-alignment-fixture-src-lib-rs-read-header-operation-raw_pointer_read-cast-header-8a1362456e39-pointer_validity-c1"
        );
        Ok(())
    }

    #[test]
    fn ffi_extern_block_identity_changes_when_signature_changes() -> Result<(), String> {
        let original = temp_source_output(
            "unsafe-review-ffi-identity-original",
            r#"
unsafe extern "C" {
    fn strlen(ptr: *const u8) -> usize;
}
"#,
        )?;
        let changed = temp_source_output(
            "unsafe-review-ffi-identity-changed",
            r#"
unsafe extern "C" {
    fn strlen(ptr: *const core::ffi::c_char) -> usize;
}
"#,
        )?;
        let original_card = single_card("ffi original", &original)?;
        let changed_card = single_card("ffi changed", &changed)?;

        assert_eq!(original_card.operation.family, OperationFamily::Ffi);
        assert_eq!(changed_card.operation.family, OperationFamily::Ffi);
        assert_ne!(
            identity_without_count(&original_card.id),
            identity_without_count(&changed_card.id),
            "FFI extern-block identity must include the declaration lines, not only the block opener"
        );
        Ok(())
    }

    #[test]
    fn ffi_bound_return_reports_checked_discharge() -> Result<(), String> {
        let output = fixture_output("ffi_return_value_checked_guard")?;
        let card = single_card("ffi_return_value_checked_guard", &output)?;

        assert_eq!(card.operation.family, OperationFamily::Ffi);
        assert!(
            card.obligation_evidence
                .iter()
                .any(|evidence| evidence.obligation.key == "return-value"),
            "a bound FFI return must carry the return-value obligation"
        );
        assert!(obligation_discharge_present(card, "return-value"));
        Ok(())
    }

    #[test]
    fn ffi_guarded_pointer_call_carries_no_invented_obligation() -> Result<(), String> {
        // #2315: a dominating null check is an observed caller fact. It must
        // not create the callee requirement it might one day satisfy, so no
        // `argument` obligation may appear even when the check dominates.
        let output = fixture_output("ffi_argument_null_check_guard")?;
        let card = single_card("ffi_argument_null_check_guard", &output)?;

        assert_eq!(card.operation.family, OperationFamily::Ffi);
        assert!(
            card.obligation_evidence
                .iter()
                .all(|evidence| evidence.obligation.key != "argument"),
            "a null check must not invent a call-argument obligation"
        );
        Ok(())
    }

    #[test]
    fn ffi_unguarded_and_integer_calls_carry_no_invented_obligation() -> Result<(), String> {
        // #2315: raw-pointer parameter syntax alone must not create a
        // non-null/validity requirement, and integer parameters never did.
        let output = fixture_output("ffi_argument_unguarded_not_guard")?;
        assert_eq!(output.cards.len(), 2);

        for owner in ["unguarded", "added"] {
            let card = output
                .cards
                .iter()
                .find(|card| card.site.owner.as_deref() == Some(owner))
                .ok_or(format!("missing card for the {owner} call"))?;
            assert!(
                card.obligation_evidence
                    .iter()
                    .all(|evidence| evidence.obligation.key != "argument"),
                "{owner}: parameter syntax must not invent a call-argument obligation"
            );
        }
        Ok(())
    }

    #[test]
    fn ffi_nullable_controls_carry_no_invented_obligation() -> Result<(), String> {
        // #2315 required controls: sentinel, len-coupled, optional-out, and
        // opaque-handle APIs plus a different-argument check and a
        // declaration-less guarded call. None may gain an `argument`
        // obligation from syntax or observed guards.
        let output = fixture_output("ffi_argument_nullable_no_invented_obligation")?;
        assert_eq!(output.cards.len(), 6);

        for card in &output.cards {
            assert_eq!(card.operation.family, OperationFamily::Ffi);
            assert!(
                card.obligation_evidence
                    .iter()
                    .all(|evidence| evidence.obligation.key != "argument"),
                "{:?}: nullable/relational APIs must not gain an invented obligation",
                card.site.owner
            );
        }
        Ok(())
    }

    #[test]
    fn movement_context_card_is_not_new() -> Result<(), String> {
        let output = fixture_output("movement_context_card_not_new")?;
        let card = single_card("movement_context_card_not_new", &output)?;

        assert_eq!(card.operation.family, OperationFamily::Ffi);
        assert!(
            !card.site.changed,
            "a card on an unchanged line near added lines is context, not introduced"
        );
        assert_eq!(output.summary.cards, 1);
        assert_eq!(output.summary.new_gaps, 0);
        assert_eq!(output.summary.open_actionable_gaps, 1);
        Ok(())
    }

    #[test]
    fn ffi_bound_return_without_check_reports_missing_discharge() -> Result<(), String> {
        for fixture in [
            "ffi_return_value_unchecked_not_guard",
            "ffi_return_value_debug_assert_not_guard",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.operation.family, OperationFamily::Ffi);
            assert!(
                card.obligation_evidence
                    .iter()
                    .any(|evidence| evidence.obligation.key == "return-value"),
                "{fixture}: a bound FFI return must carry the return-value obligation"
            );
            assert!(
                !obligation_discharge_present(card, "return-value"),
                "{fixture}: an unchecked or debug_assert-only return must stay missing"
            );
        }
        Ok(())
    }

    #[test]
    fn ffi_discarded_return_carries_no_return_value_obligation() -> Result<(), String> {
        for fixture in [
            "ffi_return_value_ignored_no_obligation",
            "ffi_return_value_discard_no_obligation",
        ] {
            let output = fixture_output(fixture)?;
            let card = single_card(fixture, &output)?;

            assert_eq!(card.operation.family, OperationFamily::Ffi);
            assert!(
                card.obligation_evidence
                    .iter()
                    .all(|evidence| evidence.obligation.key != "return-value"),
                "{fixture}: an ignored or discarded FFI return must not gain the obligation"
            );
        }
        Ok(())
    }

    #[test]
    fn movement_added_site_is_new() -> Result<(), String> {
        let output = fixture_output("ffi_call_sanitizer_route")?;
        let card = single_card("ffi_call_sanitizer_route", &output)?;

        assert!(card.site.changed, "a card on an added line is introduced");
        assert_eq!(output.summary.new_gaps, 1);
        assert_eq!(output.summary.open_actionable_gaps, 1);
        Ok(())
    }

    #[test]
    fn card_identity_counts_duplicate_sites() -> Result<(), String> {
        let output = fixture_output("duplicate_raw_pointer_reads")?;
        if output.cards.len() != 2 {
            return Err(format!(
                "duplicate_raw_pointer_reads should emit two cards, got {}",
                output.cards.len()
            ));
        }
        let first = &output.cards[0];
        let second = &output.cards[1];

        assert_eq!(first.operation.family, OperationFamily::RawPointerRead);
        assert_eq!(second.operation.family, OperationFamily::RawPointerRead);
        assert_ne!(first.id, second.id);
        assert!(first.id.0.ends_with("-c1"));
        assert!(second.id.0.ends_with("-c2"));
        assert_eq!(
            identity_without_count(&first.id),
            identity_without_count(&second.id)
        );
        Ok(())
    }

    #[test]
    fn baseline_policy_marks_exact_card_identity_as_known() -> Result<(), String> {
        let root = copy_fixture_to_temp("raw_pointer_alignment", "unsafe-review-baseline-match")?;
        let card_id = single_card("raw_pointer_alignment", &fixture_output_at(&root)?)?
            .id
            .0
            .clone();
        write_policy_ledger(
            &root,
            "unsafe-review-baseline.toml",
            &card_id,
            "review_after",
        )?;

        let output = fixture_output_at(&root)?;
        let card = single_card("raw_pointer_alignment baseline", &output)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp fixture failed: {err}"))?;
        assert_eq!(card.class, ReviewClass::BaselineKnown);
        assert_eq!(card.priority, Priority::Low);
        assert_eq!(output.summary.open_actionable_gaps, 0);
        assert!(card.next_action.summary.contains("baseline ledger"));
        Ok(())
    }

    #[test]
    fn suppression_policy_marks_exact_card_identity_as_suppressed() -> Result<(), String> {
        let root =
            copy_fixture_to_temp("raw_pointer_alignment", "unsafe-review-suppression-match")?;
        let card_id = single_card("raw_pointer_alignment", &fixture_output_at(&root)?)?
            .id
            .0
            .clone();
        write_policy_ledger(
            &root,
            "unsafe-review-suppressions.toml",
            &card_id,
            "expires",
        )?;

        let output = fixture_output_at(&root)?;
        let card = single_card("raw_pointer_alignment suppression", &output)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp fixture failed: {err}"))?;
        assert_eq!(card.class, ReviewClass::Suppressed);
        assert_eq!(card.priority, Priority::Low);
        assert_eq!(output.summary.open_actionable_gaps, 0);
        assert!(card.next_action.summary.contains("Suppressed"));
        Ok(())
    }

    #[test]
    fn imported_receipt_marks_witness_evidence_present_by_exact_card_identity() -> Result<(), String>
    {
        let root = copy_fixture_to_temp("raw_pointer_alignment", "unsafe-review-receipt-match")?;
        git_init_for_receipts(&root)?;
        let first = fixture_output_at(&root)?;
        let scope = first.scope.as_str().to_string();
        let probed = first
            .cards
            .into_iter()
            .next()
            .ok_or_else(|| "raw_pointer_alignment should emit exactly one card".to_string())?;
        write_bound_receipt_for_card(&root, &probed, &scope, "miri", "ran")?;

        let output = fixture_output_at(&root)?;
        let card = single_card("raw_pointer_alignment receipt", &output)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp fixture failed: {err}"))?;
        assert!(card.witness.present);
        assert!(card.witness.summary.contains("miri"));
        assert!(card.witness.summary.contains("ran"));
        assert!(!card.missing.iter().any(|missing| missing.kind == "witness"));
        assert!(
            card.obligation_evidence
                .iter()
                .all(|evidence| evidence.witness.present)
        );
        Ok(())
    }

    #[test]
    fn configured_receipt_keeps_witness_gap_visible() -> Result<(), String> {
        let root =
            copy_fixture_to_temp("raw_pointer_alignment", "unsafe-review-configured-receipt")?;
        let card_id = single_card("raw_pointer_alignment", &fixture_output_at(&root)?)?
            .id
            .0
            .clone();
        write_receipt_with_strength(&root, &card_id, "configured")?;

        let output = fixture_output_at(&root)?;
        let card = single_card("raw_pointer_alignment configured receipt", &output)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp fixture failed: {err}"))?;
        assert!(!card.witness.present);
        assert!(card.witness.summary.contains("configured"));
        assert!(card.missing.iter().any(|missing| missing.kind == "witness"));
        assert!(
            card.obligation_evidence
                .iter()
                .all(|evidence| !evidence.witness.present)
        );
        Ok(())
    }

    #[test]
    fn wrong_tool_receipt_keeps_witness_gap_visible() -> Result<(), String> {
        let root =
            copy_fixture_to_temp("raw_pointer_alignment", "unsafe-review-wrong-tool-receipt")?;
        let card_id = single_card("raw_pointer_alignment", &fixture_output_at(&root)?)?
            .id
            .0
            .clone();
        write_receipt_with_tool_and_strength(&root, &card_id, "loom", "ran")?;

        let output = fixture_output_at(&root)?;
        let card = single_card("raw_pointer_alignment wrong-tool receipt", &output)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp fixture failed: {err}"))?;
        assert!(!card.witness.present);
        assert!(
            card.witness
                .summary
                .contains("does not match routed witness tools")
        );
        assert!(card.witness.summary.contains("loom"));
        assert!(card.missing.iter().any(|missing| missing.kind == "witness"));
        assert!(
            card.obligation_evidence
                .iter()
                .all(|evidence| !evidence.witness.present)
        );
        Ok(())
    }

    #[test]
    fn ffi_human_review_receipt_marks_witness_evidence_present_only() -> Result<(), String> {
        let root =
            copy_fixture_to_temp("ffi_missing_boundary_contract", "unsafe-review-ffi-receipt")?;
        git_init_for_receipts(&root)?;
        let first = fixture_output_at(&root)?;
        let scope = first.scope.as_str().to_string();
        let probed = first.cards.into_iter().next().ok_or_else(|| {
            "ffi_missing_boundary_contract should emit exactly one card".to_string()
        })?;
        write_bound_receipt_for_card(&root, &probed, &scope, "human-deep-review", "reviewed")?;

        let output = fixture_output_at(&root)?;
        let card = single_card("ffi_missing_boundary_contract receipt", &output)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp fixture failed: {err}"))?;
        assert_eq!(card.operation.family, OperationFamily::Ffi);
        assert!(
            card.routes
                .iter()
                .any(|route| route.kind == crate::domain::WitnessKind::HumanDeepReview)
        );
        assert!(card.witness.present);
        assert!(card.witness.summary.contains("human-deep-review"));
        assert!(card.witness.summary.contains("reviewed"));
        assert!(!card.missing.iter().any(|missing| missing.kind == "witness"));
        assert!(
            card.missing
                .iter()
                .any(|missing| missing.kind == "contract")
        );
        assert!(card.missing.iter().any(|missing| missing.kind == "guard"));
        assert!(card.missing.iter().any(|missing| missing.kind == "reach"));
        assert!(
            card.obligation_evidence
                .iter()
                .all(|evidence| evidence.witness.present)
        );
        assert!(
            card.obligation_evidence
                .iter()
                .any(|evidence| !evidence.discharge.present),
            "human review receipts must not become static guard/discharge evidence"
        );
        Ok(())
    }

    #[test]
    fn external_integration_receipt_marks_reach_evidence_present_only() -> Result<(), String> {
        let root = copy_fixture_to_temp(
            "ffi_missing_boundary_contract",
            "unsafe-review-external-reach-receipt",
        )?;
        git_init_for_receipts(&root)?;
        let first = fixture_output_at(&root)?;
        let scope = first.scope.as_str().to_string();
        let probed = first.cards.into_iter().next().ok_or_else(|| {
            "ffi_missing_boundary_contract should emit exactly one card".to_string()
        })?;
        write_bound_receipt_for_card(
            &root,
            &probed,
            &scope,
            "external-integration-test",
            "site_reached",
        )?;

        let output = fixture_output_at(&root)?;
        let card = single_card("ffi_missing_boundary_contract reach receipt", &output)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp fixture failed: {err}"))?;
        assert_eq!(card.reach.state, "external_reached");
        assert!(card.reach.summary.contains("external-integration-test"));
        assert!(!card.missing.iter().any(|missing| missing.kind == "reach"));
        assert!(card.missing.iter().any(|missing| missing.kind == "witness"));
        assert!(!card.witness.present);
        assert!(
            card.missing
                .iter()
                .any(|missing| missing.kind == "contract")
        );
        assert!(card.missing.iter().any(|missing| missing.kind == "guard"));
        assert!(
            card.obligation_evidence
                .iter()
                .all(|evidence| evidence.reach.present)
        );
        assert!(
            card.obligation_evidence
                .iter()
                .all(|evidence| !evidence.witness.present)
        );
        Ok(())
    }

    #[test]
    fn receipted_fixture_keeps_static_guard_gap_visible() -> Result<(), String> {
        let output = fixture_output("raw_pointer_alignment_receipted")?;
        let card = single_card("raw_pointer_alignment_receipted", &output)?;

        assert_eq!(card.operation.family, OperationFamily::RawPointerRead);
        assert_eq!(card.class, ReviewClass::GuardMissing);
        // The committed fixture receipt is an unbound legacy receipt: it
        // stays visible with the reason it cannot count as current evidence.
        assert!(!card.witness.present);
        assert!(card.witness.summary.contains("unbound legacy receipt"));
        assert!(card.missing.iter().any(|missing| missing.kind == "witness"));
        assert!(card.missing.iter().any(|missing| missing.kind == "guard"));
        assert!(
            !obligation_discharge_present(card, "alignment"),
            "Miri receipt evidence must not discharge the static alignment guard obligation"
        );
        assert!(
            card.obligation_evidence
                .iter()
                .all(|evidence| !evidence.witness.present),
            "the unbound legacy receipt must not satisfy witness evidence"
        );
        Ok(())
    }

    fn fixture_output(name: &str) -> Result<AnalyzeOutput, String> {
        let root = fixture_root(name);
        fixture_output_at(&root)
    }

    fn fixture_output_at(root: &Path) -> Result<AnalyzeOutput, String> {
        analyze(AnalyzeInput {
            root: root.to_path_buf(),
            scope: Scope::Diff,
            diff: DiffSource::File(root.join("change.diff")),
            mode: AnalysisMode::Draft,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })
    }

    fn fixture_root(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(name)
    }

    fn single_card<'a>(fixture: &str, output: &'a AnalyzeOutput) -> Result<&'a ReviewCard, String> {
        if output.cards.len() != 1 {
            return Err(format!(
                "{fixture} should emit exactly one card, got {}",
                output.cards.len()
            ));
        }
        Ok(&output.cards[0])
    }

    fn temp_source_output(prefix: &str, source: &str) -> Result<AnalyzeOutput, String> {
        let root = unique_temp_dir(prefix)?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp fixture failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"js-buffer-reentry-fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
        )
        .map_err(|err| format!("write temp Cargo.toml failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), source)
            .map_err(|err| format!("write temp source failed: {err}"))?;

        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        });
        let cleanup =
            fs::remove_dir_all(&root).map_err(|err| format!("remove temp fixture failed: {err}"));
        match (output, cleanup) {
            (Ok(output), Ok(())) => Ok(output),
            (Err(err), _) => Err(err),
            (Ok(_), Err(err)) => Err(err),
        }
    }

    fn obligation_discharge_present(card: &ReviewCard, key: &str) -> bool {
        card.obligation_evidence
            .iter()
            .find(|evidence| evidence.obligation.key == key)
            .is_some_and(|evidence| evidence.discharge.present)
    }

    fn assert_no_unknown_wrapper_card(fixture: &str, output: &AnalyzeOutput) {
        assert!(
            output.cards.iter().all(|card| {
                !(card.site.kind == UnsafeSiteKind::UnsafeBlock
                    && card.operation.family == OperationFamily::Unknown)
            }),
            "{fixture} should suppress duplicate unknown unsafe-block wrapper cards"
        );
    }

    fn identity_without_count(id: &CardId) -> &str {
        id.0.rsplit_once("-c")
            .map_or(id.0.as_str(), |(base, _count)| base)
    }

    fn copy_fixture_to_temp(name: &str, prefix: &str) -> Result<PathBuf, String> {
        let source = fixture_root(name);
        let target = unique_temp_dir(prefix)?;
        copy_dir_all(&source, &target)?;
        Ok(target)
    }

    fn copy_dir_all(source: &Path, target: &Path) -> Result<(), String> {
        fs::create_dir_all(target)
            .map_err(|err| format!("create {} failed: {err}", target.display()))?;
        let entries = fs::read_dir(source)
            .map_err(|err| format!("read {} failed: {err}", source.display()))?;
        for entry in entries {
            let entry = entry.map_err(|err| format!("read_dir entry failed: {err}"))?;
            let source_path = entry.path();
            let target_path = target.join(entry.file_name());
            if source_path.is_dir() {
                copy_dir_all(&source_path, &target_path)?;
            } else {
                fs::copy(&source_path, &target_path).map_err(|err| {
                    format!(
                        "copy {} to {} failed: {err}",
                        source_path.display(),
                        target_path.display()
                    )
                })?;
            }
        }
        Ok(())
    }

    fn write_policy_ledger(
        root: &Path,
        file_name: &str,
        card_id: &str,
        date_key: &str,
    ) -> Result<(), String> {
        let policy_dir = root.join("policy");
        fs::create_dir_all(&policy_dir)
            .map_err(|err| format!("create {} failed: {err}", policy_dir.display()))?;
        fs::write(
            policy_dir.join(file_name),
            format!(
                r#"schema_version = "0.1"
status = "active"

[[entries]]
card_id = "{card_id}"
owner = "core/policy"
reason = "fixture policy match"
evidence = "test fixture"
{date_key} = "2026-08-01"
"#
            ),
        )
        .map_err(|err| format!("write policy ledger failed: {err}"))
    }

    fn write_receipt_with_strength(
        root: &Path,
        card_id: &str,
        strength: &str,
    ) -> Result<(), String> {
        write_receipt_with_tool_and_strength(root, card_id, "miri", strength)
    }

    fn write_receipt_with_tool_and_strength(
        root: &Path,
        card_id: &str,
        tool: &str,
        strength: &str,
    ) -> Result<(), String> {
        let command = if tool == "human-deep-review" {
            "manual review of cited foreign declaration and Rust extern signature"
        } else if tool == "external-integration-test" {
            "bun test test/js/sab-copy-to-unshared.test.ts"
        } else {
            "cargo +nightly miri test read_header"
        };
        let receipt_dir = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipt_dir)
            .map_err(|err| format!("create {} failed: {err}", receipt_dir.display()))?;
        fs::write(
            receipt_dir.join(format!("{}.json", tool.replace('-', "_"))),
            format!(
                r#"{{
  "schema_version": "0.1",
  "card_id": "{card_id}",
  "tool": "{tool}",
  "strength": "{strength}",
  "author": "core/fixtures",
  "recorded_at": "2026-05-18T00:00:00Z",
  "expires_at": "2099-12-31",
  "summary": "focused fixture witness passed",
  "command": "{command}",
  "limitations": ["fixture only"]
}}"#
            ),
        )
        .map_err(|err| format!("write receipt failed: {err}"))
    }

    /// Initialize a git work tree in `root` with its current contents
    /// committed and the receipt store ignored, for bound-receipt tests.
    fn git_init_for_receipts(root: &Path) -> Result<(), String> {
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.name", "receipt test"],
            vec!["config", "user.email", "receipt@example.test"],
        ] {
            run_git(root, &args)?;
        }
        fs::write(root.join(".gitignore"), ".unsafe-review/\n")
            .map_err(|err| format!("write test gitignore failed: {err}"))?;
        run_git(root, &["add", "-A"])?;
        run_git(root, &["commit", "-qm", "fixture base"])?;
        Ok(())
    }

    fn run_git(root: &Path, args: &[&str]) -> Result<String, String> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .map_err(|err| format!("run git {args:?} failed: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        String::from_utf8(output.stdout)
            .map_err(|err| format!("git {args:?} output is not UTF-8: {err}"))
    }

    /// Write a bound receipt for `card` into `root`, mirroring the analyzed
    /// card through the same constructor the card builder uses at import
    /// time. Capture completeness is established on the recorded side, so
    /// the receipt imports as applicable on the clean tree.
    fn write_bound_receipt_for_card(
        root: &Path,
        card: &ReviewCard,
        scope: &str,
        tool: &str,
        strength: &str,
    ) -> Result<(), String> {
        let command = card
            .routes
            .iter()
            .find_map(|route| route.command.clone())
            .ok_or_else(|| format!("card {} has no routable command", card.id.0))?;
        let facts = match discover_repo(root) {
            Ok(facts) => receipts::CurrentTreeFacts {
                scope: scope.to_string(),
                head_commit: facts.head_commit,
                repo_dirty: worktree_dirty(&facts.toplevel),
            },
            Err(_) => receipts::CurrentTreeFacts {
                scope: scope.to_string(),
                head_commit: None,
                repo_dirty: None,
            },
        };
        let mut recorded = receipts::current_binding_for_parts(
            &card.id.0,
            card.operation.family.as_str(),
            card.site.owner.as_deref(),
            &card.site.location.file,
            &card.site.snippet,
            &card.routes,
            &facts,
        );
        recorded.captured_complete = Some(true);
        let subject = serde_json::to_value(&recorded)
            .map_err(|err| format!("serialize test subject failed: {err}"))?;
        let receipt_dir = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipt_dir)
            .map_err(|err| format!("create {} failed: {err}", receipt_dir.display()))?;
        fs::write(
            receipt_dir.join(format!("{}.json", tool.replace('-', "_"))),
            format!(
                r#"{{
  "schema_version": "0.1",
  "card_id": "{card_id}",
  "tool": "{tool}",
  "strength": "{strength}",
  "author": "core/fixtures",
  "recorded_at": "2026-05-18T00:00:00Z",
  "expires_at": "2099-12-31",
  "summary": "focused fixture witness passed",
  "command": "{command}",
  "limitations": ["fixture only"],
  "subject": {subject}
}}"#,
                card_id = card.id.0,
            ),
        )
        .map_err(|err| format!("write receipt failed: {err}"))
    }

    fn unique_temp_dir(prefix: &str) -> Result<PathBuf, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|err| format!("system clock before UNIX_EPOCH: {err}"))?
            .as_nanos();
        Ok(std::env::temp_dir().join(format!("{prefix}-{nanos}")))
    }

    /// Build a minimal temporary crate with one `unsafe fn` so the repo-scan
    /// path and diff-scoped paths produce contrasting results.
    fn temp_unsafe_crate(prefix: &str) -> Result<PathBuf, String> {
        let root = unique_temp_dir(prefix)?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"empty-diff-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn danger(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/lib.rs failed: {err}"))?;
        Ok(root)
    }

    #[test]
    fn empty_diff_text_yields_zero_candidates_zero_cards() -> Result<(), String> {
        // Scope::Diff + DiffSource::Text("") → zero candidate files, zero cards.
        // This is the core fix for issue #1558: a valid empty diff must NOT
        // fall back to scanning all files.
        let root = temp_unsafe_crate("unsafe-review-empty-diff-text")?;
        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Diff,
            diff: DiffSource::Text(String::new()),
            mode: AnalysisMode::Draft,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        });
        let _ = fs::remove_dir_all(&root);
        let output = output?;

        assert_eq!(output.scope, Scope::Diff);
        assert_eq!(
            output.summary.cards, 0,
            "empty diff should produce zero cards, not whole-repo cards"
        );
        assert_eq!(
            output.summary.changed_rust_files, 0,
            "empty diff should report zero changed rust files"
        );
        assert_eq!(
            output.summary.changed_files, 0,
            "empty diff should report zero changed files"
        );
        assert!(output.cards.is_empty(), "card list must be empty");
        Ok(())
    }

    #[test]
    fn none_repo_scan_repo_scope_still_produces_cards() -> Result<(), String> {
        // Control: Scope::Repo + NoneRepoScan → all files scanned, cards produced.
        // This is the existing repo-scan default; the fix must not change it.
        let root = temp_unsafe_crate("unsafe-review-none-repo-scan")?;
        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        });
        let _ = fs::remove_dir_all(&root);
        let output = output?;

        assert_eq!(output.scope, Scope::Repo);
        assert!(
            output.summary.changed_rust_files > 0,
            "NoneRepoScan repo scan with an unsafe file should report changed_rust_files > 0"
        );
        assert!(
            !output.cards.is_empty(),
            "NoneRepoScan repo scan should still produce cards from the unsafe file"
        );
        Ok(())
    }

    #[test]
    fn capped_repo_scan_final_status_is_partial_with_stop_reason_max_cards() -> Result<(), String> {
        // Build a temp crate with TWO unsafe files so that a cap of 1 card stops early.
        let root = unique_temp_dir("unsafe-review-cap-status")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"cap-status-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/lib.rs failed: {err}"))?;
        fs::write(
            root.join("src/beta.rs"),
            "pub unsafe fn beta(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/beta.rs failed: {err}"))?;

        let mut final_statuses: Vec<RepoScanStatus> = Vec::new();
        let output = analyze_with_discovery_and_repo_events(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Repo,
                diff: DiffSource::NoneRepoScan,
                mode: AnalysisMode::Repo,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: Some(1),
            },
            DiscoveryOptions::repo_defaults(),
            |event| {
                if event.status.completed || event.status.partial {
                    final_statuses.push(event.status.clone());
                }
                Ok(())
            },
        )?;

        let _ = fs::remove_dir_all(&root);

        // The scan stops at cap=1, so exactly 1 card is emitted.
        assert_eq!(
            output.cards.len(),
            1,
            "capped scan should emit exactly cap=1 card"
        );

        // The final status must carry partial=true and stop_reason=MaxCards.
        let final_status = final_statuses
            .last()
            .ok_or_else(|| "expected at least one final partial/completed status".to_string())?;
        assert!(
            final_status.partial,
            "capped scan final status must be partial=true"
        );
        assert_eq!(
            final_status.stop_reason,
            RepoStopReason::MaxCards,
            "capped scan stop_reason must be MaxCards"
        );
        assert_eq!(
            final_status.cap,
            Some(1),
            "capped scan must record cap=Some(1)"
        );
        assert!(
            !final_status.completed,
            "capped scan must not report completed=true"
        );
        assert_eq!(
            final_status.cards_found, 1,
            "final status cards_found must equal the emitted card count"
        );
        Ok(())
    }

    /// Verify that a repo scan with fewer than FILE_TIMINGS_CAP candidate files
    /// produces per-file timing entries in the final status, one per scanned file.
    /// This is a drift-lock: if file_timings emission is dropped, this goes RED.
    #[test]
    fn per_file_timings_present_for_small_repo_scan() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-timings-small")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"timings-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/lib.rs failed: {err}"))?;
        fs::write(root.join("src/beta.rs"), "pub fn beta() -> u8 { 42 }\n")
            .map_err(|err| format!("write src/beta.rs failed: {err}"))?;

        let mut final_status: Option<RepoScanStatus> = None;
        let _output = analyze_with_discovery_and_repo_events(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Repo,
                diff: DiffSource::NoneRepoScan,
                mode: AnalysisMode::Repo,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: None,
            },
            DiscoveryOptions::repo_defaults(),
            |event| {
                if event.status.completed || event.status.partial {
                    final_status = Some(event.status.clone());
                }
                Ok(())
            },
        )?;

        let _ = fs::remove_dir_all(&root);

        let status = final_status.ok_or_else(|| "expected a final status event".to_string())?;
        // The scan covered 2 files — well below FILE_TIMINGS_CAP — so
        // file_timings must be present and contain exactly 2 entries.
        let timings = status
            .file_timings
            .as_ref()
            .ok_or_else(|| "file_timings must be Some(_) for a small scan".to_string())?;
        assert_eq!(
            timings.len(),
            2,
            "file_timings must have one entry per scanned file"
        );
        assert_eq!(
            status.files_scanned, 2,
            "files_scanned must match the number of timing entries"
        );
        Ok(())
    }

    /// Verify that a capped scan (max_cards=1) still emits per-file timings for
    /// all files that were scanned.  With spread-aware selection all candidate
    /// files are scanned before the cap selection is applied, so timing data
    /// reflects every scanned file and must satisfy `timings.len() == files_scanned`.
    /// Drift-lock: drop file_timings emission from repo_status_capped → RED.
    #[test]
    fn per_file_timings_partial_when_scan_capped_at_max_cards() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-timings-capped")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"timings-capped-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/lib.rs failed: {err}"))?;
        fs::write(
            root.join("src/beta.rs"),
            "pub unsafe fn beta(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/beta.rs failed: {err}"))?;

        let mut final_status: Option<RepoScanStatus> = None;
        let _output = analyze_with_discovery_and_repo_events(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Repo,
                diff: DiffSource::NoneRepoScan,
                mode: AnalysisMode::Repo,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: Some(1),
            },
            DiscoveryOptions::repo_defaults(),
            |event| {
                if event.status.completed || event.status.partial {
                    final_status = Some(event.status.clone());
                }
                Ok(())
            },
        )?;

        let _ = fs::remove_dir_all(&root);

        let status = final_status.ok_or_else(|| "expected a final status event".to_string())?;
        assert!(status.partial, "capped scan must be partial=true");
        // All candidate files are scanned before spread-aware selection applies.
        // Timing data must reflect every scanned file.
        let timings = status
            .file_timings
            .as_ref()
            .ok_or_else(|| "file_timings must be Some(_) for a capped small scan".to_string())?;
        assert_eq!(
            timings.len(),
            status.files_scanned,
            "file_timings length must match files_scanned even in a capped scan"
        );
        assert!(
            !timings.is_empty(),
            "at least one file must have been scanned before the cap"
        );
        Ok(())
    }

    /// Spread-aware cap selection guarantees that every source file with cards
    /// gets at least one representative card before the remaining budget is
    /// filled by rank.  The OLD alphabetical-prefix truncation would give ALL
    /// cards to the first file and zero to later files; the spread selection
    /// must give one card to each file even when the cap equals the file count.
    ///
    /// Setup: two files, each with two unsafe sites, cap = 2.
    /// Old behaviour: file A gets both cards, file Z gets zero.
    /// New behaviour: file A gets one card, file Z gets one card.
    ///
    /// Drift-lock: revert spread_select_cards → file_z card disappears → RED.
    #[test]
    fn spread_aware_cap_gives_representative_card_to_each_file() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-spread-cap")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"spread-cap-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        // File that sorts first alphabetically: two unsafe sites.
        // With the old cap the budget of 2 would be exhausted here, leaving
        // src/z_module.rs with zero cards.
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n\
             pub unsafe fn bravo(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/lib.rs failed: {err}"))?;
        // File that sorts last alphabetically: two unsafe sites.
        // The spread pass must ensure at least one of these appears in the output.
        fs::write(
            root.join("src/z_module.rs"),
            "pub unsafe fn zulu(ptr: *const u8) -> u8 { unsafe { *ptr } }\n\
             pub unsafe fn yankee(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/z_module.rs failed: {err}"))?;

        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: Some(2),
        })?;

        let _ = fs::remove_dir_all(&root);

        assert_eq!(output.cards.len(), 2, "cap of 2 must yield exactly 2 cards");
        assert_eq!(output.summary.cards, 2, "summary.cards must match");

        let files_represented: BTreeSet<_> = output
            .cards
            .iter()
            .map(|c| c.site.location.file.clone())
            .collect();

        assert!(
            files_represented.contains(&PathBuf::from("src/lib.rs")),
            "spread cap must keep a representative card for src/lib.rs"
        );
        assert!(
            files_represented.contains(&PathBuf::from("src/z_module.rs")),
            "spread cap must keep a representative card for src/z_module.rs \
             (previously dropped by alphabetical-prefix truncation)"
        );
        Ok(())
    }

    /// Verify that `summary.unsafe_sites` reflects the total number of unsafe
    /// seams found by the scanner **before** the `max_cards` cap is applied,
    /// so the field is distinct from `summary.cards` on a capped scan.
    ///
    /// Setup: two files each with two unsafe sites → 4 scanned sites total.
    /// Cap = 1 → summary.cards == 1, summary.unsafe_sites == 4.
    ///
    /// Drift-lock: restore `unsafe_sites: cards.len()` in summary.rs → RED.
    #[test]
    fn summary_unsafe_sites_counts_pre_cap_sites_distinct_from_cards() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-sites-distinct")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"sites-distinct-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        // Two unsafe sites in lib.rs
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n\
             pub unsafe fn bravo(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/lib.rs failed: {err}"))?;
        // Two more unsafe sites in a second file
        fs::write(
            root.join("src/z_module.rs"),
            "pub unsafe fn zulu(ptr: *const u8) -> u8 { unsafe { *ptr } }\n\
             pub unsafe fn yankee(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/z_module.rs failed: {err}"))?;

        let output = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: Some(1),
        })?;

        let _ = fs::remove_dir_all(&root);

        // The cap limits cards but must NOT hide the total site count.
        // Each `pub unsafe fn` declaration and the `unsafe { *ptr }` block inside it
        // are two distinct sites, so 4 functions × 2 = 8 scanned sites total.
        assert_eq!(
            output.cards.len(),
            1,
            "cap of 1 must yield exactly 1 card in output.cards"
        );
        assert_eq!(
            output.summary.cards, 1,
            "summary.cards must equal output.cards.len() after capping"
        );
        assert!(
            output.summary.unsafe_sites > output.summary.cards,
            "on a capped scan unsafe_sites ({}) must exceed cards ({})",
            output.summary.unsafe_sites,
            output.summary.cards
        );
        assert!(
            output.summary.unsafe_sites >= 4,
            "summary.unsafe_sites ({}) must reflect all scanned sites before the cap \
             (at least 4 unsafe fn/block seams across 4 functions)",
            output.summary.unsafe_sites
        );
        Ok(())
    }

    /// Verify that the cap decision is projected onto `summary.scan_capped` /
    /// `summary.card_cap`, so every consumer can tell a truncated scan from a
    /// complete one that genuinely found fewer gaps (#2006).
    ///
    /// A capped and an uncapped run over the same root are compared: only the
    /// capped one carries the flag, the cap value, and the disclosure line.
    ///
    /// Drift-lock: stop passing `scan_capped` into `summarize` → RED.
    #[test]
    fn summary_projects_the_cap_decision_for_capped_scans_only() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-cap-projected")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"cap-projected-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n\
             pub unsafe fn bravo(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/lib.rs failed: {err}"))?;

        let scan = |max_cards: Option<usize>| {
            analyze(AnalyzeInput {
                root: root.clone(),
                scope: Scope::Repo,
                diff: DiffSource::NoneRepoScan,
                mode: AnalysisMode::Repo,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards,
            })
        };

        let capped = scan(Some(1))?;
        let complete = scan(None)?;
        let _ = fs::remove_dir_all(&root);

        assert!(
            capped.summary.scan_capped,
            "a scan that dropped cards to honour --max-cards must set scan_capped"
        );
        assert_eq!(
            capped.summary.card_cap,
            Some(1),
            "a capped summary must carry the cap that bound it"
        );
        assert!(
            capped.summary.capped_scan_notice().is_some_and(|notice| {
                notice.contains("Partial scan") && notice.contains("--max-cards 1")
            }),
            "a capped summary must render a disclosure naming the cap, got {:?}",
            capped.summary.capped_scan_notice()
        );

        assert!(
            !complete.summary.scan_capped,
            "an uncapped scan must not claim to be capped"
        );
        assert_eq!(
            complete.summary.card_cap, None,
            "an uncapped scan carries no cap value"
        );
        assert!(
            complete.summary.capped_scan_notice().is_none(),
            "a complete scan must render no partial-scan disclosure"
        );
        // The point of the flag: the two runs report different card counts, and only
        // the flag distinguishes "capped at 1" from "found exactly 1".
        assert!(
            complete.summary.cards > capped.summary.cards,
            "fixture must produce more cards uncapped ({}) than capped ({})",
            complete.summary.cards,
            capped.summary.cards
        );
        Ok(())
    }

    /// A run whose card count happens to equal the cap exactly is NOT capped:
    /// nothing was dropped, so no disclosure may be emitted.
    ///
    /// This is the case the weaker `cards.len() == max_cards` heuristic gets
    /// wrong, and the reason the flag is projected rather than re-derived.
    ///
    /// Drift-lock: re-derive `scan_capped` as `cards == max_cards` → RED.
    #[test]
    fn summary_is_not_capped_when_card_count_merely_equals_the_cap() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-cap-exact")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"cap-exact-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/lib.rs failed: {err}"))?;

        // Discover the exact uncapped card count, then re-run with the cap set to it.
        let complete = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;
        let exact = complete.summary.cards;
        let at_cap = analyze(AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: Some(exact),
        })?;
        let _ = fs::remove_dir_all(&root);

        assert_eq!(
            at_cap.summary.cards, exact,
            "a cap equal to the card count must not drop cards"
        );
        assert!(
            !at_cap.summary.scan_capped,
            "reaching the cap without dropping any card is a complete scan, not a capped one"
        );
        assert!(
            at_cap.summary.capped_scan_notice().is_none(),
            "a complete scan must not warn about truncation it did not perform"
        );
        Ok(())
    }

    /// Verify that a scan over >= FILE_TIMINGS_CAP files omits the file_timings
    /// field entirely (truncation honesty — no silent partial list).
    /// Drift-lock: remove the cap check → timings would be Some(_) here → RED.
    #[test]
    fn per_file_timings_absent_when_file_count_at_or_above_cap() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-timings-large")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"timings-large-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        // Create exactly FILE_TIMINGS_CAP files so the condition `< cap` is false.
        for i in 0..FILE_TIMINGS_CAP {
            let name = format!("src/f{i:03}.rs");
            fs::write(root.join(&name), "pub fn f() {}\n")
                .map_err(|err| format!("write {name} failed: {err}"))?;
        }

        let mut final_status: Option<RepoScanStatus> = None;
        let _output = analyze_with_discovery_and_repo_events(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Repo,
                diff: DiffSource::NoneRepoScan,
                mode: AnalysisMode::Repo,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: None,
            },
            DiscoveryOptions::repo_defaults(),
            |event| {
                if event.status.completed || event.status.partial {
                    final_status = Some(event.status.clone());
                }
                Ok(())
            },
        )?;

        let _ = fs::remove_dir_all(&root);

        let status = final_status.ok_or_else(|| "expected a final status event".to_string())?;
        assert!(
            status.file_timings.is_none(),
            "file_timings must be None when file count >= FILE_TIMINGS_CAP (truncation honesty); \
             got: {:?}",
            status.file_timings
        );
        Ok(())
    }

    /// Drift-lock: the pipeline emits `output_bytes: None` for all scan events —
    /// the CLI writer layer stamps the final value after writing.  If this field
    /// is accidentally set during scanning the status sidecar would carry a stale
    /// zero instead of the real byte count.
    #[test]
    fn output_bytes_none_in_all_pipeline_events() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-output-bytes-pipeline")?;
        fs::create_dir_all(root.join("src")).map_err(|err| format!("create dirs failed: {err}"))?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"output-bytes-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .map_err(|err| format!("write Cargo.toml failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
        )
        .map_err(|err| format!("write src/lib.rs failed: {err}"))?;

        let mut events_checked: usize = 0;
        let _output = analyze_with_discovery_and_repo_events(
            AnalyzeInput {
                root: root.clone(),
                scope: Scope::Repo,
                diff: DiffSource::NoneRepoScan,
                mode: AnalysisMode::Repo,
                policy: PolicyMode::Advisory,
                include_unchanged_tests: true,
                max_cards: None,
            },
            DiscoveryOptions::repo_defaults(),
            |event| {
                // The pipeline must never pre-populate output_bytes — that is
                // the CLI writer's responsibility after disk writes complete.
                assert!(
                    event.status.output_bytes.is_none(),
                    "output_bytes must be None in all pipeline events; got: {:?}",
                    event.status.output_bytes
                );
                events_checked += 1;
                Ok(())
            },
        )?;

        let _ = fs::remove_dir_all(&root);

        assert!(events_checked > 0, "at least one event must be checked");
        Ok(())
    }

    /// Mixed-repository inventory baseline (#2227 step 1). The
    /// `mixed_source_roles` fixture holds production, `#[cfg(test)]`,
    /// fixture-input, generated, shared/ambiguous, and example seams.
    /// Complete inventory retains every correctly detected card; role
    /// classification (step 2) changes the selected view, never evidence
    /// or detected counts. Vocabulary: production (`src/lib.rs`,
    /// `src/generated.rs`, `shared/span.rs` via `#[path]`), test-only
    /// (`src/tested.rs` under `#[cfg(test)]`), fixture input
    /// (`tests/fixtures/`), example (`examples/`).
    #[test]
    fn mixed_source_roles_inventory_retains_every_seam() -> Result<(), String> {
        let root = fixture_root("mixed_source_roles");
        let output = analyze(AnalyzeInput {
            root,
            scope: Scope::Repo,
            diff: DiffSource::NoneRepoScan,
            mode: AnalysisMode::Repo,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        })?;

        let mut rows: Vec<String> = output
            .cards
            .iter()
            .map(|card| {
                format!(
                    "{} :: {}",
                    card.site.location.file.to_string_lossy().replace('\\', "/"),
                    card.operation.family.as_str()
                )
            })
            .collect();
        rows.sort();
        assert_eq!(
            rows,
            vec![
                "examples/demo.rs :: raw_pointer_write".to_string(),
                "shared/span.rs :: pointer_arithmetic".to_string(),
                "src/generated.rs :: get_unchecked".to_string(),
                "src/lib.rs :: nonnull_unchecked".to_string(),
                "src/lib.rs :: raw_pointer_deref".to_string(),
                "src/tested.rs :: raw_pointer_deref".to_string(),
                "tests/fixtures/byte_input.rs :: raw_pointer_deref".to_string(),
            ]
        );
        // The `#[cfg(test)]` helper seam stays visible: test-only does not
        // mean suppressed.
        assert!(
            output
                .cards
                .iter()
                .any(|card| card.site.location.file.ends_with("src/tested.rs"))
        );
        // Role distribution follows the fixture map: production seams in
        // src/lib.rs, test seams in src/tested.rs and tests/fixtures, the
        // generated helper, and unknown for the shared include plus the
        // example. Counts cover every card; production-first never hides.
        assert_eq!(output.summary.production_cards, 2);
        assert_eq!(output.summary.test_cards, 2);
        assert_eq!(output.summary.generated_cards, 1);
        assert_eq!(output.summary.unknown_cards, 2);
        assert_eq!(
            output.summary.production_cards
                + output.summary.test_cards
                + output.summary.generated_cards
                + output.summary.unknown_cards,
            output.summary.cards
        );
        // The `#[path]`-included shared file is inventoried at its real
        // location, not hidden by its directory name.
        assert!(
            output
                .cards
                .iter()
                .any(|card| card.site.location.file.ends_with("shared/span.rs"))
        );
        Ok(())
    }
}
