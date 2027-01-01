//! Local ownership, operation changes and stable identities across projections.
use super::*;

fn full_cards(root: &Path) -> Result<Vec<Value>, Box<dyn Error>> {
    let full = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .args(["unsafe-review", "repo", "--root"])
            .arg(root)
            .arg("--json"),
    )?;
    let mut repo: Value = serde_json::from_slice(&full.stdout)?;
    let cards = repo["cards"].as_array_mut().ok_or("missing full scan")?;
    Ok(std::mem::take(cards))
}

#[test]
fn same_size_guard_swap_binds_evidence_to_the_selected_source() -> Result<(), Box<dyn Error>> {
    fn source_digest(index: &Value) -> Result<&str, &'static str> {
        index["changeset"]["identities"]["source_digest"]
            .as_str()
            .ok_or("missing source digest")
    }

    let (_temp, root) = work_fixture_repo("snapshot-guard-operand")?;
    let file = root.join("src/lib.rs");
    let guarded = concat!(
        "use core::ptr::NonNull;\n",
        "pub fn checked(ptr: *mut u8, alt: *mut u8) -> Option<NonNull<u8>> {\n",
        "    NonNull::new(ptr)?;\n",
        "    // SAFETY: ptr must be non-null.\n",
        "    Some(unsafe { NonNull::new_unchecked(ptr) })\n",
        "}\n",
    );
    fs::write(&file, guarded)?;
    run_git(&root, &["add", "src/lib.rs"])?;
    // Keep the contract, operation, location and file size identical.
    let edited = guarded.replace("new(ptr)", "new(alt)");
    assert_eq!(edited.len(), guarded.len());
    fs::write(&file, &edited)?;
    let before = fs::read(root.join(".git/index"))?;

    let staged = agent_index(&root, &["--staged"])?;
    let unstaged = agent_index(&root, &["--unstaged"])?;
    let combined = agent_index(&root, &["--worktree"])?;
    assert_ne!(source_digest(&staged)?, source_digest(&unstaged)?);
    assert_eq!(source_digest(&unstaged)?, source_digest(&combined)?);
    assert_ne!(unstaged["changeset_digest"], combined["changeset_digest"]);

    let id = staged["tasks"][0]["card_id"]
        .as_str()
        .ok_or("missing card")?;
    let context = |scope: &str, pin: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
        cmd.args(["unsafe-review", "context", "--root"])
            .arg(&root)
            .args([scope, "--changeset", pin, id]);
        cmd
    };
    for (scope, index, action) in [
        ("--staged", &staged, "test"),
        ("--unstaged", &unstaged, "guard"),
        ("--worktree", &combined, "guard"),
    ] {
        let report = work_json(&root, scope)?;
        let card = &report["cards"][0];
        let task = &index["tasks"][0];
        let from_index = scope == "--staged";
        assert_eq!(report["cards"].as_array().map(Vec::len), Some(1), "{scope}");
        assert_eq!(index["tasks"].as_array().map(Vec::len), Some(1), "{scope}");
        assert_eq!(index["scope"], &scope[2..]);
        assert_eq!(index["changeset"]["scope"], index["scope"]);
        assert_eq!(card["id"], id);
        assert_eq!(task["card_id"], id);
        assert_eq!(task["changed"], scope != "--unstaged");
        let evidence = &card["obligation_evidence"][0];
        assert_eq!(evidence["key"], "non-null");
        assert_eq!(evidence["contract"]["present"], true);
        assert_eq!(evidence["discharge"]["present"], from_index, "{scope}");
        assert_eq!(evidence["witness"]["present"], false);
        assert_eq!(task["action_kind"], action, "{scope}");

        let pin = index["changeset_digest"].as_str().ok_or("missing digest")?;
        assert_eq!(index["changeset"]["digest"], pin);
        let output = checked_output(&mut context(scope, pin))?;
        let packet: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(packet["policy"], "advisory");
        assert_eq!(packet["card_id"], id);
        assert_eq!(packet["changeset"], report["changeset"]);
        assert_eq!(packet["changeset"], index["changeset"]);
        assert_eq!(packet["obligation_evidence"], card["obligation_evidence"]);
    }
    assert_eq!(fs::read(root.join(".git/index"))?, before);
    assert_eq!(fs::read_to_string(&file)?, edited);

    // The same card still exists after staging the edit. Its old pin must fail.
    run_git(&root, &["add", "src/lib.rs"])?;
    let current = agent_index(&root, &["--staged"])?;
    assert_eq!(current["tasks"][0]["card_id"], id);
    assert_eq!(source_digest(&current)?, source_digest(&combined)?);
    assert_ne!(current["changeset_digest"], staged["changeset_digest"]);
    let old = staged["changeset_digest"]
        .as_str()
        .ok_or("missing digest")?;
    let stale = context("--staged", old).output()?;
    assert!(!stale.status.success());
    assert!(stale.stdout.is_empty());
    assert_contains(&String::from_utf8(stale.stderr)?, "stale changeset");
    Ok(())
}

