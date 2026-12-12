//! Working metadata and local owner selection at Git boundary cases.
use super::*;
use unsafe_review_core::{LocalScope, LocalSourceSnapshot};

const SRC: &str = "src/lib.rs";
const FIRST: &str = "pub unsafe fn read(ptr: *const u8) -> u8 { unsafe { *ptr } }\n";

#[test]
fn enclosing_declaration_can_start_on_the_same_line_as_a_nested_item() -> Result<(), String> {
    let dir = fresh_repo("snapshot-same-start")?;
    let simple = "pub unsafe fn outer() { fn inner() {}\n}\n";
    let edit = "pub unsafe fn outer() { fn inner() {}\n    let _ = 1;\n}\n";
    write(&dir, SRC, simple)?;
    git(&dir, &["commit", "-qam", "same line"])?;
    write(&dir, SRC, edit)?;
    git(&dir, &["add", SRC])?;
    write(&dir, SRC, simple)?;
    for (scope, added) in [(LocalScope::Staged, true), (LocalScope::Unstaged, false)] {
        let selected = LocalSourceSnapshot::acquire(&dir, scope)?;
        let output = selected.analyze(None)?;
        let card = output
            .cards
            .iter()
            .find(|card| card.id.0.contains("-outer-"))
            .ok_or_else(|| format!("missing outer card for {:?}", selected.change_set().scope))?;
        assert_eq!(card.site.changed, added);
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn unrelated_non_utf8_name_does_not_block_the_index() -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let dir = fresh_repo("snapshot-index-asset")?;
    let asset = dir.join(std::ffi::OsStr::from_bytes(b"asset-\xff.bin"));
    fs::write(&asset, b"\0").map_err(|err| err.to_string())?;
    git(&dir, &["add", "."])?;
    git(&dir, &["commit", "-qm", "asset"])?;
    git(&dir, &["config", "core.symlinks", "false"])?;
    write(&dir, SRC, FIRST)?;
    for scope in [
        LocalScope::Worktree,
        LocalScope::Unstaged,
        LocalScope::Staged,
    ] {
        if scope == LocalScope::Staged {
            git(&dir, &["add", SRC])?;
            write(&dir, "intent.rs", FIRST)?;
            git(&dir, &["add", "-N", "intent.rs"])?;
        }
        let selected = LocalSourceSnapshot::acquire(&dir, scope)?;
        assert_eq!(selected.current_text(Path::new(SRC)), Some(FIRST));
        assert!(!selected.analyze(None)?.cards.is_empty());
        selected.verify_current()?;
    }
    fs::write(&asset, b"\0\0").map_err(|err| err.to_string())?;
    // Additional working changes do not determine staged membership.
    let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
    let ScopeCompleteness::Partial { limitations } = &staged.change_set().completeness else {
        return Err("unverified unstaged inventory must be disclosed".into());
    };
    assert!(
        limitations
            .iter()
            .any(|limit| limit.detail.contains("could not be verified"))
    );
    assert!(!staged.analyze(None)?.cards.is_empty());
    assert!(LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged).is_err());
    // The same name must be rejected when it becomes a selected path.
    git(&dir, &["add", "-u"])?;
    assert!(
        LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)
            .is_err_and(|err| err.contains("UTF-8"))
    );
    Ok(())
}

