//! Select the work a scan observer actually consumes. A completed-file
//! report clones and summarizes every card seen so far. Request it only
//! for consumers that might save an interrupted scan.

use crate::api::{AnalyzeOutput, RepoScanEvent, RepoScanStatus};

pub(super) enum Observer<'a> {
    Silent,
    Progress(&'a mut dyn FnMut(&RepoScanStatus) -> Result<(), String>),
    Events(&'a mut dyn FnMut(&RepoScanEvent) -> Result<(), String>),
}

impl Observer<'_> {
    pub(super) fn status(&mut self, status: RepoScanStatus) -> Result<(), String> {
        self.emit(status, || None)
    }

    pub(super) fn emit(
        &mut self,
        status: RepoScanStatus,
        snapshot: impl FnOnce() -> Option<AnalyzeOutput>,
    ) -> Result<(), String> {
        match self {
            Self::Silent => Ok(()),
            Self::Progress(progress) => progress(&status),
            Self::Events(events) => events(&RepoScanEvent {
                status,
                partial_output: snapshot(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::RepoScanPhase;
    use std::time::Instant;

    #[test]
    fn only_full_events_materialize_snapshots() -> Result<(), String> {
        let status = super::super::repo_status(
            RepoScanPhase::Scanning,
            &Instant::now(),
            2,
            1,
            1,
            None,
            false,
            None,
        );
        let mut built = 0;
        let mut build = || {
            built += 1;
            None
        };
        Observer::Silent.emit(status.clone(), &mut build)?;
        let stopped = Observer::Progress(&mut |s| Err(format!("stop at {}", s.files_scanned)))
            .emit(status.clone(), &mut build);
        assert_eq!(stopped.err().as_deref(), Some("stop at 1"));
        assert_eq!(built, 0);
        Observer::Events(&mut |_| Ok(())).emit(status, || {
            built += 1;
            None
        })?;
        assert_eq!(built, 1);
        Ok(())
    }
}