#[test]
fn scope_keeps_occurrence_numbers_before_applying_a_ledger() -> Result<(), Box<dyn Error>> {
    for (ledger, expiration) in [("baseline", "review_after"), ("suppressions", "expires")] {
        for separator in [" ", "\n\n"] {
            let (_temp, root) = work_fixture_repo("snapshot-occurrence")?;
            let file = root.join("src/lib.rs");
            let before = format!(
                "struct A; struct B;\nimpl A {{ fn read(p: *const u8) -> u8 {{ unsafe {{ *p }} }} }}{separator}impl B {{ fn read(p: *const u8) -> u8 {{ 0 }} }}\n"
            );
            fs::write(&file, &before)?;
            let original = full_cards(&root)?;
            assert_eq!(original.len(), 1);
            let known = original[0]["id"].as_str().ok_or("missing id")?;
            assert!(known.ends_with("-c1"));
            fs::create_dir_all(root.join("policy"))?;
            fs::write(
                root.join(format!("policy/unsafe-review-{ledger}.toml")),
                format!(
                    "[[entries]]\ncard_id = \"{known}\"\nowner = \"test\"\nreason = \"first site only\"\nevidence = \"test:existing\"\n{expiration} = \"2099-12-01\"\n"
                ),
            )?;
            run_git(&root, &["add", "src/lib.rs", "policy"])?;
            run_git(&root, &["commit", "-qm", "reviewed first occurrence"])?;
            fs::write(&file, before.replace(" 0 ", " unsafe { *p } "))?;
            let all = full_cards(&root)?;
            assert_eq!(all.len(), 2);
            let new_id = format!("{}2", known.strip_suffix('1').ok_or("ordinal")?);
            assert!(all.iter().any(|c| c["id"] == new_id));
            for scope in ["--unstaged", "--worktree", "--staged"] {
                if scope == "--staged" {
                    run_git(&root, &["add", "src/lib.rs"])?;
                }
                let work = work_json(&root, scope)?;
                let tasks = agent_index(&root, &[scope])?;
                assert_eq!(work["summary"]["cards"], 1);
                assert_eq!(work["cards"][0]["id"], new_id, "{ledger} {scope}");
                assert_eq!(work["summary"]["new_gaps"], 1);
                assert_eq!(tasks["tasks"][0]["card_id"], new_id);
                assert_eq!(tasks["tasks"][0]["changed"], true);
            }
        }
    }
    Ok(())
}

#[test]
fn closing_a_nested_function_on_an_operation_line_does_not_transfer_ownership()
-> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-owner-end")?;
    let file = root.join("src/lib.rs");
    let before = concat!(
        "fn read(p: *const u8) {\n",
        "    assert!(!p.is_null());\n",
        "    fn inner() -> u8 {\n",
        "        0 } let _ = unsafe { p.read() };\n",
        "}\n",
    );
    fs::write(&file, before)?;
    run_git(&root, &["commit", "-qam", "guard"])?;
    fs::write(&file, before.replace("    assert!(!p.is_null());\n", ""))?;
    let repo = full_cards(&root)?;
    assert_eq!(repo.len(), 1);
    assert_eq!(repo[0]["site"]["owner"], "read");
    for scope in ["--unstaged", "--worktree", "--staged"] {
        if scope == "--staged" {
            run_git(&root, &["add", "src/lib.rs"])?;
        }
        let work = work_json(&root, scope)?;
        let tasks = agent_index(&root, &[scope])?;
        assert_eq!(work["summary"]["cards"], 1);
        assert_eq!(tasks["tasks"][0]["card_id"], repo[0]["id"]);
        assert_eq!(tasks["tasks"][0]["changed"], false);
    }
    fs::write(&file, before.replace("0 }", "1 }"))?;
    assert_eq!(
        work_json(&root, "--worktree")?["cards"],
        serde_json::json!([])
    );
    Ok(())
}

#[test]
fn unsafe_declaration_sharing_a_line_reaches_work_and_tasks() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-shared-line")?;
    let file = root.join("src/lib.rs");
    let before = "pub fn outer() { fn inner() {}\n let _ = 1;\n}\n";
    fs::write(&file, before)?;
    run_git(&root, &["commit", "-qam", "safe"])?;
    fs::write(&file, before.replace("pub fn", "pub unsafe fn"))?;
    for scope in ["--unstaged", "--worktree", "--staged"] {
        if scope == "--staged" {
            run_git(&root, &["add", "src/lib.rs"])?;
        }
        let tasks = agent_index(&root, &[scope])?;
        let work = work_json(&root, scope)?;
        assert_eq!(tasks["tasks"][0]["changed"], true, "{scope}");
        assert_eq!(work["cards"][0]["site"]["owner"], "outer", "{scope}");
        assert_eq!(
            tasks["tasks"][0]["card_id"], work["cards"][0]["id"],
            "{scope}"
        );
    }
    Ok(())
}

