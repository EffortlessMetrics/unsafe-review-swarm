//! Synchronization points for the binary integration tests. This module
//! is not compiled into optimized builds with debug assertions disabled.

use std::time::{Duration, Instant};

fn milliseconds(key: &str) -> Option<u64> {
    std::env::var(key).ok()?.parse().ok()
}

fn pause(ms: u64) {
    if let Some(path) = std::env::var_os("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_READY_FILE") {
        let _ = std::fs::write(path, "paused\n");
    }
    std::thread::sleep(Duration::from_millis(ms));
}

pub(super) fn before_discovery() {
    if let Some(ms) = milliseconds("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_MS") {
        pause(ms);
    }
    if std::env::var_os("UNSAFE_REVIEW_INTERNAL_REPO_STUB_TEST_EXIT").is_some() {
        std::process::exit(3);
    }
}

pub(super) fn after_file(count: usize, started: &mut Instant) {
    // Advance the clock for long-deadline tests. The normal deadline
    // comparison and the recorded elapsed time still use the same clock.
    if count == 1
        && let Some(ms) = milliseconds("UNSAFE_REVIEW_INTERNAL_REPO_TEST_ADVANCE_MS")
        && let Some(earlier) = started.checked_sub(Duration::from_millis(ms))
    {
        *started = earlier;
    }
    let threshold = std::env::var("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCANNED")
        .ok()
        .and_then(|s| s.parse::<usize>().ok());
    if threshold == Some(count) {
        let ms = milliseconds("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCAN_MS")
            .or_else(|| milliseconds("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_MS"))
            .unwrap_or(5_000);
        pause(ms);
    }
}
