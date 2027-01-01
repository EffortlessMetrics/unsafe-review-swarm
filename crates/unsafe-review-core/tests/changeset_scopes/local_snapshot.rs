use super::*;
use unsafe_review_core::{LocalScope, LocalSourceSnapshot};

const ORIGINAL: &str = "pub fn base() {}\n";
const FIRST: &str = "pub unsafe fn first(ptr: *const i32) -> i32 { unsafe { *ptr } }\n";
const OTHER: &str = "pub unsafe fn other(ptr: *const i32) -> i32 { unsafe { *ptr } }\n";
const SRC: &str = "src/lib.rs";

#[test]
fn same_size_inputs_and_index_movement() -> Result<(), String> {
    let dir = fresh_repo("snapshot with spaces")?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["add", SRC])?;
    write(&dir, SRC, OTHER)?;
    let before = git(&dir, &["count-objects", "-v"])?;
    let index = fs::read(dir.join(".git/index")).map_err(|err| err.to_string())?;
    let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    let unstaged = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?;
    let path = Path::new(SRC);
    assert_eq!(staged.previous_text(path), Some(ORIGINAL));
    assert_eq!(staged.current_text(path), Some(FIRST));
    assert_eq!(unstaged.previous_text(path), Some(FIRST));
    assert_eq!(unstaged.current_text(path), Some(OTHER));
    assert_ne!(
        staged.change_set().identities.source_digest,
        unstaged.change_set().identities.source_digest
    );
    assert_eq!(
        fs::read(dir.join(".git/index")).map_err(|err| err.to_string())?,
        index
    );
    assert_eq!(before, git(&dir, &["count-objects", "-v"])?);
    write(&dir, "ignored.rs", "unchosen")?;
    unstaged.verify_current()?;
    write(&dir, SRC, &OTHER.replace("other", "third"))?;
    assert!(unstaged.verify_current().is_err());
    staged.verify_current()?;
    git(&dir, &["add", SRC])?;
    assert!(staged.verify_current().is_err());
    assert_eq!(staged.current_text(path), Some(FIRST));
    Ok(())
}

#[test]
fn dependency_delta_lockfile_revision_pins_the_selected_scope() -> Result<(), String> {
    let dir = fresh_repo("snapshot-lockfile")?;
    let lock = |digit: &str| {
        format!(
            r#"version = 4

[[package]]
name = "app"
version = "1.0.0"
dependencies = ["dep"]

[[package]]
name = "dep"
version = "1.0.0"
source = "git+https://example.invalid/dep#{}"
"#,
            digit.repeat(40)
        )
    };
    write(
        &dir,
        "Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"1.0.0\"\nedition = \"2021\"\n\n\
         [dependencies]\ndep = { git = \"https://example.invalid/dep\" }\n",
    )?;
    let wrapper = "pub fn read(x: &i32) -> i32 { unsafe { dep::first(x) } }\n";
    write(&dir, SRC, wrapper)?;
    write(&dir, "Cargo.lock", &lock("a"))?;
    // A contributor's global Git excludes may ignore Cargo.lock.
    git(&dir, &["add", "-f", "--", SRC, "Cargo.toml", "Cargo.lock"])?;
    git(&dir, &["commit", "-qm", "pin dep"])?;
    write(&dir, "Cargo.lock", &lock("b"))?;
    git(&dir, &["add", "Cargo.lock"])?;
    write(&dir, "Cargo.lock", &lock("c"))?;
    write(&dir, SRC, &format!("{wrapper}{FIRST}"))?;

    // Only the lockfile is staged. A changed package is not itself evidence
    // about the wrapper or the identically named local function on disk.
    let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    let set = staged.change_set();
    assert_eq!(staged.current_text(Path::new(SRC)), Some(wrapper));
    assert_eq!(
        set.included_files,
        [ChangedFile {
            path: "Cargo.lock".into(),
            kind: FileChangeKind::Modified,
            provenance: FileProvenance::StagedOnly,
        }]
    );
    let output = staged.analyze(None)?;
    let aperture = unsafe_review_core::assemble_aperture(&output, None);
    assert_eq!(aperture.files.changed_files, 1);
    assert_eq!(aperture.files.changed_rust_files, 0);
    assert!(aperture.files.analyzed_diff_files.is_empty());
    assert!(output.cards.is_empty());

    let working = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?;
    assert!(working.analyze(None)?.cards.iter().any(|card| {
        card.site.owner.as_deref() == Some("first")
            && card.operation.family.as_str() == "raw_pointer_deref"
            && card
                .obligation_evidence
                .iter()
                .any(|ev| ev.obligation.key == "pointer-live" && !ev.discharge.present)
    }));

    // Same version, same length, same paths. Only the chosen revision moves.
    write(&dir, "Cargo.lock", &lock("d"))?;
    assert!(
        working
            .verify_current()
            .is_err_and(|e| e.contains("stale snapshot"))
    );
    staged.verify_current()?;
    let unchanged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    assert_eq!(unchanged.change_set(), set);
    git(&dir, &["add", "Cargo.lock"])?;
    write(&dir, "Cargo.lock", &lock("c"))?;
    assert!(
        staged
            .verify_current()
            .is_err_and(|e| e.contains("index updated"))
    );
    let updated = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    assert_eq!(updated.change_set().included_files, set.included_files);
    assert_ne!(
        updated.change_set().identities.index_state,
        set.identities.index_state
    );
    assert_ne!(updated.change_set().digest, set.digest);
    Ok(())
}

