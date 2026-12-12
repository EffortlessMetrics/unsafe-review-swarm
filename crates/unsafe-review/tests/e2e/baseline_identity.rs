//! Baseline authoring, source attribution and comparisons across scan scopes.

use super::*;

const READ: &str = "pub fn read(p: *const u8) -> u8 { unsafe { *p } }\n";

fn write_manifest(root: &Path, name: &str) -> TestResult {
    fs::write(
        root.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
    )?;
    Ok(())
}

#[test]
fn matching_file_slugs_cannot_transfer_baseline_debt_to_a_new_path() -> TestResult {
    for (old, new) in [("src/lib.rs", "src-lib.rs"), ("src-lib.rs", "src/lib.rs")] {
        let temp = TempDir::new("counted-file-identity")?;
        let root = temp.path();
        fs::create_dir(root.join("src"))?;
        write_manifest(root, "sample")?;
        fs::write(root.join(old), READ)?;
        init(root)?;
        fs::write(root.join(new), READ)?;
        fs::write(
            root.join("change.diff"),
            format!("--- /dev/null\n+++ b/{new}\n@@ -0,0 +1 @@\n+{READ}"),
        )?;
        let full = cli(root, &["repo"], &[])?;
        let added = full["cards"]
            .as_array()
            .ok_or("missing cards")?
            .iter()
            .find(|c| c["site"]["file"] == new)
            .ok_or("missing new site")?;
        assert_eq!(added["class"], "contract_missing", "{new}");
        assert_eq!(full["summary"]["new_gaps"], 1);
        for report in [
            cli(root, &["check"], &["--diff", "change.diff"])?,
            cli(root, &["repo"], &["--include", new])?,
        ] {
            assert_eq!(report["summary"]["new_gaps"], 1, "{old} -> {new}");
            assert_eq!(report["cards"][0]["class"], "contract_missing");
            assert_eq!(report["cards"][0]["id"], added["id"]);
            assert_eq!(report["summary"]["resolved_gaps"], 0);
        }
    }
    Ok(())
}

#[test]
fn package_prefix_cannot_move_old_debt_to_a_new_file() -> TestResult {
    let temp = TempDir::new("counted-package-identity")?;
    let root = temp.path();
    write_manifest(root, "sample-src")?;
    fs::write(root.join("lib.rs"), READ)?;
    init(root)?;
    write_manifest(root, "sample")?;
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), "fn quiet() {}\n")?;
    fs::write(
        root.join("change.diff"),
        "--- /dev/null\n+++ b/src/lib.rs\n@@ -0,0 +1 @@\n+fn quiet() {}\n",
    )?;
    let report = cli(root, &["check"], &["--diff", "change.diff"])?;
    assert_eq!(report["summary"]["resolved_gaps"], 0);
    assert_eq!(report["summary"]["inherited_gaps"], 1);
    fs::write(root.join("src/lib.rs"), READ)?;
    let report = cli(root, &["repo"], &["--include", "src/lib.rs"])?;
    assert_eq!(report["summary"]["new_gaps"], 1);
    Ok(())
}

#[test]
fn ignore_rules_cannot_resolve_debt_for_files_still_on_disk() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    fs::write(root.join(".gitignore"), "src/b.rs\n")?;
    let ignored = cli(root, &["repo"], &["--out", "ignored.json"])?;
    assert_eq!(ignored["summary"]["cards"], 1);
    assert_eq!(ignored["summary"]["resolved_gaps"], 0);
    assert_eq!(ignored["summary"]["inherited_gaps"], 2);
    let unfiltered = cli(
        root,
        &["repo"],
        &["--no-respect-gitignore", "--out", "visible.json"],
    )?;
    assert_eq!(unfiltered["summary"]["cards"], 2);
    for before in ["full.json", "visible.json"] {
        let outcome = compare(&root.join(before), &root.join("ignored.json"))?;
        assert_eq!(outcome["summary"]["resolved"], 0);
        assert_eq!(outcome["summary"]["unknown"], 1);
    }
    Ok(())
}

#[test]
fn changing_test_discovery_alone_is_not_an_evidence_change() -> TestResult {
    let temp = TempDir::new("filtered-test-evidence")?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    fs::create_dir(root.join("tests"))?;
    fs::write(root.join("src/lib.rs"), READ)?;
    fs::write(
        root.join("tests/calls.rs"),
        "#[test] fn exercise() { let _ = read(&1); }\n",
    )?;
    init(root)?;
    let full = cli(root, &["repo"], &["--out", "full.json"])?;
    assert_eq!(
        full["cards"][0]["related_tests"].as_array().map(Vec::len),
        Some(1)
    );
    for flags in [["--include", "src/**"], ["--max-files", "1"]] {
        let limited = cli(
            root,
            &["repo"],
            &[flags[0], flags[1], "--out", "limited.json"],
        )?;
        assert_eq!(limited["cards"][0]["related_tests"], serde_json::json!([]));
        assert_eq!(limited["summary"]["worsened_gaps"], 0);
        for (before, after) in [("limited.json", "full.json"), ("full.json", "limited.json")] {
            let outcome = compare(&root.join(before), &root.join(after))?;
            assert_eq!(outcome["summary"]["unknown"], 1);
            assert_eq!(outcome["summary"]["improved"], 0);
            assert_eq!(outcome["summary"]["regressed"], 0);
        }
    }
    Ok(())
}

