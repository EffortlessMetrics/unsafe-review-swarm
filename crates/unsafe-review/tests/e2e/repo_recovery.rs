use super::{TempDir, parse_json, run_failure};
use serde_json::Value;
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::path::Path;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn failed_scan(root: &Path, name: &str) -> TestResult<String> {
    let output = run_failure([
        OsString::from("repo"),
        "--root".into(),
        root.into(),
        "--format".into(),
        "json".into(),
        "--out".into(),
        root.join(name).into(),
    ])?;
    Ok(String::from_utf8(output.stderr)?)
}

fn failure_status(root: &Path) -> TestResult<Value> {
    let status = parse_json(&fs::read_to_string(root.join("report.json.status.json"))?)?;
    assert_eq!(status["phase"], "failed");
    assert_eq!(status["completed"], false);
    assert_eq!(status["operator"]["downstream_consumable"], false);
    assert!(status["output_bytes"].is_null());
    Ok(status)
}

#[test]
fn repo_does_not_claim_a_previous_run_when_the_first_file_fails() -> TestResult {
    let temp = TempDir::new("repo-stale-checkpoint")?;
    let root = temp.path();
    let previous = root.join("report.json.partial");
    fs::write(&previous, "previous run")?;
    fs::write(root.join("a.rs"), [0xff])?;
    let stderr = failed_scan(root, "report.json")?;
    let status = failure_status(root)?;
    assert_eq!(status["files_scanned"], 0);
    assert!(status["partial_path"].is_null());
    assert_eq!(status["operator"]["partial_report_available"], false);
    assert!(!stderr.contains("partial repo report kept"));
    assert_eq!(fs::read_to_string(previous)?, "previous run");
    Ok(())
}

#[test]
fn repo_replaces_old_partial_only_with_a_fresh_completed_file() -> TestResult {
    let temp = TempDir::new("repo-new-checkpoint")?;
    let root = temp.path();
    let previous = root.join("report.json.partial");
    fs::write(&previous, "previous run")?;
    fs::write(
        root.join("a.rs"),
        "pub fn read(p: *const u8) -> u8 { unsafe { *p } }\n",
    )?;
    fs::write(root.join("b.rs"), [0xff])?;
    failed_scan(root, "report.json")?;
    let status = failure_status(root)?;
    assert_eq!(status["operator"]["partial_report_available"], true);
    let fresh = parse_json(&fs::read_to_string(previous)?)?;
    assert_eq!(fresh["summary"]["scan_limitations"]["incomplete"], true);
    assert_eq!(fresh["summary"]["cards"], status["cards_found"]);
    assert_eq!(fresh["cards"][0]["site"]["file"], "a.rs");
    Ok(())
}

#[test]
fn repo_never_advertises_a_directory_as_a_partial() -> TestResult {
    let temp = TempDir::new("repo-blocked-checkpoint")?;
    let root = temp.path();
    fs::create_dir(root.join("report.json.partial"))?;
    fs::write(root.join("a.rs"), "fn quiet() {}\n")?;
    let stderr = failed_scan(root, "report.json")?;
    let status = failure_status(root)?;
    assert!(status["partial_path"].is_null());
    assert_eq!(status["operator"]["partial_report_available"], false);
    assert!(!stderr.contains("partial repo report kept"));
    assert!(root.join("report.json.partial").is_dir());
    Ok(())
}