#[test]
fn shortening_an_unsafe_declaration_still_selects_its_exact_node() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-shortened")?;
    let file = root.join("src/lib.rs");
    let before = concat!(
        "pub unsafe fn first() {}\n",
        "#[inline] pub unsafe fn second() {} unsafe fn sibling() {}\r\n",
        "pub unsafe fn outer() { unsafe fn inner() {} }\n",
        "pub unsafe fn enclosing() { unsafe fn next() {} }\n",
        "pub unsafe fn fifth(p: usize) {}\n",
        "pub unsafe fn read() {\n    assert!(false); fn helper() {}\n}\n",
    );
    run_git(&root, &["config", "core.autocrlf", "false"])?;
    fs::write(&file, before)?;
    run_git(&root, &["commit", "-qam", "before"])?;
    fs::write(
        &file,
        before
            .replace("first", "firs")
            .replace("second", "sec")
            .replace("inner", "inn")
            .replace("enclosing", "enclos")
            .replace("p: usize", "")
            .replace("assert!(false); ", ""),
    )?;
    for scope in ["--unstaged", "--worktree", "--staged"] {
        if scope == "--staged" {
            run_git(&root, &["add", "src/lib.rs"])?;
        }
        let work = work_json(&root, scope)?;
        let index = agent_index(&root, &[scope])?;
        assert_eq!(work["changeset"], index["changeset"]);
        let tasks = index["tasks"].as_array().ok_or("missing tasks")?;
        let cards = work["cards"].as_array().ok_or("missing cards")?;
        let mut names = Vec::new();
        for card in cards {
            let name = card["site"]["owner"].as_str().ok_or("missing owner")?;
            names.push(name);
            let task = tasks
                .iter()
                .find(|task| task["card_id"] == card["id"])
                .ok_or("missing task")?;
            assert_eq!(task["changed"], name != "read", "{name} in {scope}");
        }
        names.sort_unstable();
        assert_eq!(
            names,
            ["enclos", "fifth", "firs", "inn", "read", "sec"],
            "{scope}"
        );
        assert_eq!(tasks.len(), names.len());
    }
    Ok(())
}

#[test]
fn unequal_replacements_preserve_the_exact_surviving_declaration() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-surviving-declaration")?;
    let file = root.join("src/lib.rs");
    for (before, after, name, line, changed) in [
        (
            "pub unsafe fn first() {}\nfn helper() {}\n",
            "pub unsafe fn firs() {}\n",
            "firs",
            1,
            true,
        ),
        (
            "pub unsafe fn read(p: *const u8) {\n    assert!(!p.is_null());\n}\n",
            "pub unsafe fn read(p: *const u8) {}\n",
            "read",
            1,
            false,
        ),
        (
            "pub unsafe fn read() {\n    unsafe fn read() {\n        assert!(false);\n        let _ = 2;\n    }\n}\n",
            "pub unsafe fn read() {\n    unsafe fn read() {\n        let _ = 2;\n    }\n}\n",
            "read",
            2,
            false,
        ),
    ] {
        fs::write(&file, before)?;
        run_git(&root, &["commit", "-qam", "before"])?;
        fs::write(&file, after)?;
        for scope in ["--unstaged", "--worktree", "--staged"] {
            if scope == "--staged" {
                run_git(&root, &["add", "src/lib.rs"])?;
            }
            let work = work_json(&root, scope)?;
            let index = agent_index(&root, &[scope])?;
            assert_eq!(work["changeset"], index["changeset"]);
            let cards = work["cards"].as_array().ok_or("missing cards")?;
            let tasks = index["tasks"].as_array().ok_or("missing tasks")?;
            assert_eq!(cards.len(), 1, "{scope} {after}");
            assert_eq!(tasks.len(), 1, "{scope} {after}");
            assert_eq!(cards[0]["site"]["owner"], name);
            assert_eq!(cards[0]["site"]["line"], line);
            assert_eq!(tasks[0]["card_id"], cards[0]["id"]);
            assert_eq!(tasks[0]["changed"], changed, "{scope} {after}");
        }
    }
    Ok(())
}