#[test]
fn commit_range_survives_worktree_changes_and_checks_named_endpoints() -> Result<(), String> {
    let dir = fresh_repo("snapshot-commits")?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["commit", "-qam", "selected"])?;
    write(&dir, SRC, OTHER)?;
    let snapshot = LocalSourceSnapshot::acquire(
        &dir,
        LocalScope::CommitRange {
            base: "HEAD^".into(),
            head: "HEAD".into(),
        },
    )?;
    assert_eq!(snapshot.previous_text(Path::new(SRC)), Some(ORIGINAL));
    assert_eq!(snapshot.current_text(Path::new(SRC)), Some(FIRST));
    git(&dir, &["add", SRC])?;
    snapshot.verify_current()?;
    let local = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    git(&dir, &["commit", "-qm", "move"])?;
    assert!(snapshot.verify_current().is_err());
    assert!(local.verify_current().is_err());
    assert!(
        LocalSourceSnapshot::acquire(
            &dir,
            LocalScope::CommitRange {
                base: "missing".into(),
                head: "HEAD".into()
            }
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn rename_and_delete_cannot_resurrect_disk_content() -> Result<(), String> {
    let dir = fresh_repo("snapshot-rename")?;
    git(&dir, &["mv", SRC, "src/moved path.rs"])?;
    let moved = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    let path = Path::new("src/moved path.rs");
    assert_eq!(moved.change_set().renames[0].from, Path::new(SRC));
    assert_eq!(moved.previous_text(path), Some(ORIGINAL));
    assert_eq!(moved.current_text(path), Some(ORIGINAL));
    git(&dir, &["commit", "-qm", "move"])?;
    git(&dir, &["rm", "src/moved path.rs"])?;
    write(&dir, "src/moved path.rs", FIRST)?;
    let deleted = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    assert_eq!(deleted.previous_text(path), Some(ORIGINAL));
    assert_eq!(deleted.current_text(path), None);
    let combined = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(combined.current_text(path), Some(FIRST));
    assert_eq!(combined.previous_text(path), Some(ORIGINAL));
    fs::remove_file(dir.join(path)).map_err(|e| e.to_string())?;
    assert!(combined.verify_current().is_err());
    Ok(())
}

#[test]
fn rust_rename_preserves_a_non_rust_preimage() -> Result<(), String> {
    let dir = fresh_repo("snapshot-rename-txt")?;
    write(&dir, "draft.txt", FIRST)?;
    git(&dir, &["add", "draft.txt"])?;
    git(&dir, &["commit", "-qm", "draft"])?;
    git(&dir, &["mv", "draft.txt", "code.rs"])?;
    let target = Path::new("code.rs");
    for scope in [LocalScope::Staged, LocalScope::Worktree] {
        let moved = LocalSourceSnapshot::acquire(&dir, scope)?;
        assert_eq!(moved.change_set().renames[0].from, Path::new("draft.txt"));
        assert_eq!(moved.previous_text(target), Some(FIRST));
        assert_eq!(moved.current_text(target), Some(FIRST));
        assert_eq!(moved.current_text(Path::new("draft.txt")), None);
        assert!(moved.analyze(None)?.cards.is_empty());
    }
    Ok(())
}

#[test]
fn unborn_head_uses_empty_tree_and_selected_files_only() -> Result<(), String> {
    let dir = unique_dir("snapshot-unborn");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    git(&dir, &["init", "-q"])?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["add", SRC])?;
    write(&dir, "loose.rs", OTHER)?;
    let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    let combined = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(staged.previous_text(Path::new(SRC)), None);
    assert_eq!(staged.current_text(Path::new(SRC)), Some(FIRST));
    assert_eq!(staged.current_text(Path::new("loose.rs")), None);
    assert_eq!(combined.current_text(Path::new("loose.rs")), Some(OTHER));
    assert_eq!(combined.change_set().included_count(), 2);
    assert!(combined.change_set().identities.head_commit.is_none());
    Ok(())
}

#[cfg(unix)]
#[test]
fn linked_rust_source_is_omitted_and_never_scanned() -> Result<(), String> {
    let dir = fresh_repo("snapshot-link")?;
    let outside = unique_dir("snapshot-link-target");
    write(&outside, "external.rs", FIRST)?;
    let name = "link.rs";
    std::os::unix::fs::symlink(outside.join("external.rs"), dir.join(name))
        .map_err(|e| e.to_string())?;
    git(&dir, &["add", name])?;
    for scope in [LocalScope::Staged, LocalScope::Worktree] {
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope)?;
        let set = snapshot.change_set();
        assert_eq!(
            omitted_as(&set.omitted_files, name),
            Some(OmissionReason::NonRegularFile)
        );
        assert!(!has_path(&set.included_files, name));
        assert!(!set.completeness.is_complete());
        assert!(snapshot.current_text(Path::new(name)).is_none());
    }
    Ok(())
}

