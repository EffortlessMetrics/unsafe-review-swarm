//! Exercise real producer/consumer pairs. A narrowed run on an unchanged
//! checkout must never manufacture progress in either comparison direction.

use super::{TempDir, parse_json, run_failure, run_success, run_success_in_dir, stdout_text};
use serde_json::Value;
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::path::Path;

#[path = "baseline_identity.rs"]
mod baseline_identity;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

fn baselined_pair() -> TestResult<TempDir> {
    let temp = TempDir::new("unsafe-review-repo-scope")?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    for name in ["a", "b"] {
        fs::write(
            root.join(format!("src/{name}.rs")),
            format!(
                "pub fn {name}(v: &[u8], i: usize) -> u8 {{\n    unsafe {{ *v.get_unchecked(i) }}\n}}\n"
            ),
        )?;
    }
    init(root)?;
    let full = cli(root, &["repo"], &["--out", "full.json"])?;
    assert_eq!(full["summary"]["inherited_gaps"], 2);
    Ok(temp)
}

fn init(root: &Path) -> TestResult {
    run_success([
        OsString::from("baseline"),
        "init".into(),
        "--root".into(),
        root.into(),
    ])?;
    Ok(())
}

fn cli(root: &Path, command: &[&str], flags: &[&str]) -> TestResult<Value> {
    let mut args: Vec<OsString> = command.iter().map(OsString::from).collect();
    args.extend([
        "--root".into(),
        root.into(),
        "--format".into(),
        "json".into(),
    ]);
    args.extend(flags.iter().map(OsString::from));
    let result = run_success_in_dir(args, root)?;
    if let Some(out) = flags.windows(2).find(|pair| pair[0] == "--out") {
        parse_json(&fs::read_to_string(root.join(out[1]))?)
    } else {
        parse_json(&stdout_text(&result)?)
    }
}

fn compare(before: &Path, after: &Path) -> TestResult<Value> {
    let result = run_success([
        OsString::from("outcome"),
        "--before".into(),
        before.into(),
        "--after".into(),
        after.into(),
        "--format".into(),
        "json".into(),
    ])?;
    parse_json(&stdout_text(&result)?)
}

fn assert_narrowed(root: &Path, report: &str, cause: &str) -> TestResult {
    let full = root.join("full.json");
    let limited = root.join(report);
    let snapshot = parse_json(&fs::read_to_string(&limited)?)?;
    for (before, after) in [(&full, &limited), (&limited, &full)] {
        let outcome = compare(before, after)?;
        assert_eq!(outcome["summary"]["resolved"], 0, "{report}");
        assert_eq!(outcome["summary"]["new"], 0, "{report}");
        assert_eq!(outcome["summary"]["unknown"], 1, "{report}");
        let reason = outcome["cards"]["unknown"][0]["reason"]
            .as_str()
            .unwrap_or_default();
        assert!(
            reason.contains(cause),
            "{report} should explain {cause}: {reason}"
        );
    }
    assert_eq!(snapshot["summary"]["cards"], 1);
    assert_eq!(snapshot["summary"]["resolved_gaps"], 0);
    assert_eq!(snapshot["summary"]["inherited_gaps"], 2);
    Ok(())
}

#[test]
fn filtered_repo_snapshots_cannot_establish_absence() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    for (flag, pattern) in [("--include", "src/a.rs"), ("--exclude", "src/b.rs")] {
        let report = cli(root, &["repo"], &[flag, pattern, "--out", "filtered.json"])?;
        assert_narrowed(root, "filtered.json", "filter")?;
        assert_eq!(report["summary"]["scan_limitations"]["filtered"], true);
    }
    Ok(())
}

#[test]
fn file_limit_binds_only_when_it_omits_files() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    let report = cli(
        root,
        &["repo"],
        &["--max-files", "1", "--out", "limited.json"],
    )?;
    assert_narrowed(root, "limited.json", "--max-files")?;
    assert_eq!(report["summary"]["scan_limitations"]["omitted_files"], 1);
    assert_eq!(report["summary"]["scan_capped"], false);
    let all = cli(root, &["repo"], &["--max-files", "2", "--out", "all.json"])?;
    assert!(all["summary"].get("scan_limitations").is_none());
    let outcome = compare(&root.join("full.json"), &root.join("all.json"))?;
    assert_eq!(outcome["before_id"], outcome["after_id"]);
    Ok(())
}