#[test]
fn an_operation_after_a_nested_function_keeps_its_enclosing_owner() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-operation-owner")?;
    let file = root.join("src/lib.rs");
    let before = concat!(
        "pub fn read(p: *const u8) -> u8 {\n",
        "    assert!(!p.is_null());\n",
        "    fn helper() {} unsafe { *p }\n",
        "}\n",
    );
    fs::write(&file, before)?;
    run_git(&root, &["add", "src/lib.rs"])?;
    fs::write(&file, before.replace("    assert!(!p.is_null());\n", ""))?;
    let work = work_json(&root, "--unstaged")?;
    let tasks = agent_index(&root, &["--unstaged"])?;
    let cards = work["cards"].as_array().ok_or("missing cards")?;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["site"]["owner"], "read");
    assert_eq!(tasks["tasks"][0]["changed"], false);
    assert_eq!(tasks["tasks"][0]["card_id"], cards[0]["id"]);
    let all = full_cards(&root)?;
    assert_eq!(all[0]["id"], cards[0]["id"]);
    // Editing just the helper must not pull the surviving read back in.
    fs::write(&file, before.replace("helper", "other"))?;
    assert_eq!(
        work_json(&root, "--unstaged")?["cards"],
        serde_json::json!([])
    );
    Ok(())
}

#[test]
fn adding_a_function_to_an_existing_file_introduces_its_operations() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-added-function")?;
    let file = root.join("src/lib.rs");
    let old = "pub fn old() {}\n";
    fs::write(&file, old)?;
    run_git(&root, &["add", "src/lib.rs"])?;
    fs::write(&file, format!("{old}{STAGED}"))?;
    let index = agent_index(&root, &["--unstaged"])?;
    let tasks = index["tasks"].as_array().ok_or("missing tasks")?;
    assert_eq!(tasks.len(), 2);
    assert!(tasks.iter().all(|t| t["changed"] == true));
    Ok(())
}

#[test]
fn deleting_bytes_can_introduce_a_parsed_operation() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-activated-operation")?;
    let file = root.join("src/lib.rs");
    let before = concat!(
        "pub fn uncomment(p: *const u8) {\n    // unsafe { let _ = *p; }\n}\n",
        "pub fn change(p: *const u8, p2: *const u8) -> u8 {\n    unsafe { *p2 }\n}\n",
    );
    fs::write(&file, before)?;
    run_git(&root, &["commit", "-qam", "before"])?;
    fs::write(&file, before.replace("// ", "").replace("*p2", "*p"))?;
    for scope in ["--unstaged", "--worktree", "--staged"] {
        if scope == "--staged" {
            run_git(&root, &["add", "src/lib.rs"])?;
        }
        let work = work_json(&root, scope)?;
        let index = agent_index(&root, &[scope])?;
        let tasks = index["tasks"].as_array().ok_or("missing tasks")?;
        assert_eq!(tasks.len(), 2, "{scope}");
        assert_eq!(work["summary"]["new_gaps"], 2, "{scope}");
        assert!(tasks.iter().all(|t| t["changed"] == true));
    }
    Ok(())
}

#[test]
fn same_family_operations_do_not_hide_an_edited_owner() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-shared-operations")?;
    let file = root.join("src/lib.rs");
    let before = concat!(
        "fn a(p: *const u8) -> u8 { unsafe { *p } } fn b(q: *const u8) -> u8 { 0 }\n",
        "fn outer(q: *const u8) -> u8 {\n",
        "    fn inner(p: *const u8) -> u8 { unsafe { *p } } 0\n",
        "}\n",
    );
    fs::write(&file, before)?;
    run_git(&root, &["commit", "-qam", "before"])?;
    fs::write(&file, before.replace(" 0", " unsafe { *q }"))?;
    let all = full_cards(&root)?;
    assert_eq!(all.len(), 4);
    for scope in ["--unstaged", "--worktree", "--staged"] {
        if scope == "--staged" {
            run_git(&root, &["add", "src/lib.rs"])?;
        }
        let work = work_json(&root, scope)?;
        let index = agent_index(&root, &[scope])?;
        let cards = work["cards"].as_array().ok_or("missing cards")?;
        let tasks = index["tasks"].as_array().ok_or("missing tasks")?;
        assert_eq!(tasks.len(), 2, "{scope}");
        assert_eq!(cards.len(), 2, "{scope}");
        for name in ["b", "outer"] {
            let card = cards
                .iter()
                .find(|c| c["site"]["owner"] == name)
                .ok_or("missing owner")?;
            assert_eq!(card["site"]["snippet"], "*q");
            assert!(all.iter().any(|c| c["id"] == card["id"]));
            assert!(
                tasks
                    .iter()
                    .any(|t| t["card_id"] == card["id"] && t["changed"] == true)
            );
        }
    }
    Ok(())
}
