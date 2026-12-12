//! Select the work a scan observer actually consumes. A completed-file
//! report retains all cards seen so far. Request it only
//! for consumers that might save an interrupted scan.

use crate::api::{AnalyzeOutput, RepoScanEvent, RepoScanStatus};

pub(super) enum Observer<'a> {
    Silent,
    Progress(&'a mut dyn FnMut(&RepoScanStatus) -> Result<(), String>),
    Events(&'a mut dyn FnMut(&RepoScanEvent) -> Result<(), String>),
}

impl Observer<'_> {
    /// Refresh the existing checkpoint only for a full-event subscriber.
    pub(super) fn emit(
        &mut self,
        event: &mut RepoScanEvent,
        snapshot: impl FnOnce(&mut Option<AnalyzeOutput>),
    ) -> Result<(), String> {
        match self {
            Self::Silent => Ok(()),
            Self::Progress(progress) => progress(&event.status),
            Self::Events(events) => {
                snapshot(&mut event.partial_output);
                events(event)
            }
        }
    }
}