#[test]
fn restored_checkout_compares_clean_bytes_but_retains_real_text() -> Result<(), String> {
    for (attr, changed) in [
        ("text eol=crlf", false),
        ("text eol=crlf -filter", false),
        ("-text", true),
    ] {
        let dir = fresh_repo("snapshot-restored-lines")?;
        git(&dir, &["config", "core.autocrlf", "false"])?;
        write(&dir, ".gitattributes", &format!("*.rs {attr}\n"))?;
        write(&dir, SRC, FIRST)?;
        git(&dir, &["add", "."])?;
        git(&dir, &["commit", "-qm", "line endings"])?;
        git(&dir, &["rm", "--cached", SRC])?;
        let crlf = FIRST.replace('\n', "\r\n");
        write(&dir, SRC, &crlf)?;
        let before = fs::read(dir.join(".git/index")).map_err(|err| err.to_string())?;
        let selected = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
        assert_eq!(
            selected.change_set().included_count(),
            usize::from(changed),
            "{attr}"
        );
        assert_eq!(selected.current_text(Path::new(SRC)), Some(crlf.as_str()));
        selected.verify_current()?;
        assert_eq!(
            fs::read(dir.join(".git/index")).map_err(|err| err.to_string())?,
            before
        );
        write(&dir, SRC, &crlf.replace("read(", "other("))?;
        assert!(selected.verify_current().is_err());
        let changed = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
        assert_eq!(changed.change_set().included_count(), 1);
        assert!(!changed.analyze(None)?.cards.is_empty());
    }
    Ok(())
}

#[test]
fn a_nested_edit_on_a_later_line_does_not_select_the_outer_declaration() -> Result<(), String> {
    let dir = fresh_repo("snapshot-shared-declaration")?;
    let before = "pub unsafe fn outer() { fn inner() {\n    let _ = 1;\n}\n}\n";
    write(&dir, SRC, before)?;
    git(&dir, &["commit", "-qam", "nested"])?;
    write(&dir, SRC, &before.replace("= 1", "= 2"))?;
    let selected = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    let output = selected.analyze(None)?;
    assert!(
        output
            .cards
            .iter()
            .all(|card| !card.id.0.contains("-outer-"))
    );
    Ok(())
}

