//! Endpoint identity, inclusion, omissions and truthful movement counts.
use super::*;
use unsafe_review_core::{LocalScope, LocalSourceSnapshot};

const SRC: &str = "src/lib.rs";
const FIRST: &str = "pub unsafe fn read(ptr: *const u8) -> u8 { unsafe { *ptr } }\n";

fn pair() -> LocalScope {
    LocalScope::CommitRange {
        base: "HEAD^".into(),
        head: "HEAD".into(),
    }
}

#[test]
fn grouped_sdk_lookups_never_fall_back_to_the_checkout() -> Result<(), String> {
    let dir = fresh_repo("snapshot-grouped-lookups")?;
    let source =
        include_str!("../../../../fixtures/target_feature_simd_dispatch_repetition/src/lib.rs");
    write(&dir, SRC, source)?;
    for scope in [
        LocalScope::Unstaged,
        LocalScope::Worktree,
        LocalScope::Staged,
        pair(),
    ] {
        if scope == LocalScope::Staged {
            git(&dir, &["add", SRC])?;
        }
        if scope == pair() {
            git(&dir, &["commit", "-qm", "group"])?;
            write(&dir, SRC, "pub fn checkout_only() {}\n")?;
        }
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope.clone())?;
        let set = snapshot.change_set();
        let output = snapshot.analyze(None)?;
        let card = output
            .cards
            .iter()
            .find(|card| card.id.0.contains("sum-avx2"))
            .ok_or("missing group representative")?;
        let raw = unsafe_review_core::collect_context(&output, &card.id).ok_or("missing packet")?;
        let value: serde_json::Value = serde_json::from_str(&raw).map_err(|err| err.to_string())?;
        let members = value["target_feature_group"]["underlying_cards"]
            .as_array()
            .ok_or("missing group")?;
        assert!(members.len() > 1);
        for member in members {
            if scope == pair() {
                assert!(member.get("context_command").is_none());
            } else {
                let cmd = member["context_command"]
                    .as_str()
                    .ok_or("missing command")?;
                assert!(cmd.contains(&format!(
                    "--{} --changeset {} ",
                    set.scope.as_str(),
                    set.digest
                )));
            }
        }
    }
    Ok(())
}

#[test]
fn policy_reports_use_only_the_selected_ledgers() -> Result<(), String> {
    use unsafe_review_core::evaluate_policy_report_from_output;

    let dir = fresh_repo("snapshot-policy-report")?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["add", SRC])?;
    let ledger = "policy/unsafe-review-suppressions.toml";
    let expired = r#"
[[entries]]
card_id = "UR-selected-only-c1"
owner = "testing"
reason = "known review"
evidence = "test: selected"
expires = "2020-01-01"
"#;
    write(&dir, ledger, expired)?;
    let missing = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    assert!(missing.current_text(Path::new(ledger)).is_none());
    let first = missing.analyze(None)?;
    assert!(!first.cards.is_empty());
    assert!(
        evaluate_policy_report_from_output(&first)?
            .expired_suppressions
            .is_empty()
    );

    git(&dir, &["add", ledger])?;
    let selected = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    let output = selected.analyze(None)?;
    write(&dir, ledger, "[broken")?;
    write(&dir, "policy/unsafe-review-baseline.toml", "[broken")?;
    selected.verify_current()?;
    let report = evaluate_policy_report_from_output(&output)?;
    assert_eq!(report.expired_suppressions.len(), 1);
    assert_eq!(
        report.expired_suppressions[0].card_id,
        "UR-selected-only-c1"
    );
    assert!(report.resolved_baseline.is_empty());
    Ok(())
}

#[test]
fn empty_diff_cannot_resolve_baseline_entries() -> Result<(), String> {
    let dir = fresh_repo("snapshot-empty-baseline")?;
    write(
        &dir,
        "policy/unsafe-review-baseline.toml",
        r#"
[[entries]]
card_id = "UR-aa-src-lib-rs-read-c1"
owner = "testing"
reason = "tracked gap"
evidence = "test: existing"
review_after = "2027-12-01"
"#,
    )?;
    git(&dir, &["add", "."])?;
    git(&dir, &["commit", "-qm", "ledger"])?;
    for scope in [
        LocalScope::Staged,
        LocalScope::Unstaged,
        LocalScope::Worktree,
    ] {
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope)?;
        let output = snapshot.analyze(None)?;
        assert_eq!(output.summary.changed_files, 0);
        assert_eq!(output.summary.resolved_gaps, 0);
        assert_eq!(output.summary.inherited_gaps, 1);
    }
    Ok(())
}