#[test]
fn sparse_checkout_fails_closed_for_missing_working_files() -> Result<(), String> {
    let dir = fresh_repo("snapshot-sparse")?;
    write(&dir, "other/test.rs", FIRST)?;
    git(&dir, &["add", "."])?;
    git(&dir, &["commit", "-qm", "more files"])?;
    git(&dir, &["sparse-checkout", "set", "--cone", "src"])?;
    assert!(!dir.join("other/test.rs").exists());
    assert!(
        LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)
            .is_err_and(|msg| msg.contains("sparse"))
    );
    let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    assert_eq!(staged.current_text(Path::new("other/test.rs")), Some(FIRST));
    Ok(())
}

#[test]
fn staged_addition_removed_on_disk_is_absent_from_combined_tree() -> Result<(), String> {
    let dir = fresh_repo("snapshot-cancelled-addition")?;
    write(&dir, "new.rs", FIRST)?;
    git(&dir, &["add", "new.rs"])?;
    fs::remove_file(dir.join("new.rs")).map_err(|e| e.to_string())?;
    let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    let removed = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?;
    let combined = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(staged.current_text(Path::new("new.rs")), Some(FIRST));
    assert_eq!(removed.previous_text(Path::new("new.rs")), Some(FIRST));
    assert!(removed.current_text(Path::new("new.rs")).is_none());
    assert_eq!(combined.change_set().included_count(), 0);
    assert!(combined.current_text(Path::new("new.rs")).is_none());
    assert!(combined.analyze(None)?.cards.is_empty());
    Ok(())
}

#[test]
fn oversized_sources_fail_explicitly() -> Result<(), String> {
    let dir = fresh_repo("snapshot-file-limit")?;
    let file = fs::File::create(dir.join("huge.rs")).map_err(|e| e.to_string())?;
    file.set_len(16 * 1024 * 1024 + 1)
        .map_err(|e| e.to_string())?;
    drop(file);
    assert!(
        LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)
            .is_err_and(|msg| msg.contains("input limit"))
    );
    git(&dir, &["add", "huge.rs"])?;
    assert!(
        LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)
            .is_err_and(|msg| msg.contains("input limit"))
    );
    Ok(())
}

