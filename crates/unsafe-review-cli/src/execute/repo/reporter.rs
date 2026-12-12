//! Collect progress, enforce the deadline, and retain completed work on interruption.

use super::super::{ensure_parent_dir, render_with_format};
use super::RepoScanScopeMetadata;
#[cfg(unix)]
use super::status::render_repo_scan_interrupted_status;
use super::status::{
    format_repo_progress, render_repo_scan_incomplete_status, render_repo_scan_status,
};
use crate::command::Format;
#[cfg(unix)]
use signal_hook::consts::signal::{SIGINT, SIGTERM};
#[cfg(unix)]
use signal_hook::iterator::{Handle as SignalHandle, Signals};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::thread;
use std::time::{Duration, Instant};
#[cfg(debug_assertions)]
use unsafe_review_core::RepoScanPhase;
use unsafe_review_core::{AnalyzeOutput, RepoScanEvent, RepoScanStatus, RepoStopReason};

pub(super) struct RepoStatusReporter {
    pub(super) status_path: Option<PathBuf>,
    partial_path: Option<PathBuf>,
    progress: bool,
    timeout_seconds: Option<u64>,
    timeout: Option<Duration>,
    started: Instant,
    last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    format: Format,
    short: bool,
    pub(super) scan_scope: RepoScanScopeMetadata,
    last_phase: Option<String>,
    last_discovery_heartbeat: usize,
    last_scan_heartbeat: usize,
    /// Set true the moment `record_event` detects a `--timeout-seconds` timeout
    /// and returns the timeout error.  This is the single source of truth that
    /// distinguishes a timeout incomplete-scan from an analysis/write error on
    /// the shared `record_incomplete` path.
    hit_timeout: bool,
    _signal_guard: Option<RepoSignalGuard>,
}
impl RepoStatusReporter {
    pub(super) fn new(
        status_path: Option<PathBuf>,
        partial_path: Option<PathBuf>,
        progress: bool,
        format: Format,
        short: bool,
        timeout_seconds: Option<u64>,
        scan_scope: RepoScanScopeMetadata,
    ) -> Result<Self, String> {
        let last_status = Arc::new(Mutex::new(None));
        let partial_output = Arc::new(Mutex::new(None));
        let signal_guard = install_repo_signal_guard(
            status_path.clone(),
            partial_path.clone(),
            last_status.clone(),
            partial_output.clone(),
            format.clone(),
            scan_scope.clone(),
        )?;
        Ok(Self {
            status_path,
            partial_path,
            progress,
            timeout_seconds,
            timeout: timeout_seconds.map(Duration::from_secs),
            started: Instant::now(),
            last_status,
            partial_output,
            format,
            short,
            scan_scope,
            last_phase: None,
            last_discovery_heartbeat: 0,
            last_scan_heartbeat: 0,
            hit_timeout: false,
            _signal_guard: signal_guard,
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
        let mut status = status.clone();
        self.refresh_elapsed(&mut status);
        *self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))? = Some(status.clone());
        if let Some(output) = output {
            *self
                .partial_output
                .lock()
                .map_err(|err| format!("repo partial output lock poisoned: {err}"))? =
                Some(output.clone());
        }
        maybe_pause_for_repo_interrupt_after_scan(&status);
        self.refresh_elapsed(&mut status);
        *self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))? = Some(status.clone());
        if let Some(path) = &self.status_path {
            ensure_parent_dir(path)?;
            fs::write(path, render_repo_scan_status(&status, &self.scan_scope)?)
                .map_err(|err| format!("write {} failed: {err}", path.display()))?;
        }
        if self.progress && self.should_print(&status) {
            eprintln!("{}", format_repo_progress(&status));
        }
        if self.timed_out(&status) {
            self.hit_timeout = true;
            return Err(self.timeout_error());
        }
        Ok(())
    }

    fn record_incomplete(
        &mut self,
        error: &str,
        partial_path: Option<&Path>,
    ) -> Result<Option<PathBuf>, String> {
        let Some(path) = self.status_path.clone() else {
            return Ok(None);
        };
        ensure_parent_dir(&path)?;
        let last_status = self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))?
            .clone();
        // A timeout is only ever surfaced when `record_event` detects it and
        // returns the timeout error (setting `hit_timeout`).  Every other
        // incomplete stop on this shared path — analysis error mid-scan or a
        // report-write failure — is an `Error`, not a timeout.
        let stop_reason = if self.hit_timeout {
            RepoStopReason::Timeout
        } else {
            RepoStopReason::Error
        };
        fs::write(
            &path,
            render_repo_scan_incomplete_status(
                last_status.as_ref(),
                error,
                partial_path.filter(|path| path.exists()),
                &self.scan_scope,
                stop_reason,
            )?,
        )
        .map_err(|err| format!("write {} failed: {err}", path.display()))?;
        Ok(Some(path))
    }

    fn should_print(&mut self, status: &RepoScanStatus) -> bool {
        let phase = status.phase.as_str();
        let phase_changed = self.last_phase.as_deref() != Some(phase);
        if phase_changed {
            self.last_phase = Some(phase.to_string());
            return true;
        }
        if status.completed {
            return true;
        }
        if status.files_scanned >= self.last_scan_heartbeat + 100 {
            self.last_scan_heartbeat = status.files_scanned;
            return true;
        }
        if status.files_discovered >= self.last_discovery_heartbeat + 100 {
            self.last_discovery_heartbeat = status.files_discovered;
            return true;
        }
        false
    }

    fn write_partial_report(&self) -> Result<Option<PathBuf>, String> {
        let Some(path) = self.partial_path.as_ref() else {
            return Ok(None);
        };
        let partial_output = self
            .partial_output
            .lock()
            .map_err(|err| format!("repo partial output lock poisoned: {err}"))?
            .clone();
        let Some(output) = partial_output else {
            return Ok(None);
        };
        ensure_parent_dir(path)?;
        fs::write(path, render_with_format(&output, &self.format, self.short))
            .map_err(|err| format!("write partial repo report {} failed: {err}", path.display()))?;
        Ok(Some(path.clone()))
    }

    fn refresh_elapsed(&self, status: &mut RepoScanStatus) {
        status.elapsed_ms = status.elapsed_ms.max(self.elapsed_ms());
    }

    fn elapsed_ms(&self) -> u64 {
        self.started
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
    }

    fn timed_out(&self, status: &RepoScanStatus) -> bool {
        // A capped scan (stop_reason == MaxCards) is a terminal success, not a
        // timeout, even if the timeout clock has elapsed by the time the final
        // capped event arrives.  Only treat a non-terminal, non-capped status as
        // timed-out to avoid misreporting a successful max-cards run as timeout.
        if status.stop_reason == RepoStopReason::MaxCards {
            return false;
        }
        !status.completed
            && self
                .timeout
                .is_some_and(|timeout| self.started.elapsed() >= timeout)
    }

    fn timeout_error(&self) -> String {
        let seconds = self.timeout_seconds.unwrap_or_default();
        format!(
            "repo scan timed out after {seconds}s; use --include/--exclude/--max-files or a scoped --root to reduce scan scope"
        )
    }

    pub(super) fn files_discovered(&self) -> usize {
        self.last_status
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|s| s.files_discovered))
            .unwrap_or(0)
    }

    /// Stamp the output byte count into the last-known status and re-write the
    /// status sidecar.  Called once, after the final report file is successfully
    /// written.  No-op when no `--out` path was given (stdout-only runs).
    ///
    /// The byte count is the disk footprint of this run's output artifact —
    /// diagnostic only, not a coverage claim, proof, UB-free, Miri-clean,
    /// site-execution, or performance guarantee.
    pub(super) fn record_final_output_bytes(&mut self, output_bytes: u64) -> Result<(), String> {
        let Some(path) = self.status_path.clone() else {
            return Ok(());
        };
        let mut last_status = self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))?;
        let Some(ref mut status) = *last_status else {
            return Ok(());
        };
        status.output_bytes = Some(output_bytes);
        ensure_parent_dir(&path)?;
        fs::write(&path, render_repo_scan_status(status, &self.scan_scope)?)
            .map_err(|err| format!("write {} failed: {err}", path.display()))
    }
}

