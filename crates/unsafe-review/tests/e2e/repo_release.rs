//! Release-only behavior. Use a real scan workload for Unix interruption
//! checks. The optimized binary must never depend on debug synchronization.

use super::{TempDir, fixture_root, parse_json};
use std::error::Error;
use std::fs;
use std::process::Command;

#[test]
fn optimized_cli_ignores_debug_exit_pause_and_clock_controls() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("repo-release-hooks")?;
    let report = dir.path().join("report.json");
    let ready = dir.path().join("ready");
    let output = Command::new(env!("CARGO_BIN_EXE_unsafe-review"))
        .args(["repo", "--root"])
        .arg(fixture_root("raw_pointer_alignment"))
        .args(["--timeout-seconds", "30", "--format", "json", "--out"])
        .arg(&report)
        .env("UNSAFE_REVIEW_INTERNAL_REPO_STUB_TEST_EXIT", "1")
        .env("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_PAUSE_MS", "1")
        .env("UNSAFE_REVIEW_INTERNAL_REPO_SIGNAL_TEST_READY_FILE", &ready)
        .env("UNSAFE_REVIEW_INTERNAL_REPO_TEST_ADVANCE_MS", "40000")
        .output()?;
    assert!(output.status.success(), "{output:?}");
    assert!(!ready.exists());
    let rendered = parse_json(&fs::read_to_string(report)?)?;
    assert_eq!(rendered["summary"]["cards"], 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn optimized_cli_keeps_real_timeout_and_signal_checkpoints() -> Result<(), Box<dyn Error>> {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let temp = TempDir::new("repo-release-interrupts")?;
    let root = temp.path();
    fs::write(
        root.join("a.rs"),
        "pub fn f(p: *const u8) -> u8 { unsafe { *p } }\n",
    )?;
    // Give the parent time to observe a completed file and deliver a real
    // signal. Share one source on disk. The scanner visits each distinct
    // path independently. Nothing from the scanned tree is compiled.
    let source: String = (0..4_000)
        .map(|i| format!("pub fn value_{i}(x: usize) -> usize {{ x + 1 }}\n"))
        .collect();
    let template = root.join("template.txt");
    fs::write(&template, source)?;
    for i in 0..128 {
        fs::hard_link(&template, root.join(format!("z{i}.rs")))?;
    }

    for (trigger, code) in [("SIGTERM", 143), ("SIGINT", 130), ("timeout", 2)] {
        let report = root.join(format!("{trigger}.json"));
        let status = root.join(format!("{trigger}.json.status.json"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_unsafe-review"));
        command
            .args(["repo", "--root"])
            .arg(root)
            .args(["--format", "json", "--out"])
            .arg(&report)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if trigger == "timeout" {
            command.args(["--timeout-seconds", "1"]);
        }
        let mut child = command.spawn()?;
        if trigger != "timeout" {
            let started = Instant::now();
            loop {
                if child.try_wait()?.is_some() || started.elapsed() > Duration::from_secs(30) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("no live checkpoint for {trigger}").into());
                }
                if let Ok(text) = fs::read_to_string(&status)
                    && parse_json(&text)?["files_scanned"]
                        .as_u64()
                        .is_some_and(|n| n > 0)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let sent = Command::new("kill")
                .arg(if trigger == "SIGINT" { "-INT" } else { "-TERM" })
                .arg(child.id().to_string())
                .status()?;
            assert!(sent.success());
        }
        let output = child.wait_with_output()?;
        assert_eq!(output.status.code(), Some(code), "{trigger}: {output:?}");
        assert!(output.stdout.is_empty());
        assert!(!report.exists());
        let stopped = parse_json(&fs::read_to_string(status)?)?;
        if trigger == "timeout" {
            assert_eq!(stopped["phase"], "failed");
            assert_eq!(stopped["stop_reason"], "timeout");
            assert!(stopped["signal"].is_null());
        } else {
            assert_eq!(stopped["phase"], "terminated");
            assert_eq!(stopped["signal"], trigger);
            assert_eq!(stopped["stop_reason"], "terminated");
        }
        assert_eq!(stopped["completed"], false);
        assert_eq!(stopped["partial"], true);
        assert_eq!(stopped["operator"]["downstream_consumable"], false);
        assert!(stopped["file_timings"].is_null() && stopped["output_bytes"].is_null());
        let path = stopped["partial_path"]
            .as_str()
            .ok_or("missing checkpoint")?;
        let snapshot = parse_json(&fs::read_to_string(path)?)?;
        assert_eq!(snapshot["summary"]["cards"], 1);
        assert_eq!(snapshot["summary"]["scan_limitations"]["incomplete"], true);
        assert_eq!(snapshot["cards"][0]["site"]["file"], "a.rs");
    }
    Ok(())
}