#[test]
fn unresolved_conflicts_cannot_become_a_single_snapshot() -> Result<(), String> {
    let dir = fresh_repo("snapshot-conflict")?;
    git(&dir, &["checkout", "-qb", "one"])?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["commit", "-qam", "first"])?;
    git(&dir, &["checkout", "-qb", "two", "HEAD^"])?;
    write(&dir, SRC, OTHER)?;
    git(&dir, &["commit", "-qam", "other"])?;
    if git(&dir, &["merge", "--no-edit", "one"]).is_ok() {
        return Err("expected conflicting edits to leave the index unmerged".into());
    }
    assert!(!git(&dir, &["ls-files", "-u"])?.is_empty());
    for scope in [
        LocalScope::Staged,
        LocalScope::Unstaged,
        LocalScope::Worktree,
    ] {
        assert!(
            LocalSourceSnapshot::acquire(&dir, scope).is_err_and(|msg| msg.contains("unmerged"))
        );
    }
    Ok(())
}

#[test]
fn stale_analysis_yields_no_cards_and_ignores_unrelated_untracked_noise() -> Result<(), String> {
    let dir = fresh_repo("snapshot-stale-analysis")?;
    write(&dir, SRC, FIRST)?;
    let snapshot = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    write(&dir, "notes.txt", "outside selected inputs")?;
    let result = snapshot.analyze(None)?;
    assert!(!result.cards.is_empty());
    assert_eq!(result.analysis_identity.scope, "worktree");
    write(&dir, SRC, OTHER)?;
    assert!(
        snapshot
            .analyze(None)
            .is_err_and(|msg| msg.contains("stale snapshot"))
    );
    Ok(())
}

#[test]
fn checkouts_do_not_supply_policy_or_receipts_for_staged_analysis() -> Result<(), String> {
    let dir = fresh_repo("snapshot-policy")?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["add", SRC])?;
    write(&dir, "policy/unsafe-review-baseline.toml", "[broken")?;
    write(&dir, ".unsafe-review/receipts/bad.toml", "[broken")?;
    let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    assert!(!staged.analyze(None)?.cards.is_empty());
    git(&dir, &["add", "policy/unsafe-review-baseline.toml"])?;
    let invalid = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    write(&dir, "policy/unsafe-review-baseline.toml", "")?;
    assert!(
        invalid
            .analyze(None)
            .is_err_and(|msg| msg.contains("not valid TOML"))
    );
    Ok(())
}

#[test]
fn missing_objects_fail_without_fetch_or_an_ambient_fallback() -> Result<(), String> {
    let dir = fresh_repo("snapshot-missing-object")?;
    let hash = git(&dir, &["rev-parse", "HEAD"])?;
    let absent = "a".repeat(hash.len());
    git(
        &dir,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{absent},missing.rs"),
        ],
    )?;
    write(&dir, "missing.rs", FIRST)?;
    assert!(LocalSourceSnapshot::acquire(&dir, LocalScope::Staged).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn review_rechecks_selected_omissions_in_both_directions() -> Result<(), String> {
    let dir = fresh_repo("snapshot-new-omission")?;
    let old = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    let tracked = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?;
    std::os::unix::fs::symlink(SRC, dir.join("skip.rs")).map_err(|e| e.to_string())?;
    // A new untracked path is outside the tracked-only selection.
    tracked.verify_current()?;
    let partial = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_ne!(old.change_set().digest, partial.change_set().digest);
    assert!(!partial.change_set().completeness.is_complete());
    assert!(
        old.verify_current()
            .is_err_and(|e| e.contains("stale snapshot"))
    );
    assert!(
        old.analyze(None)
            .is_err_and(|e| e.contains("stale snapshot"))
    );
    fs::remove_file(dir.join("skip.rs")).map_err(|e| e.to_string())?;
    assert!(
        partial
            .verify_current()
            .is_err_and(|e| e.contains("stale snapshot"))
    );
    Ok(())
}

#[test]
fn review_rejects_binary_text_even_when_it_is_valid_utf8() -> Result<(), String> {
    let dir = fresh_repo("snapshot-binary")?;
    write(&dir, "odd.rs", &format!("\0\0{FIRST}"))?;
    let reject = |scope| {
        assert!(
            LocalSourceSnapshot::acquire(&dir, scope)
                .is_err_and(|msg| msg.contains("odd.rs") && msg.contains("binary"))
        );
    };
    reject(LocalScope::Worktree);
    git(&dir, &["add", "odd.rs"])?;
    write(&dir, "odd.rs", ORIGINAL)?;
    reject(LocalScope::Staged);
    reject(LocalScope::Unstaged); // Binary index preimage
    git(&dir, &["commit", "-qm", "binary"])?;
    reject(LocalScope::CommitRange {
        base: "HEAD^".into(),
        head: "HEAD".into(),
    });
    Ok(())
}

#[test]
fn review_marks_gitlinks_and_links_without_rust_extensions_partial() -> Result<(), String> {
    let dir = fresh_repo("snapshot-gitlink")?;
    let commit = git(&dir, &["rev-parse", "HEAD"])?;
    let blob = git(&dir, &["rev-parse", &format!("HEAD:{SRC}")])?;
    for entry in [
        format!("160000,{},vendor", commit.trim()),
        format!("120000,{},shortcut", blob.trim()),
    ] {
        git(&dir, &["update-index", "--add", "--cacheinfo", &entry])?;
    }
    let check = |scope| -> Result<(), String> {
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope)?;
        let set = snapshot.change_set();
        for name in ["vendor", "shortcut"] {
            assert_eq!(
                omitted_as(&set.omitted_files, name),
                Some(OmissionReason::NonRegularFile)
            );
            assert!(!has_path(&set.included_files, name));
        }
        assert!(!set.completeness.is_complete());
        assert!(snapshot.analyze(None)?.cards.is_empty());
        Ok(())
    };
    check(LocalScope::Staged)?;
    git(&dir, &["commit", "-qm", "links"])?;
    check(LocalScope::CommitRange {
        base: "HEAD^".into(),
        head: "HEAD".into(),
    })
}

