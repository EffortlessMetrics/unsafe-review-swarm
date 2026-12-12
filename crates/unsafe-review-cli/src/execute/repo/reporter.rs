//! Dispatch progress, timeouts, report promotion and interruption recovery.

use super::super::render_with_format;
use super::artifacts::{ReportPaths, replace};
use super::{RepoScanScopeMetadata, signal, status};
use crate::command::{Format, RepoOptions};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use unsafe_review_core::{
    AnalyzeOutput, RepoScanEvent, RepoScanPhase, RepoScanStatus, RepoStopReason,
    render_gate_manifest_repo,
};

/// Status and cards must describe the same file boundary when a signal
/// arrives. The lock also serializes sidecar publication with promotion.
#[derive(Default)]
struct Checkpoint {
    last: Option<RepoScanStatus>,
    output: Option<AnalyzeOutput>,
    closed: bool,
}

impl Checkpoint {
    fn record(&mut self, status: &RepoScanStatus, snapshot: Option<&AnalyzeOutput>) {
        self.last = Some(status.clone());
        let Some(snapshot) = snapshot else {
            return;
        };
        let (Some(previous), Some(path)) = (&mut self.output, &status.last_path) else {
            self.output = Some(snapshot.clone());
            return;
        };
        // The SDK emits a sorted cumulative snapshot after each file.
        // Copy just the new file's cards and preserve path ordering.
        if snapshot.cards.len() > previous.cards.len() {
            let start = snapshot
                .cards
                .partition_point(|card| card.site.location.file < *path);
            let new_cards = snapshot.cards[start..]
                .iter()
                .take_while(|card| card.site.location.file == *path);
            previous.cards.splice(start..start, new_cards.cloned());
        }
        previous.summary.clone_from(&snapshot.summary);
    }
}

struct Session {
    paths: ReportPaths,
    scope: RepoScanScopeMetadata,
    format: Format,
    short: bool,
    state: Mutex<Checkpoint>,
}

impl Session {
    fn start(options: &RepoOptions, report: &Path) -> Result<Arc<Self>, String> {
        let paths = ReportPaths::new(report);
        let scope = RepoScanScopeMetadata::new(&options.check.root, &options.discovery);
        replace(&paths.status, &status::in_progress(None, &scope)?)?;
        Ok(Arc::new(Self {
            paths,
            scope,
            format: options.check.format.clone(),
            short: options.check.short,
            state: Mutex::new(Checkpoint::default()),
        }))
    }