#[test]
fn card_cap_preserves_unseen_baseline_debt() -> TestResult {
    let temp = baselined_pair()?;
    let report = cli(temp.path(), &["repo"], &["--max-cards", "1"])?;
    assert_eq!(report["summary"]["scan_capped"], true);
    assert_eq!(report["summary"]["resolved_gaps"], 0);
    assert_eq!(report["summary"]["inherited_gaps"], 2);
    Ok(())
}

#[test]
fn parse_recovery_keeps_findings_but_cannot_confirm_removal() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    fs::write(root.join("src/b.rs"), "pub fn b( {\n")?;
    let report = cli(root, &["repo"], &["--out", "recovered.json"])?;
    assert_narrowed(root, "recovered.json", "parse")?;
    assert_eq!(
        report["summary"]["scan_limitations"]["parse_error_files"],
        1
    );
    Ok(())
}

#[test]
fn retained_partial_cannot_confirm_absence_without_a_sidecar() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    fs::write(root.join("src/b.rs"), [0xff])?;
    run_failure([
        OsString::from("repo"),
        "--root".into(),
        root.into(),
        "--out".into(),
        root.join("failed.json").into(),
        "--format".into(),
        "json".into(),
    ])?;
    assert_narrowed(root, "failed.json.partial", "partial")?;
    Ok(())
}

#[test]
fn supplied_empty_or_non_rust_diff_preserves_debt_in_summary_and_ledger() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    for diff in [
        "",
        "--- a/README.md\n+++ b/README.md\n@@ -0,0 +1 @@\n+new\n",
    ] {
        fs::write(root.join("change.diff"), diff)?;
        let report = cli(root, &["check"], &["--diff", "change.diff"])?;
        assert_eq!(report["summary"]["cards"], 0);
        assert_eq!(report["summary"]["resolved_gaps"], 0);
        assert_eq!(report["summary"]["inherited_gaps"], 2);
        let policy = cli(root, &["policy", "report"], &["--diff", "change.diff"])?;
        assert_eq!(policy["summary"]["resolved_baseline"], 0);
        assert_eq!(policy["summary"]["inherited_gaps"], 2);
        assert_eq!(policy["resolved_baseline"], serde_json::json!([]));
        assert_eq!(policy["unmatched_baseline"], serde_json::json!([]));
    }
    Ok(())
}

#[test]
fn complete_repo_can_still_confirm_real_removal() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    fs::remove_file(root.join("src/b.rs"))?;
    let report = cli(root, &["repo"], &["--out", "removed.json"])?;
    assert_eq!(report["summary"]["resolved_gaps"], 1);
    assert_eq!(report["summary"]["inherited_gaps"], 1);
    let outcome = compare(&root.join("full.json"), &root.join("removed.json"))?;
    assert_eq!(outcome["summary"]["resolved"], 1);
    assert_eq!(outcome["summary"]["unknown"], 0);
    Ok(())
}

#[test]
fn parse_errors_hold_baseline_refresh_for_review() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    fs::write(root.join("src/b.rs"), "pub fn b( {\n")?;
    let report = cli(root, &["baseline", "status"], &[])?;
    assert!(
        report["card_scan_error"]
            .as_str()
            .is_some_and(|s| s.contains("parse"))
    );
    run_success_in_dir(
        [
            OsString::from("baseline"),
            "refresh".into(),
            "--root".into(),
            root.into(),
            "--dry-run".into(),
            "--out".into(),
            "plan".into(),
        ],
        root,
    )?;
    let plan = parse_json(&fs::read_to_string(
        root.join("plan/baseline-refresh-plan.json"),
    )?)?;
    assert_eq!(plan["summary"]["mark_resolved"], 0);
    assert_eq!(plan["summary"]["conflict"], 1);
    Ok(())
}

#[test]
fn sdk_default_scans_without_an_explicit_diff() -> TestResult {
    use unsafe_review_core::{AnalyzeInput, DiffSource, analyze};
    let temp = baselined_pair()?;
    let mut input = AnalyzeInput {
        root: temp.path().to_path_buf(),
        ..AnalyzeInput::default()
    };
    let complete = analyze(input.clone())?;
    assert_eq!(complete.cards.len(), 2);
    input.diff = DiffSource::Text(String::new());
    let quiet = analyze(input)?;
    assert!(quiet.cards.is_empty());
    assert_eq!(quiet.summary.resolved_gaps, 0);
    Ok(())
}