#[test]
fn hidden_working_edits_cannot_be_reported_as_an_empty_review() -> Result<(), String> {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let dir = fresh_repo("snapshot-hidden")?;
        git(&dir, &["update-index", flag, SRC])?;
        write(&dir, SRC, FIRST)?;
        assert!(git(&dir, &["diff", "--name-only"])?.is_empty());
        for scope in [LocalScope::Worktree, LocalScope::Unstaged] {
            assert!(
                LocalSourceSnapshot::acquire(&dir, scope)
                    .is_err_and(|e| e.contains(SRC) && e.contains(flag))
            );
        }
        let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
        assert_eq!(staged.current_text(Path::new(SRC)), Some(ORIGINAL));
    }
    Ok(())
}

#[test]
fn intent_on_an_unborn_branch_has_working_bytes_but_no_index_text() -> Result<(), String> {
    let dir = unique_dir("snapshot-unborn-intent");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    git(&dir, &["init", "-q"])?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["add", "-N", SRC])?;
    for scope in [LocalScope::Worktree, LocalScope::Unstaged] {
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope)?;
        assert!(has_path(&snapshot.change_set().included_files, SRC));
        assert_eq!(snapshot.previous_text(Path::new(SRC)), None);
        assert_eq!(snapshot.current_text(Path::new(SRC)), Some(FIRST));
        assert!(!snapshot.analyze(None)?.cards.is_empty());
    }
    let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    assert_eq!(staged.current_text(Path::new(SRC)), None);
    assert!(staged.analyze(None)?.cards.is_empty());
    Ok(())
}

#[test]
fn intent_becoming_a_staged_empty_file_invalidates_the_old_snapshot() -> Result<(), String> {
    let dir = fresh_repo("snapshot-empty-intent")?;
    write(&dir, "new.rs", "")?;
    git(&dir, &["add", "-N", "new.rs"])?;
    let pending = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    let path = Path::new("new.rs");
    git(&dir, &["add", "new.rs"])?;
    let ready = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    assert!(pending.verify_current().is_err());
    assert_ne!(
        pending.change_set().identities.index_state,
        ready.change_set().identities.index_state
    );
    assert_eq!(pending.current_text(path), None);
    assert_eq!(ready.current_text(path), Some(""));
    git(&dir, &["rm", "--cached", SRC])?;
    git(&dir, &["add", "-N", SRC])?;
    let deletion = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    assert_eq!(deletion.previous_text(Path::new(SRC)), Some(ORIGINAL));
    assert_eq!(deletion.current_text(Path::new(SRC)), None);
    Ok(())
}