#[cfg(unix)]
struct RepoSignalState {
    status_path: Option<PathBuf>,
    partial_path: Option<PathBuf>,
    last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    format: Format,
    scan_scope: RepoScanScopeMetadata,
}

#[cfg(unix)]
struct RepoInterruptedArtifacts {
    status_path: PathBuf,
    partial_path: Option<PathBuf>,
}

#[cfg(unix)]
impl RepoSignalState {
    fn record_interrupted(
        &self,
        signal_name: &str,
    ) -> Result<Option<RepoInterruptedArtifacts>, String> {
        let Some(path) = self.status_path.as_ref() else {
            return Ok(None);
        };
        let last_status = self
            .last_status
            .lock()
            .map_err(|err| format!("repo status lock poisoned: {err}"))?
            .clone();
        let partial_path = self.write_interrupted_partial()?;
        ensure_parent_dir(path)?;
        fs::write(
            path,
            render_repo_scan_interrupted_status(
                last_status.as_ref(),
                signal_name,
                partial_path.as_deref(),
                &self.scan_scope,
            )?,
        )
        .map_err(|err| format!("write {} failed: {err}", path.display()))?;
        Ok(Some(RepoInterruptedArtifacts {
            status_path: path.clone(),
            partial_path,
        }))
    }

    fn write_interrupted_partial(&self) -> Result<Option<PathBuf>, String> {
        let Some(path) = self.partial_path.as_ref() else {
            return Ok(None);
        };
        let partial_output = self
            .partial_output
            .lock()
            .map_err(|err| format!("repo partial output lock poisoned: {err}"))?
            .clone();
        let Some(output) = partial_output else {
            return Ok(None);
        };
        ensure_parent_dir(path)?;
        // Signal-interrupt partials keep the full rendering: an interrupted
        // scan needs complete detail for diagnosis, not the short summary.
        fs::write(path, render_with_format(&output, &self.format, false))
            .map_err(|err| format!("write partial repo report {} failed: {err}", path.display()))?;
        Ok(Some(path.clone()))
    }
}

