//! Status-only observers never request a ReviewCard snapshot. Event observers
//! see the completed files after each scan, then the final, possibly capped,
//! output. A callback can abort at any of these boundaries.

use super::observer::Observer;
use super::summary;
use crate::api::{
    AnalyzeOutput, PerFileScanStats, RepoScanEvent, RepoScanPhase, RepoScanStatus, RepoStopReason,
};
use crate::domain::ReviewCard;
use crate::policy::PolicyState;
use std::path::Path;
use std::time::Instant;

pub(super) struct Progress<'a> {
    observer: Observer<'a>,
    started: Instant,
    event: RepoScanEvent,
}

impl<'a> Progress<'a> {
    pub(super) fn new(observer: Observer<'a>) -> Self {
        Self {
            observer,
            started: Instant::now(),
            event: RepoScanEvent {
                status: RepoScanStatus {
                    schema_version: "repo-scan-status/v1".into(),
                    phase: RepoScanPhase::Discovering,
                    elapsed_ms: 0,
                    files_discovered: 0,
                    files_scanned: 0,
                    cards_found: 0,
                    last_path: None,
                    completed: false,
                    partial: false,
                    stop_reason: RepoStopReason::None,
                    cap: None,
                    file_timings: None,
                    output_bytes: None,
                },
                partial_output: None,
            },
        }
    }

    pub(super) fn observed(&self) -> bool {
        !matches!(self.observer, Observer::Silent)
    }

    fn emit(&mut self) -> Result<(), String> {
        self.emit_with(|_| {})
    }

    fn emit_with(
        &mut self,
        snapshot: impl FnOnce(&mut Option<AnalyzeOutput>),
    ) -> Result<(), String> {
        self.event.status.elapsed_ms = self
            .started
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX);
        self.observer.emit(&mut self.event, snapshot)
    }

    pub(super) fn discovering(&mut self, count: usize, path: Option<&Path>) -> Result<(), String> {
        self.event.status.files_discovered = count;
        self.event.status.last_path = path.map(Path::to_path_buf);
        self.emit()
    }

    pub(super) fn scanning(&mut self, file_count: usize) -> Result<(), String> {
        self.event.status.phase = RepoScanPhase::Scanning;
        self.event.status.files_discovered = file_count;
        self.event.status.last_path = None;
        self.emit()
    }

    pub(super) fn before_file(&mut self, path: &Path) -> Result<(), String> {
        if !self.observed() {
            return Ok(());
        }
        self.event.status.last_path = Some(path.to_path_buf());
        // A start event reports status only. Keep the preceding completed
        // snapshot for the next append without copying it.
        let checkpoint = self.event.partial_output.take();
        self.emit()?;
        self.event.partial_output = checkpoint;
        Ok(())
    }

    pub(super) fn after_file(
        &mut self,
        output: &AnalyzeOutput,
        new_cards: &[ReviewCard],
        policy: &PolicyState,
    ) -> Result<(), String> {
        if !self.observed() {
            return Ok(());
        }
        self.event.status.files_scanned += 1;
        self.event.status.cards_found += new_cards.len();
        self.emit_with(|checkpoint| {
            // The template has no cards. All subsequent events update the
            // same checkpoint, even when a file contributed zero cards.
            let partial = checkpoint.get_or_insert_with(|| {
                let mut partial = output.clone();
                partial.summary.inherited_gaps = policy.baseline_ids().len();
                partial
            });
            partial.summary.scan_limitations = output.summary.scan_limitations;
            if partial.summary.outside_diff_ids.len() != output.summary.outside_diff_ids.len() {
                partial
                    .summary
                    .outside_diff_ids
                    .clone_from(&output.summary.outside_diff_ids);
            }
            summary::record_cards(&mut partial.summary, &partial.scope, new_cards, policy);
            partial.summary.unsafe_sites = partial.summary.cards;
            insert_file(&mut partial.cards, new_cards);
        })
    }

    pub(super) fn finish(
        mut self,
        output: AnalyzeOutput,
        file_timings: Option<Vec<PerFileScanStats>>,
    ) -> Result<AnalyzeOutput, String> {
        let status = &mut self.event.status;
        status.phase = RepoScanPhase::Complete;
        status.cards_found = output.cards.len();
        status.file_timings = file_timings;
        status.completed = !output.summary.scan_capped;
        status.partial = output.summary.scan_capped;
        if status.partial {
            status.stop_reason = RepoStopReason::MaxCards;
            status.cap = output.summary.card_cap;
        }

        if !matches!(self.observer, Observer::Events(_)) {
            self.emit()?;
            return Ok(output);
        }
        // The callback borrows the event. Move the final result through it
        // instead of deep-cloning a second copy of the full report.
        self.event.partial_output = Some(output);
        self.emit()?;
        self.event
            .partial_output
            .ok_or_else(|| "missing final analysis output".to_string())
    }
}

/// Discovery prioritizes source trees, while snapshots are path-ordered.
/// Each input is a single, already line-ordered file. Most files append.
fn insert_file(cards: &mut Vec<ReviewCard>, file: &[ReviewCard]) {
    let Some(first) = file.first() else {
        return;
    };
    let position = cards.partition_point(|card| card.site.location.file < first.site.location.file);
    cards.extend_from_slice(file);
    cards[position..].rotate_right(file.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_events_materialize_snapshots() -> Result<(), String> {
        let mut built = 0;
        let mut build = |_: &mut Option<AnalyzeOutput>| built += 1;
        Progress::new(Observer::Silent).emit_with(&mut build)?;
        let stopped = Progress::new(Observer::Progress(&mut |s| {
            Err(format!("stop at {}", s.files_scanned))
        }))
        .emit_with(&mut build);
        assert_eq!(stopped.err().as_deref(), Some("stop at 0"));
        assert_eq!(built, 0);
        Progress::new(Observer::Events(&mut |_| Ok(()))).emit_with(|_| built += 1)?;
        assert_eq!(built, 1);
        Ok(())
    }
}