#[test]
fn restored_line_endings_do_not_consume_a_file_budget() -> Result<(), String> {
    let dir = fresh_repo("snapshot-restored-cap")?;
    git(&dir, &["config", "core.autocrlf", "true"])?;
    git(&dir, &["rm", "--cached", SRC])?;
    write(&dir, SRC, "pub fn base() {}\r\n")?;
    write(&dir, "src/other.rs", FIRST)?;
    let set = discover_worktree(
        &dir,
        &repo_facts(&dir)?,
        &DiscoverOptions {
            file_cap: Some(1),
            ..DiscoverOptions::default()
        },
    )?;
    assert_eq!(set.included_count(), 1);
    assert_eq!(set.included_files[0].path, Path::new("src/other.rs"));
    assert!(set.omitted_files.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn restoration_does_not_run_a_clean_driver_on_untracked_text() -> Result<(), String> {
    let dir = fresh_repo("snapshot-no-clean-filter")?;
    write(&dir, ".gitattributes", "*.rs filter=probe text eol=crlf\n")?;
    git(&dir, &["add", ".gitattributes"])?;
    git(&dir, &["commit", "-qm", "attribute"])?;
    git(&dir, &["rm", "--cached", SRC])?;
    write(&dir, SRC, "pub fn base() {}\r\n")?;
    git(
        &dir,
        &["config", "filter.probe.clean", "touch filter-ran && cat"],
    )?;
    let selected = LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)?;
    assert!(!dir.join("filter-ran").exists());
    assert_eq!(selected.change_set().included_count(), 1);
    assert_eq!(
        selected.current_text(Path::new(SRC)),
        Some("pub fn base() {}\r\n")
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn working_queries_do_not_start_configured_filter_commands() -> Result<(), String> {
    for driver in ["clean", "process"] {
        let dir = fresh_repo("snapshot-tracked-filter")?;
        write(&dir, ".gitattributes", "*.rs filter=Fixture.Probe\n")?;
        git(&dir, &["add", ".gitattributes"])?;
        git(&dir, &["commit", "-qm", "attribute"])?;
        write(&dir, SRC, FIRST)?;
        git(&dir, &["add", SRC])?;
        write(&dir, SRC, "pub fn edited_again() {}\n")?;
        let command = if driver == "clean" {
            "touch driver-ran && cat"
        } else {
            "touch driver-ran && exit 1"
        };
        git(
            &dir,
            &["config", &format!("filter.Fixture.Probe.{driver}"), command],
        )?;
        git(&dir, &["config", "filter.Fixture.Probe.required", "true"])?;
        let before = fs::read(dir.join(".git/index")).map_err(|err| err.to_string())?;
        let staged = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?;
        assert_eq!(staged.current_text(Path::new(SRC)), Some(FIRST));
        assert!(
            !dir.join("driver-ran").exists(),
            "{driver} ran on a staged lookup"
        );
        for scope in [LocalScope::Unstaged, LocalScope::Worktree] {
            let view = LocalSourceSnapshot::acquire(&dir, scope)?;
            assert_eq!(
                view.current_text(Path::new(SRC)),
                Some("pub fn edited_again() {}\n")
            );
            assert!(
                !dir.join("driver-ran").exists(),
                "{driver} ran on a working lookup"
            );
        }
        assert_eq!(unsafe_review_core::worktree_dirty(&dir), Some(true));
        assert!(
            !dir.join("driver-ran").exists(),
            "{driver} ran on a status query"
        );
        assert_eq!(
            fs::read(dir.join(".git/index")).map_err(|err| err.to_string())?,
            before
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn stat_only_or_untracked_non_rust_assets_need_no_display_name() -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let dir = fresh_repo("stat-only-invalid-name")?;
    let asset = dir.join(std::ffi::OsStr::from_bytes(b"odd-\xff.asset"));
    fs::write(&asset, b"\0").map_err(|err| err.to_string())?;
    git(&dir, &["add", "."])?;
    git(&dir, &["commit", "-qm", "asset"])?;
    fs::File::open(&asset)
        .and_then(|file| file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1234000000)))
        .map_err(|err| err.to_string())?;
    write(&dir, SRC, FIRST)?;
    for extra in [false, true] {
        if extra {
            fs::write(
                dir.join(std::ffi::OsStr::from_bytes(b"untracked-\xff.tmp")),
                b"\0",
            )
            .map_err(|err| err.to_string())?;
        }
        for scope in [LocalScope::Unstaged, LocalScope::Worktree] {
            let selected = LocalSourceSnapshot::acquire(&dir, scope)?;
            assert_eq!(selected.change_set().included_count(), 1);
            assert_eq!(selected.current_text(Path::new(SRC)), Some(FIRST));
        }
    }
    fs::write(&asset, b"\0edit").map_err(|err| err.to_string())?;
    assert!(
        LocalSourceSnapshot::acquire(&dir, LocalScope::Worktree)
            .is_err_and(|e| e.contains("UTF-8"))
    );
    Ok(())
}

#[test]
fn direct_unsafe_declaration_edits_take_precedence_over_line_sharing() -> Result<(), String> {
    for before in [
        "pub fn outer() { fn inner() {}\n let _ = 1;\n}\n",
        "pub fn outer() { fn inner() {} }\n",
        "pub fn outer() {} pub fn inner() {}\n",
        "pub fn outer() {\n    fn inner() {}\n}\n",
    ] {
        let dir = fresh_repo("direct-declaration")?;
        write(&dir, SRC, before)?;
        git(&dir, &["commit", "-qam", "safe"])?;
        write(
            &dir,
            SRC,
            &before.replace("pub fn outer", "pub unsafe fn outer"),
        )?;
        git(&dir, &["add", SRC])?;
        let output = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?.analyze(None)?;
        assert!(
            output
                .cards
                .iter()
                .any(|card| card.id.0.contains("-outer-") && card.site.changed),
            "{before}"
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn nested_drivers_stay_idle_and_changed_gitlinks_remain_visible() -> Result<(), String> {
    for driver in ["clean", "process"] {
        let dir = fresh_repo("read-only-gitlink")?;
        let vendor = dir.join("vendor");
        write(&vendor, SRC, FIRST)?;
        write(&vendor, ".gitattributes", "*.rs filter=probe\n")?;
        git(&vendor, &["init", "-q"])?;
        git(&vendor, &["config", "user.email", "test@example.com"])?;
        git(&vendor, &["config", "user.name", "changeset-test"])?;
        git(&vendor, &["add", "."])?;
        git(&vendor, &["commit", "-qm", "nested"])?;
        let commit = git(&vendor, &["rev-parse", "HEAD"])?;
        write(
            &dir,
            ".gitmodules",
            "[submodule \"vendor\"]\npath = vendor\nurl = ./vendor\n",
        )?;
        git(&dir, &["add", ".gitmodules"])?;
        git(
            &dir,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{commit},vendor"),
            ],
        )?;
        git(&dir, &["commit", "-qm", "track submodule"])?;
        let command = if driver == "clean" {
            "touch driver-ran && cat"
        } else {
            "touch driver-ran && exit 1"
        };
        git(
            &vendor,
            &["config", &format!("filter.probe.{driver}"), command],
        )?;
        git(&vendor, &["config", "filter.probe.required", "true"])?;
        write(&vendor, SRC, &FIRST.replace("read", "peek"))?;
        let marker = vendor.join("driver-ran");
        for scope in [
            LocalScope::Staged,
            LocalScope::Unstaged,
            LocalScope::Worktree,
        ] {
            let view = LocalSourceSnapshot::acquire(&dir, scope)?;
            assert!(!marker.exists(), "{driver} ran inside a gitlink");
            assert!(view.current_text(Path::new("vendor/src/lib.rs")).is_none());
        }
        // Without inspecting the submodule, a clean parent cannot prove a clean tree.
        assert_eq!(unsafe_review_core::worktree_dirty(&dir), None);
        assert!(!marker.exists());
        git(&dir, &["config", "diff.ignoreSubmodules", "all"])?;
        let other = git(&dir, &["rev-parse", "HEAD"])?;
        git(
            &dir,
            &[
                "update-index",
                "--cacheinfo",
                &format!("160000,{other},vendor"),
            ],
        )?;
        for scope in [LocalScope::Staged, LocalScope::Unstaged] {
            let view = LocalSourceSnapshot::acquire(&dir, scope)?;
            assert_eq!(
                omitted_as(&view.change_set().omitted_files, "vendor"),
                Some(OmissionReason::NonRegularFile)
            );
            assert!(!marker.exists());
        }
    }
    Ok(())
}

#[test]
fn edits_inside_a_shared_line_select_only_the_modified_function() -> Result<(), String> {
    let dir = fresh_repo("shared-function-line")?;
    for before in [
        "pub unsafe fn outer() { fn inner() {\n    let _ = 1;\n}\n}\n",
        "pub unsafe fn outer() { fn inner() {} }\n",
        "pub unsafe fn outer() {} fn inner() {}\n",
        "pub unsafe fn outer() { fn inner() {}\n let _ = 1;\n}\n",
    ] {
        write(&dir, SRC, before)?;
        git(&dir, &["commit", "-qam", "shared"])?;
        for edit in ["fn other", "unsafe fn inner", "fn changed"] {
            write(&dir, SRC, &before.replace("fn inner", edit))?;
            let output = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?.analyze(None)?;
            let owners: Vec<_> = output
                .cards
                .iter()
                .filter_map(|card| card.site.owner.as_deref())
                .collect();
            assert!(
                !owners.contains(&"outer"),
                "unexpected outer on {before} => {edit}: {owners:?}"
            );
            if edit.starts_with("unsafe") {
                assert!(
                    owners.contains(&"inner"),
                    "missing nested declaration on {before}"
                );
                assert!(output.cards.iter().any(|c| c.site.changed));
            }
        }
    }
    Ok(())
}

#[test]
fn distinct_unsafe_declarations_on_the_same_line_survive_deduplication() -> Result<(), String> {
    let dir = fresh_repo("same-line-declarations")?;
    write(
        &dir,
        SRC,
        "pub unsafe fn outer() { unsafe fn inner() {} }\n",
    )?;
    git(&dir, &["add", SRC])?;
    let output = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?.analyze(None)?;
    let mut names: Vec<_> = output
        .cards
        .iter()
        .filter_map(|c| c.site.owner.as_deref())
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["inner", "outer"]);
    assert!(output.cards.iter().all(|c| c.site.changed));
    Ok(())
}
