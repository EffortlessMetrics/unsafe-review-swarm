//! Disambiguate direct edits, adjacent items and nested declarations.
use super::*;
use unsafe_review_core::{LocalScope, LocalSourceSnapshot};

const SRC: &str = "src/lib.rs";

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

#[test]
fn an_attribute_on_an_outer_signature_does_not_attach_it_to_the_inner_item() -> Result<(), String> {
    let dir = fresh_repo("snapshot-inline-attribute")?;
    for before in [
        "#[inline] pub fn outer() {\n fn inner() {}\n}\n",
        "#[inline] pub fn outer() {}\nunsafe fn other() {}\n",
        "#[inline]\npub fn outer() {\n fn inner() {}\n}\n",
    ] {
        write(&dir, SRC, before)?;
        git(&dir, &["commit", "-qam", "attribute"])?;
        write(
            &dir,
            SRC,
            &before.replace("pub fn outer", "pub unsafe fn outer"),
        )?;
        git(&dir, &["add", SRC])?;
        let result = LocalSourceSnapshot::acquire(&dir, LocalScope::Staged)?.analyze(None)?;
        let names = result
            .cards
            .iter()
            .map(|card| card.site.owner.as_deref())
            .collect::<Vec<_>>();
        assert_eq!(names, [Some("outer")], "{before}");
        assert!(result.cards[0].site.changed);
    }
    Ok(())
}

#[test]
fn a_guard_removed_immediately_before_a_nested_item_keeps_the_original_owner() -> Result<(), String>
{
    let dir = fresh_repo("snapshot-inline-guard")?;
    for prefix in ["\n    ", " "] {
        let before = format!(
            "pub unsafe fn read(p: *const u8) -> u8 {{{prefix}assert!(!p.is_null()); fn helper() {{}}\n    unsafe {{ *p }}\n}}\n"
        );
        write(&dir, SRC, &before)?;
        git(&dir, &["commit", "-qam", "guard"])?;
        write(&dir, SRC, &before.replace("assert!(!p.is_null()); ", ""))?;
        for scope in [
            LocalScope::Unstaged,
            LocalScope::Worktree,
            LocalScope::Staged,
        ] {
            if matches!(scope, LocalScope::Staged) {
                git(&dir, &["add", SRC])?;
            }
            let result = LocalSourceSnapshot::acquire(&dir, scope)?.analyze(None)?;
            assert_eq!(result.cards.len(), 2, "{before}");
            assert!(result.cards.iter().all(|card| !card.site.changed));
        }
    }
    Ok(())
}

#[test]
fn mixed_line_endings_never_widen_an_edit_across_a_shared_line() -> Result<(), String> {
    let dir = fresh_repo("snapshot-shared-crlf")?;
    git(&dir, &["config", "core.autocrlf", "false"])?;
    for original in [
        "pub unsafe fn outer() { fn inner() {} }",
        "pub fn inner() {} pub unsafe fn outer() {}",
        "pub unsafe fn outer() { fn café() {} }",
    ] {
        for (old, new) in [("\n", "\r\n"), ("\r\n", "\n")] {
            write(&dir, SRC, &format!("{original}{old}"))?;
            git(&dir, &["commit", "-qam", "start"])?;
            let renamed = original
                .replace("inner", "renamed")
                .replace("café", "caffè");
            write(&dir, SRC, &format!("{renamed}{new}"))?;
            let output = LocalSourceSnapshot::acquire(&dir, LocalScope::Unstaged)?.analyze(None)?;
            assert!(
                output.cards.is_empty(),
                "unexpected selection on {original}"
            );
        }
    }
    Ok(())
}
