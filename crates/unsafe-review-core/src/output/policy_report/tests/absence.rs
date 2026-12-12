//! Exercise real ledger entries, file discovery and the report projection.
use super::*;
use std::collections::BTreeSet;

const SOURCE: &str = "pub unsafe fn read(p: *const u8) -> u8 { unsafe { *p } }\n";

fn fixture(files: &[&str]) -> Result<AnalyzeInput, String> {
    let root = unique_temp_dir("repo-ledger")?;
    fs::create_dir_all(root.join("src")).map_err(|err| err.to_string())?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"ledger-demo\"\nversion=\"0.1.0\"\n",
    )
    .map_err(|err| err.to_string())?;
    fs::write(root.join("src/alive.rs"), "pub fn alive() {}\n").map_err(|err| err.to_string())?;
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().ok_or("no parent")?).map_err(|err| err.to_string())?;
        fs::write(path, SOURCE).map_err(|err| err.to_string())?;
    }
    let input = AnalyzeInput {
        root: root.clone(),
        scope: Scope::Repo,
        diff: DiffSource::NoneRepoScan,
        mode: AnalysisMode::Repo,
        policy: PolicyMode::Advisory,
        include_unchanged_tests: true,
        max_cards: None,
    };
    let original = analyze(input.clone())?;
    assert_eq!(original.cards.len(), 2 * files.len());
    let entries = original.cards.iter().map(|card| format!(
        "[[entries]]\ncard_id = \"{}\"\nowner = \"fixture\"\nreason = \"known\"\nevidence = \"fixture\"\nreview_after = \"2030-01-01\"\n", card.id.0
    )).collect::<String>();
    fs::create_dir(root.join("policy")).map_err(|err| err.to_string())?;
    fs::write(crate::baseline_ledger_path(&root), entries).map_err(|err| err.to_string())?;
    Ok(input)
}

fn check(output: &AnalyzeOutput, resolved: usize, inherited: usize) -> Result<(), String> {
    let report = evaluate_with_date(output, "2026-05-18")?;
    assert_eq!(output.summary.resolved_gaps, resolved);
    assert_eq!(output.summary.inherited_gaps, inherited);
    assert_eq!(report.summary.resolved_baseline, resolved);
    assert_eq!(report.resolved_baseline.len(), resolved);
    assert_eq!(report.resolved_baseline, report.unmatched_baseline);
    let ids = report
        .resolved_baseline
        .into_iter()
        .map(|entry| entry.card_id)
        .collect::<BTreeSet<_>>();
    assert_eq!(ids, output.summary.resolved_baseline_ids);
    Ok(())
}

#[test]
fn resolve_only_real_deletions_in_a_mixed_ledger() -> Result<(), String> {
    let input = fixture(&["src/removed.rs", "src/hidden dir/kept.rs"])?;
    fs::write(input.root.join(".gitignore"), "src/hidden dir/\n").map_err(|err| err.to_string())?;
    fs::remove_file(input.root.join("src/removed.rs")).map_err(|err| err.to_string())?;
    let current = analyze(input.clone())?;
    assert_eq!(current.summary.rust_files, 1);
    check(&current, 2, 2)?;
    assert!(
        current
            .summary
            .resolved_baseline_ids
            .iter()
            .all(|id| id.contains("-removed-rs-"))
    );
    fs::remove_file(input.root.join("src/hidden dir/kept.rs")).map_err(|err| err.to_string())?;
    check(&analyze(input.clone())?, 4, 0)?;
    fs::remove_dir_all(&input.root).map_err(|err| err.to_string())
}

#[test]
fn hidden_filtered_or_parse_limited_inputs_cannot_establish_absence() -> Result<(), String> {
    let input = fixture(&["src/removed.rs"])?;
    fs::write(input.root.join(".gitignore"), "src/removed.rs\n").map_err(|err| err.to_string())?;
    let ignored = analyze(input.clone())?;
    assert_eq!(ignored.summary.rust_files, 1);
    check(&ignored, 0, 2)?;
    fs::remove_file(input.root.join("src/removed.rs")).map_err(|err| err.to_string())?;
    let filtered = crate::analyze_with_discovery(
        input.clone(),
        crate::DiscoveryOptions {
            include: vec!["src/alive.rs".to_string()],
            ..crate::DiscoveryOptions::repo_defaults()
        },
    )?;
    assert_eq!(filtered.summary.rust_files, 1);
    check(&filtered, 0, 2)?;
    fs::write(input.root.join("src/alive.rs"), "pub fn incomplete(")
        .map_err(|err| err.to_string())?;
    check(&analyze(input.clone())?, 0, 2)?;
    fs::remove_dir_all(&input.root).map_err(|err| err.to_string())
}

#[test]
fn external_diff_cannot_resolve_unseen_sites_in_the_same_file() -> Result<(), String> {
    let input = fixture(&["src/kept.rs"])?;
    let text = format!("{SOURCE}\n\n\n\n\n\n\n\n\n\npub fn other() {{}}\n");
    fs::write(input.root.join("src/kept.rs"), text).map_err(|err| err.to_string())?;
    let path = input.root.join("other.diff");
    fs::write(
        &path,
        "--- a/src/kept.rs\n+++ b/src/kept.rs\n@@ -11,0 +12 @@\n+pub fn other() {}\n",
    )
    .map_err(|err| err.to_string())?;
    let scoped = analyze(AnalyzeInput {
        scope: Scope::Diff,
        mode: AnalysisMode::Draft,
        diff: DiffSource::File(path),
        ..input.clone()
    })?;
    assert!(scoped.cards.is_empty());
    assert!(scoped.diff_scoped_files.contains(Path::new("src/kept.rs")));
    check(&scoped, 0, 2)?;
    fs::remove_dir_all(&input.root).map_err(|err| err.to_string())
}

#[test]
fn external_diff_cannot_resolve_the_same_path_suffix_in_another_module() -> Result<(), String> {
    for name in ["other/src/alive.rs", "src_alive.rs"] {
        let input = fixture(&[name])?;
        let path = input.root.join("other.diff");
        fs::write(&path, "--- a/src/alive.rs\n+++ b/src/alive.rs\n@@ -1 +1 @@\n-pub fn old() {}\n+pub fn alive() {}\n")
            .map_err(|err| err.to_string())?;
        let scoped = analyze(AnalyzeInput {
            scope: Scope::Diff,
            mode: AnalysisMode::Draft,
            diff: DiffSource::File(path),
            ..input.clone()
        })?;
        assert!(scoped.cards.is_empty());
        check(&scoped, 0, 2)?;
        fs::remove_dir_all(&input.root).map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[test]
fn duplicate_ledger_rows_do_not_duplicate_resolutions() -> Result<(), String> {
    let input = fixture(&["src/removed.rs"])?;
    let path = crate::baseline_ledger_path(&input.root);
    let entries = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    fs::write(&path, entries.repeat(2)).map_err(|err| err.to_string())?;
    fs::remove_file(input.root.join("src/removed.rs")).map_err(|err| err.to_string())?;
    check(&analyze(input.clone())?, 2, 0)?;
    fs::remove_dir_all(&input.root).map_err(|err| err.to_string())
}