#[test]
fn intent_to_add_after_unborn_move_keeps_only_the_final_path() -> Result<(), String> {
    let dir = unique_dir("snapshot-unborn-move");
    write(&dir, "first.rs", FIRST)?;
    git(&dir, &["init", "-q"])?;
    git(&dir, &["add", "first.rs"])?;
    fs::rename(dir.join("first.rs"), dir.join("third.rs")).map_err(|err| err.to_string())?;
    git(&dir, &["add", "-N", "third.rs"])?;
    let snapshot = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    let files = &snapshot.change_set().included_files;
    assert_eq!(files.len(), 1);
    assert!(has_path(files, "third.rs"));
    assert_eq!(files[0].kind, FileChangeKind::Added);
    assert!(snapshot.change_set().omitted_files.is_empty());
    assert_eq!(snapshot.current_text(Path::new("first.rs")), None);
    assert_eq!(snapshot.current_text(Path::new("third.rs")), Some(FIRST));
    assert!(!snapshot.analyze(None)?.cards.is_empty());
    Ok(())
}

#[test]
fn available_commit_pair_is_independent_of_broken_checkout_head() -> Result<(), String> {
    let dir = fresh_repo("snapshot-detached-pair")?;
    let base = git(&dir, &["rev-parse", "HEAD"])?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["commit", "-qam", "second"])?;
    let head = git(&dir, &["rev-parse", "HEAD"])?;
    // A detached checkout points at an object not present in this repository.
    write(&dir, ".git/HEAD", &format!("{}\n", "a".repeat(head.len())))?;
    assert!(LocalSourceSnapshot::acquire(&dir, LocalScope::Staged).is_err());
    let snapshot = LocalSourceSnapshot::acquire(&dir, LocalScope::CommitRange { base, head })?;
    assert_eq!(snapshot.current_text(Path::new(SRC)), Some(FIRST));
    assert!(!snapshot.analyze(None)?.cards.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn unchanged_non_utf8_asset_does_not_block_an_explicit_pair() -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let dir = fresh_repo("snapshot-asset")?;
    let asset = dir.join(std::ffi::OsStr::from_bytes(b"image-\xff.bin"));
    fs::write(&asset, b"\0").map_err(|err| err.to_string())?;
    git(&dir, &["add", "."])?;
    git(&dir, &["commit", "-qm", "unrelated asset"])?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["commit", "-qam", "review me"])?;
    let snapshot = LocalSourceSnapshot::acquire(&dir, pair())?;
    assert_eq!(snapshot.current_text(Path::new(SRC)), Some(FIRST));
    assert!(!snapshot.analyze(None)?.cards.is_empty());
    fs::write(asset, b"\0\0").map_err(|err| err.to_string())?;
    git(&dir, &["commit", "-qam", "changed asset"])?;
    assert!(LocalSourceSnapshot::acquire(&dir, pair()).is_err_and(|err| err.contains("UTF-8")));
    Ok(())
}

#[test]
fn deleted_source_counts_as_changed_without_scanning_absent_text() -> Result<(), String> {
    let dir = fresh_repo("snapshot-delete-stats")?;
    git(&dir, &["rm", SRC])?;
    for scope in [LocalScope::Staged, LocalScope::Worktree] {
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope)?;
        let result = snapshot.analyze(None)?;
        assert_eq!(result.summary.changed_rust_files, 1);
        assert_eq!(result.summary.changed_files, 1);
        assert!(result.cards.is_empty());
        assert!(result.diff_scoped_files.is_empty());
        assert!(result.unresolved_diff_files.is_empty());
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn deleted_links_remain_omissions_while_replacements_are_reviewed() -> Result<(), String> {
    let dir = fresh_repo("snapshot-removed-link")?;
    let link = "link.rs";
    std::os::unix::fs::symlink(SRC, dir.join(link)).map_err(|e| e.to_string())?;
    git(&dir, &["add", link])?;
    git(&dir, &["commit", "-qm", "link"])?;
    fs::remove_file(dir.join(link)).map_err(|e| e.to_string())?;
    for scope in [
        LocalScope::Unstaged,
        LocalScope::Worktree,
        LocalScope::Staged,
        pair(),
    ] {
        if scope == LocalScope::Staged {
            git(&dir, &["add", "-u"])?;
        } else if scope == pair() {
            git(&dir, &["commit", "-qm", "deleted"])?;
        }
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope)?;
        let set = snapshot.change_set();
        assert_eq!(
            omitted_as(&set.omitted_files, link),
            Some(OmissionReason::NonRegularFile)
        );
        assert!(!has_path(&set.included_files, link));
        assert!(!set.completeness.is_complete());
        snapshot.verify_current()?;
    }
    write(&dir, link, FIRST)?;
    git(&dir, &["add", link])?;
    git(&dir, &["commit", "-qm", "regular source"])?;
    let snapshot = LocalSourceSnapshot::acquire(
        &dir,
        LocalScope::CommitRange {
            base: "HEAD^^".into(),
            head: "HEAD".into(),
        },
    )?;
    assert_eq!(snapshot.current_text(Path::new(link)), Some(FIRST));
    assert!(!snapshot.analyze(None)?.cards.is_empty());
    Ok(())
}

