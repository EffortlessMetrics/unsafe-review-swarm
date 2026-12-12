//! End-to-end checks that require the debug CLI's synchronization hooks.
//! Real timeouts and the initial status are also tested in the reporter in
//! both profiles. The optimized CLI must ignore all of these controls.

use super::{
    TempDir, assert_default_repo_status_scope, assert_repo_status_operator, copy_dir_all,
    fixture_root, os, parse_json, stdout_text,
};
use serde_json::Value;
use std::error::Error;
use std::fs;
use std::process::Command;
#[cfg(unix)]
use std::{path::Path, process::Stdio};

#[test]
fn repo_timeout_keeps_completed_file_partial_snapshot() -> Result<(), Box<dyn Error>> {
    let fixture = fixture_root("raw_pointer_alignment");
    let temp = TempDir::new("unsafe-review-repo-timeout-partial-e2e")?;
    let scan_root = temp.path().join("fixture");
    copy_dir_all(&fixture, &scan_root)?;
    fs::write(scan_root.join("src/z_safe.rs"), "pub fn safe() {}\n")?;
    let report_path = temp.path().join("repo.json");
    let partial_path = temp.path().join("repo.json.partial");
    let status_path = temp.path().join("repo.json.status.json");

    // Keep a generous startup budget on slower runners. Simulate twenty
    // seconds of work after the first file without sleeping in the suite.
    let output = Command::new(env!("CARGO_BIN_EXE_unsafe-review"))
        .args([
            os("repo"),
            os("--root"),
            scan_root.as_os_str().to_os_string(),
            os("--format"),
            os("json"),
            os("--out"),
            report_path.as_os_str().to_os_string(),
            os("--timeout-seconds"),
            os("15"),
        ])
        .env("UNSAFE_REVIEW_INTERNAL_REPO_TEST_ADVANCE_MS", "20000")
        .output()?;
    if output.status.success() {
        return Err(format!(
            "expected timeout command to fail\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }

    assert_eq!(stdout_text(&output)?.trim(), "");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("repo scan timed out after 15s"),
        "stderr should explain the timeout: {stderr}"
    );
    assert!(
        stderr.contains("incomplete repo status written to"),
        "stderr should point to the incomplete status sidecar: {stderr}"
    );
    assert!(
        stderr.contains("partial repo report kept at"),
        "stderr should point to the retained partial report: {stderr}"
    );
    assert!(
        !report_path.exists(),
        "timed-out report should not look successful"
    );
    assert!(
        partial_path.exists(),
        "timeout after a completed file should retain a partial report"
    );
    let partial = parse_json(&fs::read_to_string(&partial_path)?)?;
    assert_eq!(partial["scope"], "repo");
    assert_eq!(partial["summary"]["rust_files"], 2);
    assert_eq!(partial["summary"]["cards"], 1);
    assert_eq!(partial["cards"][0]["site"]["file"], "src/lib.rs");

    let status = parse_json(&fs::read_to_string(&status_path)?)?;
    assert_eq!(status["schema_version"], "repo-scan-status/v1");
    assert_eq!(status["phase"], "failed");
    assert!(status["elapsed_ms"].as_u64().is_some_and(|ms| ms >= 20_000));
    assert_default_repo_status_scope(&status, &scan_root, 1)?;
    assert_eq!(status["completed"], false);
    assert_eq!(status["partial"], true);
    assert_eq!(status["stop_reason"], "timeout");
    assert_eq!(status["cap"], Value::Null);
    assert_eq!(status["files_discovered"], 2);
    assert_eq!(status["files_scanned"], 1);
    assert_eq!(status["cards_found"], 1);
    assert_eq!(status["signal"], Value::Null);
    assert!(
        status["error"]
            .as_str()
            .unwrap_or("")
            .contains("repo scan timed out after 15s")
    );
    assert!(
        status["partial_path"]
            .as_str()
            .unwrap_or("")
            .ends_with("repo.json.partial")
    );
    assert_repo_status_operator(&status, "failed", true, "increasing timeout")?;

    Ok(())
}

/// Drift-lock: if file_timings is emitted even for the incomplete/timeout path
/// (which would be a partial list without announcement), this test goes RED by
/// confirming the field is null in the timeout sidecar.
#[test]
fn repo_status_sidecar_file_timings_null_for_timeout_path() -> Result<(), Box<dyn Error>> {
    let fixture = fixture_root("raw_pointer_alignment");
    let temp = TempDir::new("unsafe-review-repo-timings-timeout-e2e")?;
    let scan_root = temp.path().join("fixture");
    copy_dir_all(&fixture, &scan_root)?;
    fs::write(scan_root.join("src/z_safe.rs"), "pub fn safe() {}\n")?;
    let report_path = temp.path().join("repo.json");
    let status_path = temp.path().join("repo.json.status.json");

    // Run with a tight timeout so the scan stops mid-way.
    let output = Command::new(env!("CARGO_BIN_EXE_unsafe-review"))
        .args([
            os("repo"),
            os("--root"),
            scan_root.as_os_str().to_os_string(),
            os("--format"),
            os("json"),
            os("--out"),
            report_path.as_os_str().to_os_string(),
            os("--timeout-seconds"),
            os("1"),
        ])
        .env(
            "UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCANNED",
            "1",
        )
        .env(
            "UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCAN_MS",
            "1100",
        )
        .output()?;
    assert!(!output.status.success(), "timeout scan must exit non-zero");

    let status = parse_json(&fs::read_to_string(&status_path)?)?;
    assert_eq!(status["stop_reason"], "timeout");
    // Timeout incomplete status must have file_timings: null — truncation
    // honesty: we never emit a partial list without announcement.
    assert!(
        status["file_timings"].is_null(),
        "file_timings must be null in timeout incomplete status; got: {}",
        status["file_timings"]
    );

    Ok(())
}

/// Drift-lock: a timeout-incomplete scan must have `output_bytes: null` in its
/// status sidecar — no final report was written, so no byte count is available.
/// If output_bytes is accidentally populated for an incomplete scan, this goes RED.
#[test]
fn repo_status_sidecar_output_bytes_null_for_timeout_path() -> Result<(), Box<dyn Error>> {
    let fixture = fixture_root("raw_pointer_alignment");
    let temp = TempDir::new("unsafe-review-repo-output-bytes-timeout-e2e")?;
    let scan_root = temp.path().join("fixture");
    copy_dir_all(&fixture, &scan_root)?;
    fs::write(scan_root.join("src/z_safe.rs"), "pub fn safe() {}\n")?;
    let report_path = temp.path().join("repo.json");
    let status_path = temp.path().join("repo.json.status.json");

    // Run with a tight timeout so the scan stops mid-way.
    let output = Command::new(env!("CARGO_BIN_EXE_unsafe-review"))
        .args([
            os("repo"),
            os("--root"),
            scan_root.as_os_str().to_os_string(),
            os("--format"),
            os("json"),
            os("--out"),
            report_path.as_os_str().to_os_string(),
            os("--timeout-seconds"),
            os("1"),
        ])
        .env(
            "UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCANNED",
            "1",
        )
        .env(
            "UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCAN_MS",
            "1100",
        )
        .output()?;
    assert!(!output.status.success(), "timeout scan must exit non-zero");

    let status = parse_json(&fs::read_to_string(&status_path)?)?;
    assert_eq!(status["stop_reason"], "timeout");
    // Timeout incomplete status must have output_bytes: null — no final
    // report was produced so no byte count is available.
    assert!(
        status["output_bytes"].is_null(),
        "output_bytes must be null in timeout incomplete status; got: {}",
        status["output_bytes"]
    );

    Ok(())
}

#[cfg(unix)]
#[test]
fn repo_sigterm_writes_interrupted_status_sidecar() -> Result<(), Box<dyn Error>> {
    let fixture = fixture_root("raw_pointer_alignment");
    let temp = TempDir::new("unsafe-review-repo-sigterm-e2e")?;
    let report_path = temp.path().join("repo.json");
    let partial_path = temp.path().join("repo.json.partial");
    let status_path = temp.path().join("repo.json.status.json");
    let ready_path = temp.path().join("paused.ready");

    let child = Command::new(env!("CARGO_BIN_EXE_unsafe-review"))
        .args([
            os("repo"),
            os("--root"),
            fixture.as_os_str().to_os_string(),
            os("--format"),
            os("json"),
            os("--out"),
            report_path.as_os_str().to_os_string(),
        ])
        .env("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_MS", "5000")
        .env(
            "UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_READY_FILE",
            ready_path.as_os_str(),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    wait_for_pause_ready(&ready_path)?;
    let kill_status = Command::new("kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .status()?;
    assert!(kill_status.success(), "kill -TERM should succeed");

    let output = child.wait_with_output()?;
    assert_eq!(output.status.code(), Some(143));
    assert_eq!(stdout_text(&output)?.trim(), "");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("interrupted by SIGTERM"),
        "stderr should explain SIGTERM interruption: {stderr}"
    );
    assert!(
        stderr.contains("incomplete repo status written to"),
        "stderr should point to the status sidecar: {stderr}"
    );
    assert!(
        !report_path.exists(),
        "final report should not look successful"
    );
    assert!(
        !partial_path.exists(),
        "SIGTERM before rendering should not invent a partial report"
    );

    let status = parse_json(&fs::read_to_string(&status_path)?)?;
    assert_eq!(status["schema_version"], "repo-scan-status/v1");
    assert_eq!(status["phase"], "terminated");
    assert_default_repo_status_scope(&status, &fixture, 0)?;
    assert_eq!(status["completed"], false);
    assert_eq!(status["partial"], true);
    assert_eq!(status["stop_reason"], "terminated");
    assert_eq!(status["cap"], Value::Null);
    assert_eq!(status["signal"], "SIGTERM");
    assert!(
        status["error"]
            .as_str()
            .unwrap_or("")
            .contains("interrupted by SIGTERM")
    );
    assert!(status["partial_path"].is_null());
    assert_repo_status_operator(&status, "terminated", false, "rerun repo with --out")?;

    Ok(())
}

#[cfg(unix)]
#[test]
fn repo_sigterm_keeps_completed_file_partial_report() -> Result<(), Box<dyn Error>> {
    let fixture = fixture_root("raw_pointer_alignment");
    let temp = TempDir::new("unsafe-review-repo-sigterm-partial-e2e")?;
    let scan_root = temp.path().join("fixture");
    copy_dir_all(&fixture, &scan_root)?;
    fs::write(scan_root.join("src/z_safe.rs"), "pub fn safe() {}\n")?;
    let report_path = temp.path().join("repo.json");
    let partial_path = temp.path().join("repo.json.partial");
    let status_path = temp.path().join("repo.json.status.json");
    let ready_path = temp.path().join("paused.ready");

    let child = Command::new(env!("CARGO_BIN_EXE_unsafe-review"))
        .args([
            os("repo"),
            os("--root"),
            scan_root.as_os_str().to_os_string(),
            os("--format"),
            os("json"),
            os("--out"),
            report_path.as_os_str().to_os_string(),
        ])
        .env(
            "UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_AFTER_SCANNED",
            "1",
        )
        .env(
            "UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_READY_FILE",
            ready_path.as_os_str(),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    wait_for_pause_ready(&ready_path)?;
    // Read while the process is parked, but always reap it before assertions.
    let live_status = fs::read_to_string(&status_path);
    let kill_status = Command::new("kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .status()?;
    assert!(kill_status.success(), "kill -TERM should succeed");

    let output = child.wait_with_output()?;
    let live = parse_json(&live_status?)?;
    assert_eq!(live["phase"], "scanning");
    assert_eq!(live["operator"]["state"], "in_progress");
    assert_eq!(live["operator"]["downstream_consumable"], false);
    assert_eq!(output.status.code(), Some(143));
    assert_eq!(stdout_text(&output)?.trim(), "");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("interrupted by SIGTERM"),
        "stderr should explain SIGTERM interruption: {stderr}"
    );
    assert!(
        stderr.contains("incomplete repo status written to"),
        "stderr should point to the status sidecar: {stderr}"
    );
    assert!(
        stderr.contains("partial repo report kept at"),
        "stderr should point to the retained partial report: {stderr}"
    );
    assert!(
        !report_path.exists(),
        "final report should not look successful"
    );
    assert!(
        partial_path.exists(),
        "SIGTERM after a completed file should retain a partial report"
    );
    let partial = parse_json(&fs::read_to_string(&partial_path)?)?;
    assert_eq!(partial["scope"], "repo");
    assert_eq!(partial["summary"]["rust_files"], 2);
    assert_eq!(partial["summary"]["cards"], 1);
    assert_eq!(partial["cards"][0]["site"]["file"], "src/lib.rs");

    let status = parse_json(&fs::read_to_string(&status_path)?)?;
    assert_eq!(status["schema_version"], "repo-scan-status/v1");
    assert_eq!(status["phase"], "terminated");
    assert_default_repo_status_scope(&status, &scan_root, 1)?;
    assert_eq!(status["completed"], false);
    assert_eq!(status["partial"], true);
    assert_eq!(status["stop_reason"], "terminated");
    assert_eq!(status["cap"], Value::Null);
    assert_eq!(status["signal"], "SIGTERM");
    assert_eq!(status["files_discovered"], 2);
    assert_eq!(status["files_scanned"], 1);
    assert_eq!(status["cards_found"], 1);
    assert!(
        status["partial_path"]
            .as_str()
            .unwrap_or("")
            .ends_with("repo.json.partial")
    );
    assert_repo_status_operator(&status, "terminated", true, "restarting or narrowing")?;

    Ok(())
}

#[test]
fn repo_scan_start_stub_written_before_pipeline() -> Result<(), Box<dyn Error>> {
    // Verify that <out>.status.json is written immediately after RepoStatusReporter::new,
    // before analyze_with_discovery_and_repo_events fires its first event.
    // The debug exit hook (UNSAFE_REVIEW_INTERNAL_REPO_STUB_TEST_EXIT) causes the process
    // to exit(3) right after the stub is written, so we can observe the pre-pipeline state.
    let fixture = fixture_root("raw_pointer_alignment");
    let temp = TempDir::new("unsafe-review-repo-stub-e2e")?;
    let report_path = temp.path().join("repo.json");
    let status_path = temp.path().join("repo.json.status.json");

    let output = Command::new(env!("CARGO_BIN_EXE_unsafe-review"))
        .args([
            os("repo"),
            os("--root"),
            fixture.as_os_str().to_os_string(),
            os("--include"),
            os("src/lib.rs"),
            os("--format"),
            os("json"),
            os("--out"),
            report_path.as_os_str().to_os_string(),
        ])
        .env("UNSAFE_REVIEW_INTERNAL_REPO_STUB_TEST_EXIT", "1")
        .output()?;
    assert_eq!(
        output.status.code(),
        Some(3),
        "expected stub-test exit code 3\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(
        !report_path.exists(),
        "final report must not exist before the pipeline ran"
    );
    assert!(
        status_path.exists(),
        "status sidecar must exist immediately after reporter construction"
    );
    let status = parse_json(&fs::read_to_string(&status_path)?)?;
    assert_eq!(status["schema_version"], "repo-scan-status/v1");
    assert_eq!(
        status["phase"], "discovering",
        "stub phase must be 'discovering'"
    );
    assert_eq!(
        status["stop_reason"], "none",
        "stub stop_reason must be 'none'"
    );
    assert_eq!(status["completed"], false, "stub must not be completed");
    assert_eq!(status["partial"], false, "stub must not be partial");
    assert_eq!(status["elapsed_ms"], 0u64, "stub elapsed_ms must be 0");
    assert_eq!(
        status["files_discovered"], 0u64,
        "stub files_discovered must be 0"
    );
    assert_eq!(
        status["files_scanned"], 0u64,
        "stub files_scanned must be 0"
    );
    assert_eq!(
        status["files_remaining"], 0u64,
        "stub files_remaining must be 0"
    );
    assert_eq!(status["cards_found"], 0u64, "stub cards_found must be 0");
    assert!(status["last_path"].is_null(), "stub last_path must be null");
    assert!(status["cap"].is_null(), "stub cap must be null");
    assert!(status["error"].is_null(), "stub error must be null");
    assert!(status["signal"].is_null(), "stub signal must be null");
    assert!(
        status["partial_path"].is_null(),
        "stub partial_path must be null"
    );
    // scan_scope must be populated with the root from the command
    assert_eq!(
        status["scan_scope"]["root"],
        fixture.display().to_string(),
        "stub scan_scope.root must be set"
    );
    assert_eq!(
        status["scan_scope"]["include"][0], "src/lib.rs",
        "stub scan_scope.include must be populated"
    );
    let operator = status
        .get("operator")
        .ok_or("stub status is missing operator block")?;
    assert_eq!(
        operator["state"], "in_progress",
        "stub operator state must be 'in_progress'"
    );
    assert!(
        operator["next_action"]
            .as_str()
            .unwrap_or("")
            .contains("scan_scope"),
        "stub operator next_action must mention scan_scope"
    );
    let boundary = operator["claim_boundary"].as_str().unwrap_or("");
    assert!(
        boundary.contains("Operational scan status only"),
        "stub operator claim_boundary must carry trust boundary: {boundary}"
    );

    Ok(())
}

/// Wait for a child process to signal it reached its test pause, instead of
/// guessing with a fixed sleep. A fixed sleep flakes under parallel load when
/// the child starts slowly: the signal then lands during startup and the
/// assertions observe a different state.
#[cfg(unix)]
fn wait_for_pause_ready(ready_path: &Path) -> Result<(), Box<dyn Error>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !ready_path.exists() {
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for paused child signal at {}",
                ready_path.display()
            )
            .into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(())
}