#[test]
fn duplicated_subject_outside_a_diff_cannot_resolve_a_shifted_counter() -> TestResult {
    let temp = TempDir::new("counted-occurrences")?;
    let root = temp.path();
    let gap = "\n".repeat(10);
    let site = "    let _ = unsafe { *p };\n";
    let original = format!("pub fn read(p: *const u8) {{\n{site}{gap}{site}}}\n");
    fs::write(root.join("lib.rs"), &original)?;
    init(root)?;
    fs::write(
        root.join("lib.rs"),
        original.replacen(site, "    let _ = ();\n", 1),
    )?;
    fs::write(
        root.join("change.diff"),
        format!("--- a/lib.rs\n+++ b/lib.rs\n@@ -2 +2 @@\n-{site}+    let _ = ();\n"),
    )?;
    let report = cli(root, &["check"], &["--diff", "change.diff"])?;
    assert_eq!(report["summary"]["cards"], 0);
    assert_eq!(report["summary"]["resolved_gaps"], 0);
    assert_eq!(report["summary"]["inherited_gaps"], 2);
    let full = cli(root, &["repo"], &[])?;
    assert_eq!(full["summary"]["resolved_gaps"], 1);
    Ok(())
}

#[test]
fn baseline_reinit_preserves_previous_coverage_and_quoted_metadata() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    let ledger = root.join("policy/unsafe-review-baseline.toml");
    let snapshot = root.join("policy/unsafe-review-baseline-snapshot.toml");
    let before = fs::read(&snapshot)?;
    init(root)?;
    assert_eq!(fs::read(&snapshot)?, before);
    let cards = cli(root, &["repo"], &[])?;
    let id = cards["cards"][0]["id"].as_str().ok_or("missing id")?;
    let reason = "See \"triage\".\nUse C:\\docs\\status\tlater";
    run_success([
        OsString::from("baseline"),
        "add".into(),
        "--root".into(),
        root.into(),
        "--card-id".into(),
        id.into(),
        "--owner".into(),
        "team".into(),
        "--reason".into(),
        reason.into(),
        "--evidence".into(),
        "test".into(),
    ])?;
    init(root)?;
    assert_eq!(fs::read(&snapshot)?, before);
    assert!(
        fs::read_to_string(ledger)?.contains(r#"See \"triage\".\nUse C:\\docs\\status\tlater"#)
    );
    Ok(())
}

#[test]
fn invalid_custom_baseline_never_gets_replaced_by_an_empty_or_new_ledger() -> TestResult {
    let temp = TempDir::new("baseline-custom")?;
    let root = temp.path();
    fs::write(root.join("lib.rs"), READ)?;
    let ledger = root.join("custom.toml");
    for original in ["invalid toml\n", "entries = false\n", "status = 8\n"] {
        fs::write(&ledger, original)?;
        run_failure([
            OsString::from("baseline"),
            "init".into(),
            "--root".into(),
            root.into(),
            "--out".into(),
            ledger.clone().into(),
        ])?;
        assert_eq!(fs::read_to_string(&ledger)?, original);
        assert!(!root.join("custom-snapshot.toml").exists());
    }
    Ok(())
}

#[test]
fn legacy_counted_ids_with_ambiguous_files_do_not_suppress_new_findings() -> TestResult {
    let temp = TempDir::new("legacy-source-collision")?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    write_manifest(root, "sample")?;
    fs::write(root.join("src/lib.rs"), READ)?;
    init(root)?;
    let ledger = root.join("policy/unsafe-review-baseline.toml");
    let legacy = fs::read_to_string(&ledger)?
        .lines()
        .filter(|line| !line.starts_with("source_"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&ledger, &legacy)?;
    let report = cli(root, &["repo"], &[])?;
    assert_eq!(report["summary"]["new_gaps"], 0);
    fs::write(root.join("src-lib.rs"), READ)?;
    for flags in [&["--include", "src-lib.rs"][..], &["--max-files", "1"]] {
        let report = cli(root, &["repo"], flags)?;
        assert_eq!(report["summary"]["new_gaps"], 1);
        assert_eq!(report["summary"]["resolved_gaps"], 0);
        assert_eq!(
            report["summary"]["scan_limitations"]["unverified_baseline_files"],
            1
        );
    }
    let report = cli(root, &["repo"], &[])?;
    assert_eq!(report["summary"]["new_gaps"], 2);
    assert_eq!(report["summary"]["inherited_gaps"], 1);
    assert_eq!(report["summary"]["resolved_gaps"], 0);
    Ok(())
}

#[test]
fn invalid_source_bindings_are_rejected_before_probing_outside_the_root() -> TestResult {
    let temp = baselined_pair()?;
    let root = temp.path();
    let ledger = root.join("policy/unsafe-review-baseline.toml");
    let text = fs::read_to_string(&ledger)?;
    let line = text
        .lines()
        .find(|line| line.starts_with("source_file"))
        .ok_or("expected source binding")?;
    for replacement in [
        "",
        "source_file = \"../missing.rs\"",
        "source_file = \"/tmp/missing.rs\"",
    ] {
        let invalid = text.replacen(line, replacement, 1);
        fs::write(&ledger, &invalid)?;
        run_failure([OsString::from("repo"), "--root".into(), root.into()])?;
        assert_eq!(fs::read_to_string(&ledger)?, invalid);
    }
    Ok(())
}

#[test]
fn outcome_does_not_pair_different_paths_with_matching_slugs() -> TestResult {
    let temp = TempDir::new("outcome-source-collision")?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), READ)?;
    cli(root, &["repo"], &["--out", "first.json"])?;
    fs::rename(root.join("src/lib.rs"), root.join("src-lib.rs"))?;
    cli(root, &["repo"], &["--out", "second.json"])?;
    let outcome = compare(&root.join("first.json"), &root.join("second.json"))?;
    assert_eq!(outcome["summary"]["unknown"], 1);
    assert_eq!(outcome["summary"]["unchanged"], 0);
    Ok(())
}