#[test]
fn link_placeholder_bytes_cannot_supply_source_or_supporting_tests() -> Result<(), String> {
    let dir = fresh_repo("snapshot-symlinks-disabled")?;
    git(&dir, &["config", "core.symlinks", "false"])?;
    write(&dir, "link.rs", FIRST)?;
    let id = git(&dir, &["hash-object", "-w", "link.rs"])?;
    git(
        &dir,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("120000,{id},link.rs"),
        ],
    )?;
    let link = Path::new("link.rs");
    assert!(dir.join(link).is_file());
    for scope in [LocalScope::Staged, LocalScope::Worktree] {
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope)?;
        assert_eq!(
            omitted_as(&snapshot.change_set().omitted_files, "link.rs"),
            Some(OmissionReason::NonRegularFile)
        );
        assert!(snapshot.current_text(link).is_none());
        assert!(snapshot.analyze(None)?.cards.is_empty());
    }
    git(&dir, &["commit", "-qm", "link"])?;
    let unchanged = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert!(unchanged.current_text(link).is_none());
    write(&dir, "link.rs", OTHER)?;
    let modified = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?;
    assert!(modified.current_text(link).is_none());
    assert!(modified.analyze(None)?.cards.is_empty());
    Ok(())
}

#[test]
fn stale_stat_metadata_is_never_refreshed_by_review() -> Result<(), String> {
    let dir = fresh_repo("snapshot-stat-cache")?;
    let blob = git(&dir, &["rev-parse", "HEAD:src/lib.rs"])?;
    let index = dir.join(".git/index");
    for scope in [
        LocalScope::Staged,
        LocalScope::Unstaged,
        LocalScope::Worktree,
    ] {
        // Clear stat information without modifying any blob or relying on
        // timestamp granularity. A normal git diff may now rewrite the index.
        git(
            &dir,
            &[
                "update-index",
                "--cacheinfo",
                &format!("100644,{blob},{SRC}"),
            ],
        )?;
        let before = fs::read(&index).map_err(|err| err.to_string())?;
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope)?;
        assert_eq!(snapshot.change_set().included_count(), 0);
        assert!(snapshot.change_set().completeness.is_complete());
        assert_eq!(snapshot.current_text(Path::new(SRC)), Some(ORIGINAL));
        assert!(snapshot.analyze(None)?.cards.is_empty());
        assert!(
            before == fs::read(&index).map_err(|err| err.to_string())?,
            "review rewrote the index"
        );
    }
    Ok(())
}

#[test]
fn cancelling_a_staged_edit_neither_replaces_the_index_nor_adds_a_change() -> Result<(), String> {
    let dir = fresh_repo("snapshot-stat-cancelled")?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["add", SRC])?;
    write(&dir, SRC, ORIGINAL)?;
    #[cfg(unix)]
    let inode = || {
        fs::metadata(dir.join(".git/index"))
            .map(|meta| std::os::unix::fs::MetadataExt::ino(&meta))
            .map_err(|err| err.to_string())
    };
    #[cfg(unix)]
    let before = inode()?;
    let combined = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(combined.change_set().included_count(), 0);
    assert_eq!(combined.current_text(Path::new(SRC)), Some(ORIGINAL));
    assert!(combined.analyze(None)?.cards.is_empty());
    #[cfg(unix)]
    assert_eq!(before, inode()?);
    let unstaged = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?;
    assert_eq!(unstaged.previous_text(Path::new(SRC)), Some(FIRST));
    assert_eq!(unstaged.current_text(Path::new(SRC)), Some(ORIGINAL));
    Ok(())
}

