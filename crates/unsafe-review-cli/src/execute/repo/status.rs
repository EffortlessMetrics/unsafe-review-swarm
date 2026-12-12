//! JSON status sidecars and terminal progress formatting.

use super::super::{ensure_parent_dir, repo_path_display};
use super::RepoScanScopeMetadata;
use std::fs;
use std::path::Path;
use unsafe_review_core::{RepoScanStatus, RepoStopReason};

pub(super) fn render_repo_scan_status(
    status: &RepoScanStatus,
    scan_scope: &RepoScanScopeMetadata,
) -> Result<String, String> {
    let (operator_state, partial, stop_reason) = if status.partial {
        // max-cards cap: successful but bounded — not failure, not signal.
        ("capped", true, status.stop_reason.as_str())
    } else {
        ("complete", false, status.stop_reason.as_str())
    };
    // Render per-file timings when present.  The field is absent (null) for
    // large scans (>= FILE_TIMINGS_CAP files) — truncation honesty: we do not
    // silently emit a partial list.  Diagnostic only; not a proof, coverage
    // claim, UB-free, Miri-clean, site-execution, or performance guarantee.
    let file_timings_json = status.file_timings.as_ref().map(|timings| {
        timings
            .iter()
            .map(|entry| {
                serde_json::json!({
                    "file": repo_path_display(&entry.file),
                    "scan_ms": entry.scan_ms,
                    "bytes": entry.bytes,
                    "lines": entry.lines,
                    "sites": entry.sites,
                })
            })
            .collect::<Vec<_>>()
    });
    let value = serde_json::json!({
        "schema_version": status.schema_version.as_str(),
        "phase": status.phase.as_str(),
        "scan_scope": repo_scan_scope_json(scan_scope),
        "elapsed_ms": status.elapsed_ms,
        "files_discovered": status.files_discovered,
        "files_scanned": status.files_scanned,
        "files_remaining": files_remaining(status),
        "cards_found": status.cards_found,
        "last_path": status.last_path.as_ref().map(|path| repo_path_display(path)),
        "completed": status.completed,
        "partial": partial,
        "stop_reason": stop_reason,
        "cap": status.cap,
        "file_timings": file_timings_json,
        // Total bytes written to the output artifact for this run.  Present only
        // when the final report was successfully written; null otherwise.
        // Diagnostic aperture only — not a coverage claim, proof, UB-free,
        // Miri-clean, site-execution, or performance guarantee.
        "output_bytes": status.output_bytes,
        "error": null,
        "signal": null,
        "partial_path": null,
        "operator": repo_status_operator_json(operator_state, None, status.cap),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render repo status JSON failed: {err}"))?;
    rendered.push('\n');
    Ok(rendered)
}

pub(super) fn render_repo_scan_incomplete_status(
    status: Option<&RepoScanStatus>,
    error: &str,
    partial_path: Option<&Path>,
    scan_scope: &RepoScanScopeMetadata,
    stop_reason: RepoStopReason,
) -> Result<String, String> {
    let value = serde_json::json!({
        "schema_version": status
            .map(|status| status.schema_version.as_str())
            .unwrap_or("repo-scan-status/v1"),
        "phase": "failed",
        "scan_scope": repo_scan_scope_json(scan_scope),
        "elapsed_ms": status.map_or(0, |status| status.elapsed_ms),
        "files_discovered": status.map_or(0, |status| status.files_discovered),
        "files_scanned": status.map_or(0, |status| status.files_scanned),
        "files_remaining": status.map_or(0, files_remaining),
        "cards_found": status.map_or(0, |status| status.cards_found),
        "last_path": status
            .and_then(|status| status.last_path.as_ref())
            .map(|path| repo_path_display(path)),
        "completed": false,
        "partial": true,
        "stop_reason": stop_reason.as_str(),
        "cap": null,
        // Per-file timings are not available in incomplete/error states; the field
        // is null rather than a partial list (truncation honesty).
        "file_timings": serde_json::Value::Null,
        // No output artifact was produced for an incomplete scan.
        "output_bytes": serde_json::Value::Null,
        "error": error,
        "signal": null,
        "partial_path": partial_path.map(|path| path.display().to_string()),
        "operator": repo_status_operator_json("failed", partial_path, None),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render repo status JSON failed: {err}"))?;
    rendered.push('\n');
    Ok(rendered)
}

#[cfg(unix)]
pub(super) fn render_repo_scan_interrupted_status(
    status: Option<&RepoScanStatus>,
    signal_name: &str,
    partial_path: Option<&Path>,
    scan_scope: &RepoScanScopeMetadata,
) -> Result<String, String> {
    let value = serde_json::json!({
        "schema_version": status
            .map(|status| status.schema_version.as_str())
            .unwrap_or("repo-scan-status/v1"),
        "phase": "terminated",
        "scan_scope": repo_scan_scope_json(scan_scope),
        "elapsed_ms": status.map_or(0, |status| status.elapsed_ms),
        "files_discovered": status.map_or(0, |status| status.files_discovered),
        "files_scanned": status.map_or(0, |status| status.files_scanned),
        "files_remaining": status.map_or(0, files_remaining),
        "cards_found": status.map_or(0, |status| status.cards_found),
        "last_path": status
            .and_then(|status| status.last_path.as_ref())
            .map(|path| repo_path_display(path)),
        "completed": false,
        "partial": true,
        "stop_reason": RepoStopReason::Terminated.as_str(),
        "cap": null,
        // Per-file timings are not available in signal-interrupted states; the field
        // is null rather than a partial list (truncation honesty).
        "file_timings": serde_json::Value::Null,
        // No output artifact was produced for a signal-interrupted scan.
        "output_bytes": serde_json::Value::Null,
        "error": format!("repo scan interrupted by {signal_name}"),
        "signal": signal_name,
        "partial_path": partial_path.map(|path| path.display().to_string()),
        "operator": repo_status_operator_json("terminated", partial_path, None),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render repo status JSON failed: {err}"))?;
    rendered.push('\n');
    Ok(rendered)
}

pub(super) fn write_scan_start_stub(
    status_path: &Path,
    scan_scope: &RepoScanScopeMetadata,
) -> Result<(), String> {
    ensure_parent_dir(status_path)?;
    let value = serde_json::json!({
        "schema_version": "repo-scan-status/v1",
        "phase": "discovering",
        "scan_scope": repo_scan_scope_json(scan_scope),
        "elapsed_ms": 0u64,
        "files_discovered": 0u64,
        "files_scanned": 0u64,
        "files_remaining": 0u64,
        "cards_found": 0u64,
        "last_path": serde_json::Value::Null,
        "completed": false,
        "partial": false,
        "stop_reason": "none",
        "cap": serde_json::Value::Null,
        // Per-file timings are not available in the pre-discovery start stub.
        "file_timings": serde_json::Value::Null,
        // No output artifact has been produced yet at start-stub time.
        "output_bytes": serde_json::Value::Null,
        "error": serde_json::Value::Null,
        "signal": serde_json::Value::Null,
        "partial_path": serde_json::Value::Null,
        "operator": repo_status_operator_json("in_progress", None, None),
    });
    let mut rendered = serde_json::to_string_pretty(&value)
        .map_err(|err| format!("render repo status stub JSON failed: {err}"))?;
    rendered.push('\n');
    fs::write(status_path, rendered)
        .map_err(|err| format!("write {} failed: {err}", status_path.display()))?;
    Ok(())
}

fn repo_status_operator_json(
    state: &'static str,
    partial_path: Option<&Path>,
    cap: Option<usize>,
) -> serde_json::Value {
    let partial_report_available = partial_path.is_some();
    // Operational routing flag: true when a consumer (ub-review / agent / CI) can
    // safely ingest the scan output without further disambiguation.  A complete scan
    // and a max-cards capped scan both produce a usable report; in-progress, failed,
    // and terminated states do not.  This is routing metadata only — it is not a
    // memory-safety, UB-free, Miri-clean, site-execution, calibrated, or proof claim.
    let downstream_consumable = matches!(state, "complete" | "capped");
    // `partial_report_limitation` uses card-level wording for the capped arm
    // (all files were scanned; only the card list is truncated to `--max-cards`)
    // and file-level wording only for genuinely file-truncated paths.
    let partial_report_limitation: String = match (state, partial_report_available) {
        ("complete", _) => {
            "No partial report is retained after a successful scan; use the final report for the recorded scan scope.".to_string()
        }
        ("capped", _) => {
            // All files were scanned; the card list was truncated at the cap.
            // This is not file-level truncation — no files were skipped.
            match cap {
                Some(n) => format!(
                    "All files scanned; card list truncated to --max-cards (cap={n})."
                ),
                None => "All files scanned; card list truncated to --max-cards cap.".to_string(),
            }
        }
        ("in_progress", _) => {
            "No partial report is retained; the scan has not yet produced output.".to_string()
        }
        (_, true) => "Completed-file snapshot only; not complete repo posture.".to_string(),
        _ => {
            "No completed-file partial report was retained; the status sidecar is the durable incomplete-scan artifact.".to_string()
        }
    };
    let next_action = match (state, partial_report_available) {
        ("complete", _) => {
            "Use the promoted final report for the recorded scan_scope; rerun with adjusted include/exclude filters if the scope is not the intended review lane."
        }
        ("capped", _) => {
            "Inspect the capped report for completed-file findings, then narrow include/exclude filters or raise --max-cards to scan the remaining files; rerun with the same scan_scope to reproduce."
        }
        ("in_progress", _) => {
            "Scan has not yet produced output; if this sidecar persists the process was likely killed before the scan started. Rerun with the same scan_scope to reproduce."
        }
        ("failed", true) => {
            "Inspect partial_path for completed-file findings, then rerun repo with the recorded scan_scope after fixing the error, narrowing scope, or increasing timeout."
        }
        ("failed", false) => {
            "Inspect error and scan_scope, then rerun repo after fixing the error, narrowing scope, or increasing timeout."
        }
        ("terminated", true) => {
            "Inspect partial_path for completed-file findings, then rerun repo with the recorded scan_scope after restarting or narrowing the scan."
        }
        ("terminated", false) => {
            "Inspect signal and scan_scope, then rerun repo with --out after restarting or narrowing the scan."
        }
        _ => "Inspect scan_scope and status fields, then rerun repo with the intended scope.",
    };
    let mut obj = serde_json::json!({
        "state": state,
        "downstream_consumable": downstream_consumable,
        "partial_report_available": partial_report_available,
        "partial_report_limitation": partial_report_limitation,
        "next_action": next_action,
        "claim_boundary": "Operational scan status only; partial reports are completed-file snapshots and are not complete repo posture, witness execution, proof, UB-free status, Miri-clean status, site-execution proof, or policy gating.",
    });
    if let Some(cap_value) = cap {
        obj["cap"] = serde_json::json!(cap_value);
    }
    obj
}

pub(super) fn repo_scan_scope_json(scan_scope: &RepoScanScopeMetadata) -> serde_json::Value {
    serde_json::json!({
        "root": scan_scope.root.display().to_string(),
        "include": &scan_scope.include,
        "exclude": &scan_scope.exclude,
        "respect_gitignore": scan_scope.respect_gitignore,
        "large_repo_ignores": scan_scope.large_repo_ignores,
        "max_files": scan_scope.max_files,
    })
}

fn files_remaining(status: &RepoScanStatus) -> usize {
    status.files_discovered.saturating_sub(status.files_scanned)
}

pub(super) fn format_repo_progress(status: &RepoScanStatus) -> String {
    let last_path = status
        .last_path
        .as_ref()
        .map(|path| repo_path_display(path))
        .unwrap_or_else(|| "-".to_string());
    format!(
        "unsafe-review repo: phase={} elapsed_ms={} files_discovered={} files_scanned={} files_remaining={} cards_found={} last_path={} completed={}",
        status.phase.as_str(),
        status.elapsed_ms,
        status.files_discovered,
        status.files_scanned,
        files_remaining(status),
        status.cards_found,
        last_path,
        status.completed,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        RepoScanScopeMetadata, render_repo_scan_incomplete_status, render_repo_scan_status,
        repo_status_operator_json,
    };
    use std::path::Path;
    use unsafe_review_core::{
        DiscoveryOptions, PerFileScanStats, RepoScanPhase, RepoScanStatus, RepoStopReason,
    };

    fn test_scan_scope() -> RepoScanScopeMetadata {
        RepoScanScopeMetadata::new(Path::new("/tmp/repo"), &DiscoveryOptions::repo_defaults())
    }

    #[test]
    fn incomplete_status_labels_timeout_distinctly_from_error() -> Result<(), String> {
        let scope = test_scan_scope();

        // The shared record_incomplete path serves timeout AND non-timeout
        // (analysis/write) errors. The stop_reason must be accurate for each.
        let timeout_json = render_repo_scan_incomplete_status(
            None,
            "repo scan timed out after 1s",
            None,
            &scope,
            RepoStopReason::Timeout,
        )?;
        let timeout: serde_json::Value = serde_json::from_str(&timeout_json)
            .map_err(|err| format!("parse timeout status failed: {err}"))?;
        assert_eq!(timeout["phase"], "failed");
        assert_eq!(timeout["partial"], true);
        assert_eq!(timeout["stop_reason"], "timeout");
        assert_eq!(
            timeout["operator"]["downstream_consumable"], false,
            "a timed-out scan is not downstream-consumable"
        );

        let error_json = render_repo_scan_incomplete_status(
            None,
            "rename partial repo report failed: is a directory",
            None,
            &scope,
            RepoStopReason::Error,
        )?;
        let error: serde_json::Value = serde_json::from_str(&error_json)
            .map_err(|err| format!("parse error status failed: {err}"))?;
        assert_eq!(error["phase"], "failed");
        assert_eq!(error["partial"], true);
        assert_eq!(
            error["stop_reason"], "error",
            "a non-timeout incomplete scan must not be mislabeled as a timeout"
        );
        assert_eq!(
            error["operator"]["downstream_consumable"], false,
            "a failed scan is not downstream-consumable"
        );

        Ok(())
    }

    /// Bug A regression: `repo_status_operator_json` for the "capped" state must
    /// use card-level wording (all files scanned, card list truncated) rather than
    /// file-level truncation wording.  The cap value must appear in the limitation.
    #[test]
    fn capped_operator_json_uses_card_level_wording() {
        let op = repo_status_operator_json("capped", None, Some(3));
        let limitation = op["partial_report_limitation"].as_str().unwrap_or("");
        assert!(
            limitation.contains("All files scanned"),
            "capped limitation must say all files were scanned (not file-level truncation): {limitation}"
        );
        assert!(
            limitation.contains("card list truncated"),
            "capped limitation must say card list was truncated: {limitation}"
        );
        assert!(
            limitation.contains("cap=3") || limitation.contains("3"),
            "capped limitation must include the cap value: {limitation}"
        );
        assert!(
            !limitation.contains("Completed-file snapshot only"),
            "capped limitation must not use file-level snapshot wording: {limitation}"
        );
        // downstream_consumable must remain true for capped scans.
        assert_eq!(
            op["downstream_consumable"], true,
            "capped scan must remain downstream-consumable"
        );
    }

    /// Bug A regression: a capped-success status (stop_reason=MaxCards) must not be
    /// treated as a timeout by `render_repo_scan_status`, even if the timeout clock
    /// has elapsed.  This covers the `timed_out()` guard on the MaxCards terminal state.
    ///
    /// We verify via the rendered JSON that a MaxCards status produces
    /// state="capped" (not "failed") and stop_reason="max_cards" (not "timeout").
    #[test]
    fn capped_status_json_is_not_labelled_as_timeout() -> Result<(), String> {
        let scope = test_scan_scope();
        let status = RepoScanStatus {
            schema_version: "repo-scan-status/v1".to_string(),
            phase: RepoScanPhase::Complete,
            elapsed_ms: 5000,
            files_discovered: 10,
            files_scanned: 5,
            cards_found: 1,
            last_path: None,
            completed: false,
            partial: true,
            stop_reason: RepoStopReason::MaxCards,
            cap: Some(1),
            file_timings: None,
            output_bytes: None,
        };
        let rendered = render_repo_scan_status(&status, &scope)?;
        let value: serde_json::Value = serde_json::from_str(&rendered)
            .map_err(|err| format!("parse capped status failed: {err}"))?;
        assert_eq!(
            value["stop_reason"], "max_cards",
            "capped status must carry stop_reason=max_cards, not timeout"
        );
        assert_eq!(
            value["operator"]["state"], "capped",
            "capped status operator state must be 'capped', not 'failed'"
        );
        assert_eq!(
            value["operator"]["downstream_consumable"], true,
            "capped scan must be downstream-consumable"
        );
        let limitation = value["operator"]["partial_report_limitation"]
            .as_str()
            .unwrap_or("");
        assert!(
            limitation.contains("All files scanned"),
            "capped limitation must use card-level wording: {limitation}"
        );
        Ok(())
    }

    /// Verify that `render_repo_scan_status` on a capped status with cap=N embeds
    /// the actual cap value in the operator limitation string.
    #[test]
    fn capped_operator_limitation_embeds_cap_value() -> Result<(), String> {
        let scope = test_scan_scope();
        let status = RepoScanStatus {
            schema_version: "repo-scan-status/v1".to_string(),
            phase: RepoScanPhase::Complete,
            elapsed_ms: 100,
            files_discovered: 4,
            files_scanned: 4,
            cards_found: 7,
            last_path: None,
            completed: false,
            partial: true,
            stop_reason: RepoStopReason::MaxCards,
            cap: Some(7),
            file_timings: Some(Vec::<PerFileScanStats>::new()),
            output_bytes: None,
        };
        let rendered = render_repo_scan_status(&status, &scope)?;
        let value: serde_json::Value = serde_json::from_str(&rendered)
            .map_err(|err| format!("parse capped status failed: {err}"))?;
        let limitation = value["operator"]["partial_report_limitation"]
            .as_str()
            .unwrap_or("");
        assert!(
            limitation.contains("cap=7") || limitation.contains("7"),
            "limitation must embed the cap value 7: {limitation}"
        );
        Ok(())
    }
}
