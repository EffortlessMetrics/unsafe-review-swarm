use super::*;
use crate::command::CheckOptions;
use serde_json::Value;
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use unsafe_review_core::{
    AnalysisMode, AnalyzeInput, Scope, analyze_with_discovery_and_repo_events,
};

struct ScanRoot(PathBuf);

impl Drop for ScanRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn timeout_at_a_completed_file_preserves_the_checkpoint_in_both_profiles()
-> Result<(), Box<dyn Error>> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("repo-deadline-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir)?;
    let fixture = ScanRoot(dir);
    let root = &fixture.0;
    fs::write(
        root.join("a.rs"),
        "pub fn f(p: *const u8) -> u8 { unsafe { *p } }\n",
    )?;
    fs::write(root.join("b.rs"), "fn quiet() {}\n")?;
    let report = root.join("report.json");
    let status = || -> Result<Value, Box<dyn Error>> {
        Ok(serde_json::from_str(&fs::read_to_string(
            root.join("report.json.status.json"),
        )?)?)
    };
    let options = RepoOptions {
        check: CheckOptions {
            root: root.clone(),
            format: Format::Json,
            out: Some(report.clone()),
            ..CheckOptions::default()
        },
        timeout_seconds: Some(30),
        ..RepoOptions::default()
    };
    let mut reporter = RepoStatusReporter::new(&options)?;
    let stub = status()?;
    assert_eq!(stub["phase"], "discovering");
    assert_eq!(stub["operator"]["state"], "in_progress");
    assert_eq!(stub["operator"]["downstream_consumable"], false);
    assert_eq!(stub["files_discovered"], 0);
    assert_eq!(stub["elapsed_ms"], 0);
    assert!(!report.exists());

    let input = AnalyzeInput {
        root: root.clone(),
        scope: Scope::Repo,
        mode: AnalysisMode::Repo,
        ..AnalyzeInput::default()
    };
    let result = analyze_with_discovery_and_repo_events(input, options.discovery, |event| {
        if event.status.files_scanned == 1 {
            // Expire the budget exactly at the first checkpoint, without
            // depending on CPU speed, filesystem speed, or process startup.
            reporter.started = reporter
                .started
                .checked_sub(Duration::from_secs(31))
                .ok_or("unable to backdate elapsed time")?;
        }
        reporter.record_event(event)
    });
    let error = result.err().ok_or("expected a timeout")?;
    let message = reporter.failure(error).to_string();
    assert!(message.contains("timed out after 30s"));
    let failed = status()?;
    assert_eq!(failed["phase"], "failed");
    assert_eq!(failed["stop_reason"], "timeout");
    assert_eq!(failed["files_scanned"], 1);
    assert_eq!(failed["files_remaining"], 1);
    assert_eq!(failed["cards_found"], 1);
    assert_eq!(failed["partial"], true);
    assert_eq!(failed["completed"], false);
    assert!(failed["elapsed_ms"].as_u64().is_some_and(|ms| ms >= 31_000));
    assert!(failed["file_timings"].is_null());
    assert!(failed["output_bytes"].is_null());
    assert_eq!(failed["operator"]["downstream_consumable"], false);
    let path = failed["partial_path"]
        .as_str()
        .ok_or("missing checkpoint path")?;
    let partial: Value = serde_json::from_str(&fs::read_to_string(path)?)?;
    assert_eq!(partial["summary"]["scan_limitations"]["incomplete"], true);
    assert_eq!(partial["cards"][0]["site"]["file"], "a.rs");
    assert!(!report.exists());
    Ok(())
}