#[test]
fn collision_counters_survive_reinit_and_file_removal() -> TestResult {
    let temp = TempDir::new("multiple-collisions")?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src-lib.rs"), READ)?;
    init(root)?;
    fs::write(root.join("src/lib.rs"), READ)?;
    let new_site = cli(root, &["repo"], &["--include", "src/lib.rs"])?;
    let id = &new_site["cards"][0]["id"];
    assert!(id.as_str().is_some_and(|id| id.ends_with("-c2")));
    init(root)?;
    let both = cli(root, &["repo"], &[])?;
    assert_eq!(both["summary"]["new_gaps"], 0);
    assert_eq!(both["summary"]["inherited_gaps"], 2);
    fs::remove_file(root.join("src-lib.rs"))?;
    let remaining = cli(root, &["repo"], &[])?;
    assert_eq!(remaining["summary"]["resolved_gaps"], 1);
    assert_eq!(remaining["cards"][0]["id"], *id);
    assert_eq!(remaining["summary"]["new_gaps"], 0);
    Ok(())
}

#[test]
fn splitting_a_legacy_line_card_is_not_a_repair_or_a_transfer_of_credit() -> TestResult {
    let temp = TempDir::new("legacy-line-card")?;
    let root = temp.path();
    fs::create_dir(root.join("src"))?;
    fs::create_dir(root.join("policy"))?;
    write_manifest(root, "evolution")?;
    let file = root.join("src/lib.rs");
    let aggregate = "x.read() == y.read()";
    fs::write(
        &file,
        format!(
            "pub fn same(x: *const u8, y: *const u8) -> bool {{\n    unsafe {{\n        {aggregate}\n    }}\n}}\n"
        ),
    )?;
    // Captured from the pre-split scanner on this exact source. Neither
    // individual operation may receive the old line's baseline credit.
    let id = "UR-evolution-src-lib-rs-same-operation-raw_pointer_read-read-6f919783bf75-pointer_validity-c1";
    fs::write(
        root.join("policy/unsafe-review-baseline.toml"),
        format!(
            "[[entries]]\ncard_id = \"{id}\"\nowner = \"team\"\nreason = \"prior scan\"\nevidence = \"prior scan\"\nreview_after = \"2099-12-31\"\n"
        ),
    )?;
    let after = root.join("after.json");
    let report = cli(root, &["repo"], &["--out", "after.json"])?;
    assert_eq!(report["summary"]["cards"], 2);
    assert_eq!(report["summary"]["new_gaps"], 2);
    assert_eq!(report["summary"]["resolved_gaps"], 0);
    assert_eq!(report["summary"]["inherited_gaps"], 1);
    let health = cli(root, &["baseline", "status"], &[])?;
    assert_eq!(health["counts"]["resolved"], 0);
    assert_eq!(health["counts"]["identity_unmatched"], 1);
    let mut old = report["cards"][0].clone();
    old["id"] = Value::from(id);
    old["operation"] = Value::from(aggregate);
    old["site"]["snippet"] = Value::from(aggregate);
    let before = root.join("before.json");
    fs::write(
        &before,
        serde_json::to_vec(&serde_json::json!({
            "schema_version":report["schema_version"], "scope":"repo",
            "summary":{"cards":1, "open_actionable_gaps":1}, "cards":[old]
        }))?,
    )?;
    for result in [compare(&before, &after)?, compare(&after, &before)?] {
        assert_eq!(result["summary"]["resolved"], 0);
        assert_eq!(result["summary"]["new"], 0);
        assert_eq!(result["summary"]["unknown"], 3);
    }
    assert_eq!(compare(&after, &after)?["summary"]["unchanged"], 2);
    fs::write(&file, "pub fn same() -> bool { true }\n")?;
    let removed = cli(root, &["repo"], &[])?;
    assert_eq!(removed["summary"]["resolved_gaps"], 1);
    Ok(())
}