    fn record(
        &self,
        status: &RepoScanStatus,
        output: Option<&AnalyzeOutput>,
        publish: bool,
    ) -> Result<(), String> {
        let mut checkpoint = self
            .state
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))?;
        if checkpoint.closed {
            return Err("repo scan already interrupted".into());
        }
        checkpoint.record(status, output);
        if publish {
            replace(
                &self.paths.status,
                &status::in_progress(Some(status), &self.scope)?,
            )?;
        }
        Ok(())
    }

    fn promote(
        &self,
        rendered: &str,
        output: &AnalyzeOutput,
        status: &mut RepoScanStatus,
    ) -> Result<(), String> {
        let mut checkpoint = self
            .state
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))?;
        if checkpoint.closed {
            return Err("repo scan already interrupted".into());
        }
        if let Err(error) = self.paths.promote(rendered) {
            // Selection runs after the last checkpoint. A failed rename
            // must retain that selection instead of expanding a bounded report.
            if output.summary.scan_capped {
                let mut selected = output.clone();
                selected.summary.scan_limitations.incomplete = true;
                selected.analysis_identity.state = unsafe_review_core::AnalysisState::Partial;
                checkpoint.output = Some(selected);
                checkpoint.last = Some(status.clone());
            }
            return Err(error);
        }
        checkpoint.closed = true;
        checkpoint.output = None;
        status.output_bytes = Some(rendered.len() as u64);

        // A promoted report remains usable if an auxiliary artifact fails.
        let filename = self
            .paths
            .report
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let gate = render_gate_manifest_repo(output, &filename);
        if let Err(err) = replace(&self.paths.gate, &gate) {
            eprintln!("unsafe-review repo: warning: {err}");
        }
        let result =
            status::render_repo_scan_status(status, &self.scope, output.summary.scan_limitations)
                .and_then(|text| replace(&self.paths.status, &text));
        if let Err(err) = result {
            eprintln!("unsafe-review repo: warning: failed to publish final status: {err}");
        }
        Ok(())
    }

    fn interrupt(&self, error: &str, reason: RepoStopReason, signal: Option<&str>) -> String {
        let mut message = error.to_string();
        let mut checkpoint = match self.state.lock() {
            Ok(state) => state,
            Err(err) => return format!("{error}; repo status lock poisoned: {err}"),
        };
        if checkpoint.closed {
            return message;
        }
        checkpoint.closed = true;
        // A path left by a previous run says nothing about this attempt.
        let mut retained = None;
        if let Some(output) = &checkpoint.output {
            let text = render_with_format(output, &self.format, self.short && signal.is_none());
            match replace(&self.paths.partial, &text) {
                Ok(()) => retained = Some(self.paths.partial.as_path()),
                Err(err) => {
                    message.push_str(&format!("; failed to write partial repo report: {err}"))
                }
            }
        }
        let result = status::render_repo_scan_incomplete_status(
            checkpoint.last.as_ref(),
            &message,
            retained,
            &self.scope,
            reason,
            signal,
        )
        .and_then(|text| replace(&self.paths.status, &text));
        match result {
            Ok(()) => message.push_str(&format!(
                "; incomplete repo status written to {}",
                self.paths.status.display()
            )),
            Err(err) => {
                message.push_str(&format!("; failed to update incomplete repo status: {err}"))
            }
        }
        if let Some(path) = retained {
            message.push_str(&format!("; partial repo report kept at {}", path.display()));
        }
        message
    }
}

pub(super) struct RepoStatusReporter {
    session: Option<Arc<Session>>,
    progress: bool,
    timeout_seconds: Option<u64>,
    started: Instant,
    last_phase: Option<RepoScanPhase>,
    last_heartbeat: usize,
    last_publish: Instant,
    final_status: Option<RepoScanStatus>,
    hit_timeout: bool,
    _signal_guard: signal::Guard,
}

impl RepoStatusReporter {
    pub(super) fn new(options: &RepoOptions) -> Result<Self, String> {
        let started = Instant::now();
        let session = options
            .check
            .out
            .as_deref()
            .map(|report| Session::start(options, report))
            .transpose()?;
        let interrupt_session = session.clone();
        let guard = signal::Guard::install(move |name| {
            let error = format!("interrupted by {name}");
            let message = match interrupt_session {
                Some(session) => session.interrupt(&error, RepoStopReason::Terminated, Some(name)),
                None => format!("{error}; rerun with --out to keep <out>.status.json"),
            };
            eprintln!("unsafe-review repo: {message}");
        })?;
        Ok(Self {
            session,
            progress: options.progress,
            timeout_seconds: options.timeout_seconds,
            started,
            last_phase: None,
            last_heartbeat: 0,
            last_publish: started,
            final_status: None,
            hit_timeout: false,
            _signal_guard: guard,
        })
    }

    pub(super) fn record_event(&mut self, event: &RepoScanEvent) -> Result<(), String> {
        self.record_status(&event.status, event.partial_output.as_ref())
    }

    pub(super) fn record_status(
        &mut self,
        status: &RepoScanStatus,
        output: Option<&AnalyzeOutput>,
    ) -> Result<(), String> {
        if status.phase == RepoScanPhase::Complete {
            // The analyzer is done, but the final report has yet to be written.
            self.final_status = Some(status.clone());
            return Ok(());
        }
        let mut current = status.clone();
        self.refresh_elapsed(&mut current);
        let heartbeat = self.heartbeat(&current);
        if let Some(session) = &self.session {
            // Always retain the latest checkpoint. Batch fast progress writes
            // while continuing to publish the path before scanning each file.
            let publish = heartbeat
                || output.is_some() && current.files_scanned == 1
                || current.phase == RepoScanPhase::Scanning && output.is_none()
                || self.last_publish.elapsed() >= Duration::from_millis(250);
            session.record(&current, output, publish)?;
            if publish {
                self.last_publish = Instant::now();
            }
        }
        if self.progress && heartbeat {
            eprintln!("{}", status::format_repo_progress(&current));
        }
        maybe_pause_for_repo_interrupt_after_scan(&current);
        if let Some(seconds) = self.timeout_seconds
            && self.started.elapsed() >= Duration::from_secs(seconds)
        {
            self.hit_timeout = true;
            if let Some(session) = &self.session {
                self.refresh_elapsed(&mut current);
                session.record(&current, None, false)?;
            }
            return Err(format!(
                "repo scan timed out after {seconds}s; use --include/--exclude/--max-files or a scoped --root to reduce scan scope"
            ));
        }
        Ok(())
    }