#[test]
fn repo_rejects_report_collision_with_gate_before_writing() -> TestResult {
    let temp = TempDir::new("repo-gate-collision")?;
    let root = temp.path();
    let name = "unsafe-review-gate.json";
    fs::write(root.join(name), "existing artifact")?;
    let stderr = failed_scan(root, name)?;
    assert!(
        stderr.contains("--out") && stderr.contains("gate"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(root.join(name))?, "existing artifact");
    assert!(!root.join("unsafe-review-gate.json.status.json").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn repo_publishing_does_not_follow_old_artifact_symlinks() -> TestResult {
    use std::os::unix::fs::symlink;
    let temp = TempDir::new("repo-stale-links")?;
    let root = temp.path();
    fs::write(root.join("lib.rs"), "fn quiet() {}\n")?;
    let unrelated = root.join("other.txt");
    fs::write(&unrelated, "unrelated")?;
    for name in [
        "report.json.partial",
        "report.json.status.json",
        "unsafe-review-gate.json",
    ] {
        symlink(&unrelated, root.join(name))?;
    }
    super::run_success([
        OsString::from("repo"),
        "--root".into(),
        root.into(),
        "--format".into(),
        "json".into(),
        "--out".into(),
        root.join("report.json").into(),
    ])?;
    assert_eq!(fs::read_to_string(unrelated)?, "unrelated");
    assert!(!root.join("report.json.partial").exists());
    for name in [
        "report.json",
        "report.json.status.json",
        "unsafe-review-gate.json",
    ] {
        let path = root.join(name);
        assert!(!path.is_symlink());
        parse_json(&fs::read_to_string(path)?)?;
    }
    Ok(())
}

#[test]
fn repo_recovery_after_mixed_directories_preserves_order_and_counts() -> TestResult {
    let temp = TempDir::new("repo-mixed-checkpoint")?;
    let root = temp.path();
    for dir in ["src", "tests", "benches"] {
        fs::create_dir(root.join(dir))?;
        fs::write(
            root.join(dir).join("sample.rs"),
            "pub fn peek(v: &[u8], i: usize) -> u8 {\n    unsafe { *v.get_unchecked(i) }\n}\n",
        )?;
    }
    fs::write(root.join("src/empty.rs"), "")?;
    fs::write(root.join("later.rs"), [0xff])?;
    failed_scan(root, "report.json")?;
    let status = failure_status(root)?;
    let partial = parse_json(&fs::read_to_string(root.join("report.json.partial"))?)?;
    assert_eq!(status["files_scanned"], 4);
    assert_eq!(status["cards_found"], 3);
    assert_eq!(partial["summary"]["cards"], 3);
    assert_eq!(partial["cards"][0]["site"]["file"], "benches/sample.rs");
    assert_eq!(partial["cards"][1]["site"]["file"], "src/sample.rs");
    assert_eq!(partial["cards"][2]["site"]["file"], "tests/sample.rs");
    Ok(())
}

#[test]
fn repo_failed_promotion_does_not_expand_a_capped_report() -> TestResult {
    let temp = TempDir::new("repo-capped-checkpoint")?;
    let root = temp.path();
    let out = root.join("report.json");
    fs::create_dir(&out)?;
    for name in ["a.rs", "b.rs"] {
        fs::write(
            root.join(name),
            "pub fn peek(v: &[u8], i: usize) -> u8 {\n    unsafe { *v.get_unchecked(i) }\n}\n",
        )?;
    }
    run_failure([
        OsString::from("repo"),
        "--root".into(),
        root.into(),
        "--format".into(),
        "json".into(),
        "--out".into(),
        out.into(),
        "--max-cards".into(),
        "1".into(),
    ])?;
    let status = failure_status(root)?;
    let partial = parse_json(&fs::read_to_string(root.join("report.json.partial"))?)?;
    assert_eq!(status["cards_found"], 1);
    assert_eq!(partial["summary"]["cards"], 1);
    assert_eq!(partial["summary"]["unsafe_sites"], 2);
    assert_eq!(partial["summary"]["scan_capped"], true);
    assert_eq!(partial["summary"]["scan_limitations"]["incomplete"], true);
    Ok(())
}

fn assert_latency_alias_rejected(root: &Path, output: &Path, latency: &Path) -> TestResult {
    let result = run_failure([
        OsString::from("repo"),
        "--root".into(),
        root.into(),
        "--out".into(),
        output.into(),
        "--latency-out".into(),
        latency.into(),
    ])?;
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8(result.stderr)?.contains("--latency-out"));
    assert!(!output.with_file_name("unsafe-review-gate.json").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn repo_rejects_latency_aliases_before_creating_report_or_sidecar() -> TestResult {
    use std::os::unix::fs::symlink;
    let temp = TempDir::new("repo-latency-alias")?;
    let root = temp.path();
    let dir = root.join("out");
    let output = dir.join("new/report.json");
    fs::create_dir(&dir)?;
    symlink(&dir, root.join("alias"))?;
    for filename in [
        "report.json",
        "report.json.status.json",
        "report.json.partial",
        "unsafe-review-gate.json",
    ] {
        let latency = root.join("alias/new").join(filename);
        assert_latency_alias_rejected(root, &output, &latency)?;
        assert!(!dir.join("new").exists());
    }
    let dangling = root.join("latency.json");
    symlink(&output, &dangling)?;
    assert_latency_alias_rejected(root, &output, &dangling)?;
    assert!(dangling.is_symlink());
    assert!(!output.exists());
    Ok(())
}

#[test]
fn repo_rejects_latency_hard_links_before_changing_either_file() -> TestResult {
    let temp = TempDir::new("repo-latency-hard-link")?;
    let root = temp.path();
    let output = root.join("report.json");
    let latency = root.join("receipt.json");
    fs::write(&output, "previous run")?;
    fs::hard_link(&output, &latency)?;
    assert_latency_alias_rejected(root, &output, &latency)?;
    assert_eq!(fs::read_to_string(output)?, "previous run");
    assert_eq!(fs::read_to_string(latency)?, "previous run");
    Ok(())
}

#[cfg(unix)]
#[test]
fn repo_replacements_never_broaden_existing_unix_permissions() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let temp = TempDir::new("repo-restricted")?;
    let root = temp.path();
    let names = [
        "report.json",
        "report.json.status.json",
        "unsafe-review-gate.json",
    ];
    for name in names {
        let path = root.join(name);
        fs::write(&path, "previous")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o400))?;
    }
    fs::write(root.join("lib.rs"), "fn quiet() {}\n")?;
    super::run_success([
        OsString::from("repo"),
        "--root".into(),
        root.into(),
        "--format".into(),
        "json".into(),
        "--out".into(),
        root.join(names[0]).into(),
    ])?;
    for name in names {
        let path = root.join(name);
        assert_eq!(
            fs::metadata(&path)?.permissions().mode() & 0o777,
            0o400,
            "{name}"
        );
        parse_json(&fs::read_to_string(path)?)?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn latency_and_check_writes_replace_links_without_truncating_the_target() -> TestResult {
    use std::os::unix::fs::symlink;
    for command in ["repo", "check"] {
        for hard_link in [true, false] {
            let temp = TempDir::new("report-stale-links")?;
            let root = temp.path();
            let source = root.join("lib.rs");
            let text = "pub fn read(p: *const u8) -> u8 { unsafe { *p } }\n";
            fs::write(&source, text)?;
            let report = root.join("cards.json");
            let receipt = root.join("latency.json");
            for (link, target) in [
                (&receipt, source.clone()),
                (&report, root.join("other.txt")),
            ] {
                fs::write(&target, text)?;
                if hard_link {
                    fs::hard_link(target, link)?;
                } else {
                    symlink(target, link)?;
                }
            }
            super::run_success([
                OsString::from(command),
                "--root".into(),
                root.into(),
                "--format".into(),
                "json".into(),
                "--out".into(),
                report.clone().into(),
                "--latency-out".into(),
                receipt.clone().into(),
            ])?;
            assert_eq!(fs::read_to_string(&source)?, text);
            assert_eq!(fs::read_to_string(root.join("other.txt"))?, text);
            assert!(!report.is_symlink() && !receipt.is_symlink());
            assert_eq!(
                parse_json(&fs::read_to_string(&receipt)?)?["command"],
                command
            );
            assert_eq!(
                parse_json(&fs::read_to_string(&report)?)?["summary"]["cards"],
                1
            );
        }
    }
    Ok(())
}

#[test]
fn latency_write_failure_leaves_no_staging_file() -> TestResult {
    let temp = TempDir::new("latency-rename-failed")?;
    let root = temp.path();
    fs::write(root.join("lib.rs"), "fn quiet() {}\n")?;
    let latency = root.join("latency.json");
    fs::create_dir(&latency)?;
    let result = run_failure([
        OsString::from("repo"),
        "--root".into(),
        root.into(),
        "--latency-out".into(),
        latency.clone().into(),
    ])?;
    assert!(String::from_utf8(result.stderr)?.contains("latency.json"));
    assert!(latency.is_dir());
    assert_eq!(fs::read_dir(root)?.count(), 2);
    Ok(())
}