#[test]
fn mixed_removal_in_a_single_file_only_resolves_the_missing_site() -> TestResult {
    let temp = TempDir::new("unsafe-review-two-hunks")?;
    let root = temp.path();
    let source = root.join("lib.rs");
    let original =
        "pub fn first(v: &[u8], i: usize) -> u8 {\n    unsafe { *v.get_unchecked(i) }\n}\n";
    let gap = "\n".repeat(10);
    let untouched = original.replace("first", "second");
    fs::write(&source, format!("{original}{gap}{untouched}"))?;
    init(root)?;
    let full = cli(root, &["repo"], &[])?;
    let repaired = original.replace("unsafe { *v.get_unchecked(i) }", "v[i]");
    fs::write(&source, format!("{repaired}{gap}{untouched}"))?;
    fs::write(
        root.join("change.diff"),
        "--- a/lib.rs\n+++ b/lib.rs\n@@ -2 +2 @@\n-    unsafe { *v.get_unchecked(i) }\n+    v[i]\n",
    )?;
    let flags = &["--diff", "change.diff"];
    let check = cli(root, &["check"], flags)?;
    assert_eq!(check["summary"]["cards"], 0);
    assert_eq!(check["summary"]["resolved_gaps"], 1);
    assert_eq!(check["summary"]["inherited_gaps"], 1);
    let policy = cli(root, &["policy", "report"], flags)?;
    assert_eq!(policy["summary"]["resolved_baseline"], 1);
    assert_eq!(
        policy["resolved_baseline"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(
        policy["resolved_baseline"][0]["card_id"],
        full["cards"][0]["id"]
    );
    Ok(())
}

#[test]
fn diff_resolution_requires_an_unambiguous_package_and_file() -> TestResult {
    // A file marker can also occur inside a longer path or in an owner.
    // A path with the same slug leaves both baseline entries ambiguous.
    for (other, expected_resolved) in [
        ("nested/src/lib.rs", 1),
        ("crate.rs", 1),
        ("src/lib.rs.rs", 1),
        ("src-lib.rs", 0),
    ] {
        let temp = TempDir::new("unsafe-review-file-markers")?;
        let root = temp.path();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\n",
        )?;
        for (path, name) in [("src/lib.rs", "first"), (other, "read_src_lib_rs")] {
            let file = root.join(path);
            fs::create_dir_all(file.parent().ok_or("expected a parent")?)?;
            fs::write(
                file,
                format!(
                    "pub fn {name}(v: &[u8], i: usize) -> u8 {{\n    unsafe {{ *v.get_unchecked(i) }}\n}}\n"
                ),
            )?;
        }
        init(root)?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn first(v: &[u8], i: usize) -> u8 {\n    v[i]\n}\n",
        )?;
        fs::write(
            root.join("change.diff"),
            "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -2 +2 @@\n-    unsafe { *v.get_unchecked(i) }\n+    v[i]\n",
        )?;
        let report = cli(root, &["policy", "report"], &["--diff", "change.diff"])?;
        assert_eq!(
            report["summary"]["resolved_baseline"], expected_resolved,
            "{other}"
        );
        assert_eq!(
            report["summary"]["inherited_gaps"],
            2 - expected_resolved,
            "{other}"
        );
        if expected_resolved == 1 {
            assert!(
                report["resolved_baseline"][0]["card_id"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("UR-sample-src-lib-rs-first-"))
            );
        }
    }
    Ok(())
}

#[test]
fn diff_cannot_resolve_a_different_packages_debt() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"different-package\"\nversion = \"0.1.0\"\n",
    )?;
    fs::write(root.join("src/a.rs"), "pub fn a() {}\n")?;
    fs::write(
        root.join("change.diff"),
        "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+pub fn a() {}\n",
    )?;
    let report = cli(root, &["check"], &["--diff", "change.diff"])?;
    assert_eq!(report["summary"]["resolved_gaps"], 0);
    assert_eq!(report["summary"]["inherited_gaps"], 2);
    Ok(())
}

#[test]
fn empty_and_capped_reports_disclose_their_scope_across_formats() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    for (flag, value, notice) in [
        ("--include", "nothing.rs", "explicit file filters"),
        ("--max-cards", "1", "--max-cards 1"),
    ] {
        for format in [
            "human",
            "markdown",
            "pr-summary",
            "github-summary",
            "witness-plan",
            "comment-plan",
            "lsp",
            "sarif",
        ] {
            let output = run_success_in_dir(
                [
                    OsString::from("repo"),
                    "--root".into(),
                    root.into(),
                    "--format".into(),
                    format.into(),
                    flag.into(),
                    value.into(),
                ],
                root,
            )?;
            let text = stdout_text(&output)?;
            let warning = match format {
                "comment-plan" => parse_json(&text)?["scan_notice"].clone(),
                "sarif" => parse_json(&text)?["runs"][0]["properties"]["scanNotice"].clone(),
                "lsp" => parse_json(&text)?["status"]["message"].clone(),
                _ => Value::String(text),
            };
            assert!(
                warning.as_str().is_some_and(|s| s.contains(notice)),
                "{format} must disclose {notice}"
            );
        }
    }
    Ok(())
}