#[cfg(unix)]
#[test]
fn verifying_modified_paths_preserves_tabs_modes_and_crlf_changes() -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let dir = fresh_repo("snapshot-stat-real")?;
    git(&dir, &["config", "core.autocrlf", "false"])?;
    git(&dir, &["config", "core.filemode", "true"])?;
    let tab = "tabs\tin\nname.rs";
    write(&dir, tab, ORIGINAL)?;
    write(&dir, "mode.rs", ORIGINAL)?;
    git(&dir, &["add", "."])?;
    git(&dir, &["commit", "-qm", "more files"])?;
    write(&dir, tab, FIRST)?;
    write(&dir, SRC, &ORIGINAL.replace('\n', "\r\n"))?;
    fs::set_permissions(dir.join("mode.rs"), fs::Permissions::from_mode(0o755))
        .map_err(|err| err.to_string())?;
    for scope in [LocalScope::Unstaged, LocalScope::Worktree] {
        let snapshot = LocalSourceSnapshot::acquire(&dir, scope)?;
        let included = &snapshot.change_set().included_files;
        assert_eq!(included.len(), 3);
        for path in [SRC, tab, "mode.rs"] {
            assert!(has_path(included, path));
        }
        assert_eq!(snapshot.current_text(Path::new(tab)), Some(FIRST));
        assert!(!snapshot.analyze(None)?.cards.is_empty());
    }
    Ok(())
}

#[test]
fn restoring_a_rename_source_reviews_the_copy_exactly_once() -> Result<(), String> {
    let dir = fresh_repo("snapshot-rename-copy")?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["commit", "-qam", "unsafe operation"])?;
    let moved = "src/moved.rs";
    git(&dir, &["mv", SRC, moved])?;
    write(&dir, SRC, FIRST)?;
    let combined = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(combined.previous_text(Path::new(moved)), None);
    assert_eq!(combined.current_text(Path::new(moved)), Some(FIRST));
    assert_eq!(combined.previous_text(Path::new(SRC)), None);
    assert_eq!(combined.current_text(Path::new(SRC)), Some(FIRST));
    assert_eq!(combined.change_set().included_count(), 1);
    assert!(combined.change_set().renames.is_empty());
    let cards = combined.analyze(None)?.cards;
    assert!(!cards.is_empty());
    assert!(
        cards
            .iter()
            .all(|card| card.site.location.file == Path::new(moved))
    );
    git(&dir, &["add", SRC])?;
    let tracked = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(
        combined.change_set().identities.source_digest,
        tracked.change_set().identities.source_digest
    );
    let ids = |cards: &[unsafe_review_core::ReviewCard]| {
        cards.iter().map(|card| card.id.clone()).collect::<Vec<_>>()
    };
    assert_eq!(ids(&cards), ids(&tracked.analyze(None)?.cards));
    assert_eq!(tracked.change_set().included_count(), 1);
    git(&dir, &["rm", "--cached", SRC])?;
    write(&dir, SRC, OTHER)?;
    let changed = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert_eq!(changed.change_set().included_count(), 2);
    assert_eq!(changed.previous_text(Path::new(SRC)), Some(FIRST));
    assert_eq!(changed.current_text(Path::new(SRC)), Some(OTHER));
    assert_eq!(changed.previous_text(Path::new(moved)), None);
    Ok(())
}

#[test]
fn outer_edit_excludes_nested_unsafe_owner() -> Result<(), String> {
    let dir = fresh_repo("snapshot-owner")?;
    let text = format!("fn outer() {{\n    let n = 1;\n    {FIRST}    let m = 1;\n}}\n");
    write(&dir, SRC, &text)?;
    git(&dir, &["commit", "-qam", "nested"])?;
    write(&dir, SRC, &text.replace("= 1;", "= 2;"))?;
    let edited = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?;
    assert!(edited.analyze(None)?.cards.is_empty());
    write(&dir, SRC, &text.replace("first", "renamed"))?;
    let nested = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?;
    assert!(!nested.analyze(None)?.cards.is_empty());
    Ok(())
}

#[test]
fn files_marked_binary_preserve_real_edits_but_skip_cancelled_ones() -> Result<(), String> {
    let dir = fresh_repo("snapshot-binary-diff")?;
    write(&dir, ".gitattributes", "*.rs -diff\n")?;
    write(&dir, "other.rs", ORIGINAL)?;
    git(&dir, &["add", "."])?;
    git(&dir, &["commit", "-qm", "binary diff driver"])?;
    write(&dir, SRC, FIRST)?;
    git(&dir, &["add", SRC])?;
    write(&dir, SRC, ORIGINAL)?;
    write(&dir, "other.rs", OTHER)?;
    let combined = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    let files = &combined.change_set().included_files;
    assert_eq!(files.len(), 1);
    assert!(has_path(files, "other.rs"));
    assert!(!combined.analyze(None)?.cards.is_empty());
    Ok(())
}