#[test]
fn deleted_gitlink_is_explicit_even_without_a_rust_extension() -> Result<(), String> {
    let dir = fresh_repo("snapshot-deleted-gitlink")?;
    let head = git(&dir, &["rev-parse", "HEAD"])?;
    git(
        &dir,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},dep"),
        ],
    )?;
    git(&dir, &["commit", "-qm", "gitlink"])?;
    git(&dir, &["update-index", "--force-remove", "dep"])?;
    let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    git(&dir, &["commit", "-qm", "remove gitlink"])?;
    let committed = LocalSourceSnapshot::acquire(&dir, pair())?;
    for snapshot in [staged, committed] {
        let set = snapshot.change_set();
        assert_eq!(
            omitted_as(&set.omitted_files, "dep"),
            Some(OmissionReason::NonRegularFile)
        );
        assert!(!set.completeness.is_complete());
        assert_eq!(set.included_count(), 0);
    }
    Ok(())
}

#[test]
fn movement_never_counts_an_unreviewed_neighbor_as_resolved() -> Result<(), String> {
    let dir = fresh_repo("snapshot-neighbor-ledger")?;
    let source = format!("{FIRST}\nfn unrelated() {{}}\n");
    write(&dir, SRC, &source)?;
    let initial = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?.analyze(None)?;
    let card = initial.cards.first().ok_or("missing fixture card")?;
    write(
        &dir,
        "policy/unsafe-review-baseline.toml",
        &format!(
            r#"
[[entries]]
card_id = "{}"
owner = "fixture"
reason = "known review"
evidence = "test: known"
review_after = "2027-12-01"
"#,
            card.id.0
        ),
    )?;
    git(&dir, &["add", "."])?;
    git(&dir, &["commit", "-qm", "baseline"])?;
    write(&dir, SRC, &source.replace("unrelated", "safe_edit"))?;
    let snapshot = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    let output = snapshot.analyze(None)?;
    assert!(output.cards.is_empty());
    assert_eq!(output.summary.resolved_gaps, 0);
    assert_eq!(output.summary.inherited_gaps, 1);
    write(&dir, SRC, &source)?;
    git(&dir, &["rm", "--cached", SRC])?;
    let restored = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(restored.change_set().included_count(), 0);
    assert_eq!(restored.current_text(Path::new(SRC)), Some(source.as_str()));
    assert_eq!(restored.analyze(None)?.summary.inherited_gaps, 1);
    Ok(())
}

#[test]
fn removed_guard_before_nested_item_selects_the_enclosing_operation() -> Result<(), String> {
    let dir = fresh_repo("snapshot-owner-guard")?;
    // A CRLF checkout would make the guard edits below match nothing.
    let original =
        include_str!("../../../../fixtures/nonnull_new_guard/src/lib.rs").replace("\r\n", "\n");
    let guard = "    NonNull::new(ptr)?;\n";
    for (before, after) in [
        ("", "    fn inner() {}\n"),
        ("    fn inner() {}\n", ""),
        ("    fn one() {}\n", "    fn two() {}\n"),
    ] {
        let text = original.replace(guard, &format!("{before}{guard}{after}"));
        write(&dir, SRC, &text)?;
        git(&dir, &["add", SRC])?;
        write(&dir, SRC, &text.replace(guard, ""))?;
        let output = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?.analyze(None)?;
        assert!(!output.cards.is_empty());
        assert!(output.cards.iter().all(|card| !card.site.changed));
    }
    Ok(())
}

#[test]
fn editing_only_a_nested_function_does_not_introduce_its_unsafe_parent() -> Result<(), String> {
    let dir = fresh_repo("snapshot-owner-inner")?;
    let text = "pub unsafe fn outer(p: *const u8) -> u8 {\n    fn inner() {\n        let x = 1;\n    }\n    unsafe { *p }\n}\n";
    write(&dir, SRC, text)?;
    git(&dir, &["add", SRC])?;
    write(&dir, SRC, &text.replace("x = 1", "x = 2"))?;
    let output = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?.analyze(None)?;
    assert_eq!(output.summary.new_gaps, 0);
    assert!(output.cards.is_empty());
    write(
        &dir,
        SRC,
        &text.replace("unsafe { *p }", "unsafe { *p.add(1) }"),
    )?;
    let changed = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?.analyze(None)?;
    assert!(changed.cards.iter().any(|card| card.site.changed));
    Ok(())
}

#[cfg(unix)]
#[test]
fn restored_execute_bit_is_a_real_change_only_when_tracked() -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let dir = fresh_repo("snapshot-restored-mode")?;
    git(&dir, &["config", "core.filemode", "true"])?;
    git(&dir, &["rm", "--cached", SRC])?;
    let original = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(original.change_set().included_count(), 0);
    fs::set_permissions(dir.join(SRC), fs::Permissions::from_mode(0o755))
        .map_err(|err| err.to_string())?;
    assert!(original.verify_current().is_err());
    let changed = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(changed.change_set().included_count(), 1);
    assert!(changed.analyze(None)?.cards.is_empty());
    git(&dir, &["config", "core.filemode", "false"])?;
    let ignored = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(ignored.change_set().included_count(), 0);
    Ok(())
}