#[cfg(unix)]
struct RepoSignalGuard {
    handle: SignalHandle,
    thread: Option<thread::JoinHandle<()>>,
}

#[cfg(not(unix))]
struct RepoSignalGuard;

#[cfg(unix)]
impl Drop for RepoSignalGuard {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(thread) = self.thread.take() {
            let _joined = thread.join();
        }
    }
}

fn install_repo_signal_guard(
    status_path: Option<PathBuf>,
    partial_path: Option<PathBuf>,
    last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    format: Format,
    scan_scope: RepoScanScopeMetadata,
) -> Result<Option<RepoSignalGuard>, String> {
    install_repo_signal_guard_impl(
        status_path,
        partial_path,
        last_status,
        partial_output,
        format,
        scan_scope,
    )
}

#[cfg(unix)]
fn install_repo_signal_guard_impl(
    status_path: Option<PathBuf>,
    partial_path: Option<PathBuf>,
    last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    format: Format,
    scan_scope: RepoScanScopeMetadata,
) -> Result<Option<RepoSignalGuard>, String> {
    let state = RepoSignalState {
        status_path,
        partial_path,
        last_status,
        partial_output,
        format,
        scan_scope,
    };
    let mut signals = Signals::new([SIGTERM, SIGINT])
        .map_err(|err| format!("install repo signal handler failed: {err}"))?;
    let handle = signals.handle();
    let thread = thread::spawn(move || {
        if let Some(signal) = signals.forever().next() {
            let signal_name = repo_signal_name(signal);
            match state.record_interrupted(signal_name) {
                Ok(Some(artifacts)) => {
                    eprintln!(
                        "unsafe-review repo: interrupted by {signal_name}; incomplete repo status written to {}",
                        artifacts.status_path.display()
                    );
                    if let Some(partial_path) = artifacts.partial_path {
                        eprintln!(
                            "unsafe-review repo: partial repo report kept at {}",
                            partial_path.display()
                        );
                    }
                }
                Ok(None) => eprintln!(
                    "unsafe-review repo: interrupted by {signal_name}; rerun with --out to keep <out>.status.json"
                ),
                Err(err) => eprintln!(
                    "unsafe-review repo: interrupted by {signal_name}; failed to write incomplete repo status: {err}"
                ),
            }
            std::process::exit(128 + signal);
        }
    });
    Ok(Some(RepoSignalGuard {
        handle,
        thread: Some(thread),
    }))
}

#[cfg(not(unix))]
fn install_repo_signal_guard_impl(
    _status_path: Option<PathBuf>,
    _partial_path: Option<PathBuf>,
    _last_status: Arc<Mutex<Option<RepoScanStatus>>>,
    _partial_output: Arc<Mutex<Option<AnalyzeOutput>>>,
    _format: Format,
    _scan_scope: RepoScanScopeMetadata,
) -> Result<Option<RepoSignalGuard>, String> {
    Ok(None)
}

#[cfg(unix)]
fn repo_signal_name(signal: i32) -> &'static str {
    match signal {
        SIGTERM => "SIGTERM",
        SIGINT => "SIGINT",
        _ => "signal",
    }
}

pub(super) fn repo_incomplete_error(
    reporter: &mut RepoStatusReporter,
    error: &str,
    partial_path: Option<&Path>,
) -> String {
    let mut message = error.to_string();
    let mut retained_partial = partial_path
        .filter(|path| path.exists())
        .map(Path::to_path_buf);
    if retained_partial.is_none() {
        match reporter.write_partial_report() {
            Ok(partial) => retained_partial = partial,
            Err(partial_err) => {
                message.push_str(&format!(
                    "; failed to write partial repo report: {partial_err}"
                ));
            }
        }
    }
    match reporter.record_incomplete(error, retained_partial.as_deref()) {
        Ok(Some(status_path)) => {
            message.push_str(&format!(
                "; incomplete repo status written to {}",
                status_path.display()
            ));
        }
        Ok(None) => {}
        Err(status_err) => {
            message.push_str(&format!(
                "; failed to update incomplete repo status: {status_err}"
            ));
        }
    }
    if let Some(partial_path) = retained_partial {
        message.push_str(&format!(
            "; partial repo report kept at {}",
            partial_path.display()
        ));
    }
    message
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