    fn heartbeat(&mut self, status: &RepoScanStatus) -> bool {
        let count = match status.phase {
            RepoScanPhase::Discovering => status.files_discovered,
            _ => status.files_scanned,
        };
        if self.last_phase.as_ref() == Some(&status.phase) && count < self.last_heartbeat + 100 {
            return false;
        }
        self.last_phase = Some(status.phase.clone());
        self.last_heartbeat = count;
        true
    }

    fn refresh_elapsed(&self, status: &mut RepoScanStatus) {
        let elapsed = self
            .started
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX);
        status.elapsed_ms = status.elapsed_ms.max(elapsed);
    }

    pub(super) fn finish(&mut self, output: &AnalyzeOutput, rendered: &str) -> Result<(), String> {
        let mut final_status = self
            .final_status
            .take()
            .ok_or("missing final repo status")?;
        self.refresh_elapsed(&mut final_status);
        if let Some(session) = &self.session {
            session.promote(rendered, output, &mut final_status)?;
        } else {
            println!("{rendered}");
        }
        if self.progress {
            eprintln!("{}", status::format_repo_progress(&final_status));
        }
        Ok(())
    }

    pub(super) fn failure(&self, error: String) -> crate::RunFailure {
        let Some(session) = &self.session else {
            return crate::RunFailure::Tool(error);
        };
        let reason = if self.hit_timeout {
            RepoStopReason::Timeout
        } else {
            RepoStopReason::Error
        };
        crate::RunFailure::Tool(session.interrupt(&error, reason, None))
    }
}

#[cfg(debug_assertions)]
fn touch_repo_interrupt_ready_file() {
    // Lets kill-based e2e tests wait for the pause instead of guessing with a
    // fixed sleep: the test polls for this file, then delivers the signal
    // while the child is deterministically parked.
    if let Ok(path) = std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_READY_FILE") {
        let _ = std::fs::write(path, "paused\n");
    }
}

#[cfg(debug_assertions)]
pub(super) fn maybe_pause_for_repo_interrupt_test() {
    let Ok(raw) = std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_MS") else {
        return;
    };
    let Ok(ms) = raw.parse::<u64>() else {
        return;
    };
    touch_repo_interrupt_ready_file();
    std::thread::sleep(Duration::from_millis(ms));
}

#[cfg(not(debug_assertions))]
pub(super) fn maybe_pause_for_repo_interrupt_test() {}

#[cfg(debug_assertions)]
fn maybe_pause_for_repo_interrupt_after_scan(status: &RepoScanStatus) {
    let Ok(raw_threshold) =
        std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCANNED")
    else {
        return;
    };
    let Ok(threshold) = raw_threshold.parse::<usize>() else {
        return;
    };
    if status.phase != RepoScanPhase::Scanning
        || status.completed
        || status.files_scanned < threshold
    {
        return;
    }
    let ms = std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCAN_MS")
        .or_else(|_| std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_MS"))
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(5_000);
    touch_repo_interrupt_ready_file();
    std::thread::sleep(Duration::from_millis(ms));
}

#[cfg(not(debug_assertions))]
fn maybe_pause_for_repo_interrupt_after_scan(_status: &RepoScanStatus) {}

#[cfg(debug_assertions)]
pub(super) fn maybe_exit_for_repo_stub_test() {
    if std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_STUB_TEST_EXIT").is_ok() {
        std::process::exit(3);
    }
}

#[cfg(not(debug_assertions))]
pub(super) fn maybe_exit_for_repo_stub_test() {}