#[test]
fn file_limits_follow_the_report_into_status_gate_and_latency_receipts() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    let report = cli(
        root,
        &["repo"],
        &[
            "--max-files",
            "1",
            "--out",
            "limited.json",
            "--latency-out",
            "latency.json",
        ],
    )?;
    let limits = &report["summary"]["scan_limitations"];
    let read =
        |name: &str| -> TestResult<Value> { parse_json(&fs::read_to_string(root.join(name))?) };
    let status = read("limited.json.status.json")?;
    assert_eq!(limits["omitted_files"], 1);
    assert_eq!(status["scan_limitations"], *limits);
    assert!(
        status["operator"]["scope_note"]
            .as_str()
            .is_some_and(|s| s.contains("--max-files"))
    );
    assert_eq!(
        read("unsafe-review-gate.json")?["scan_limitations"],
        *limits
    );
    assert_eq!(
        read("latency.json")?["outcome"]["scan_limitations"],
        *limits
    );
    Ok(())
}

#[test]
fn first_pr_does_not_recommend_cap_retries_for_parse_errors() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    fs::write(root.join("src/b.rs"), "pub fn broken( {\n")?;
    fs::write(
        root.join("change.diff"),
        "--- a/src/b.rs\n+++ b/src/b.rs\n@@ -0,0 +1 @@\n+pub fn broken( {\n",
    )?;
    for command in ["first-pr", "pr"] {
        let output = run_success_in_dir(
            [
                OsString::from(command),
                "--root".into(),
                root.into(),
                "--diff".into(),
                "change.diff".into(),
                "--out-dir".into(),
                command.into(),
            ],
            root,
        )?;
        let text = stdout_text(&output)?;
        assert!(text.contains("parse errors"), "{command}");
        assert!(text.contains("scan status: partial"), "{command}");
        assert!(!text.contains("Retry without cap"), "{command}");
    }
    Ok(())
}

#[test]
fn js_boundary_context_lines_do_not_create_new_debt() -> TestResult {
    for (signals, family) in [
        (
            "let buf = StringOrBuffer::from_js(js);\nzstd_read(buf.as_ptr(), buf.len());",
            "stable_byte_source_native_ffi_read",
        ),
        (
            "let shared = js.is_shared();\nlet data = shared.byte_slice();",
            "stable_byte_source_sab_race",
        ),
        (
            "let buf = js.as_array_buffer(global)?;\nlet idx = offset.coerce_to_int64(global)?;\nlet data = buf.as_ptr();",
            "stable_byte_source_getter_reentry",
        ),
        (
            "let buf = ArrayBuffer::as_array_buffer(global, js)?;\nlet bytes = buf.byte_slice();\nlet idx = options.get(global, \"offset\")?;\nlet data = bytes[idx as usize];",
            "stable_byte_source_getter_reentry",
        ),
        (
            "let offset = usize::try_from(arguments[0].to_int32()).expect(\"offset\");",
            "panic_from_safe_js",
        ),
        (
            "let raw = arguments[0].to_int32();\nlet size = usize::try_from(raw).unwrap();",
            "panic_from_safe_js",
        ),
    ] {
        let temp = TempDir::new("js-boundary-scope")?;
        let root = temp.path();
        let code = format!(
            "pub fn bridge(js: JSValue, arguments: &[JSValue]) {{\n{signals}\n// nearby edit\n}}\n"
        );
        fs::write(root.join("lib.rs"), &code)?;
        let end = signals.lines().count() + 2;
        for line in 2..=end {
            let source_line = code.lines().nth(line - 1).ok_or("missing line")?;
            fs::write(
                root.join("change.diff"),
                format!(
                    "--- a/lib.rs\n+++ b/lib.rs\n@@ -{line} +{line} @@\n-// previous\n+{source_line}\n"
                ),
            )?;
            let report = cli(root, &["check"], &["--diff", "change.diff"])?;
            assert_eq!(report["summary"]["cards"], 1, "{family} line {line}");
            assert_eq!(report["cards"][0]["operation_family"], family);
            assert_eq!(
                report["summary"]["new_gaps"],
                usize::from(line < end),
                "{family} line {line}"
            );
        }
    }
    Ok(())
}
