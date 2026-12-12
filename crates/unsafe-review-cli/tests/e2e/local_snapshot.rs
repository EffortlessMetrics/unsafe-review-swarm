//! Exercise both front doors against real Git objects in a foreign checkout.
use super::*;

const STAGED: &str = "pub unsafe fn staged_read(p: *const u8) -> u8 {\n    unsafe { *p }\n}\n";

fn work_json(root: &Path, scope: &str) -> Result<Value, Box<dyn Error>> {
    let output = checked_output(
        work_binary()
            .arg("--root")
            .arg(root)
            .args([scope, "--json"]),
    )?;
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn scope_json(root: &Path, scope: &str) -> Result<Value, Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .args(["unsafe-review", "scope", "--root"])
            .arg(root)
            .args([scope, "--format", "json"]),
    )?;
    Ok(serde_json::from_slice::<Value>(&output.stdout)?["changeset"].clone())
}

#[test]
fn removing_a_staged_site_from_disk_keeps_the_index_cards_and_tasks() -> Result<(), Box<dyn Error>>
{
    let (_temp, root) = work_fixture_repo("snapshot foreign root")?;
    fs::write(root.join("src/lib.rs"), STAGED)?;
    run_git(&root, &["add", "src/lib.rs"])?;
    let original = work_json(&root, "--staged")?;
    let original_tasks = agent_index(&root, &["--staged"])?;
    assert_eq!(original["cards"].as_array().map(Vec::len), Some(2));
    assert_eq!(original_tasks["tasks"].as_array().map(Vec::len), Some(2));
    fs::write(root.join("src/lib.rs"), "pub fn on_disk() {}\n")?;
    let state = work_tree_state(&root)?;
    let before = fs::read(root.join(".git/index"))?;
    let selected = work_json(&root, "--staged")?;
    let tasks = agent_index(&root, &["--staged"])?;
    assert_eq!(selected["cards"], original["cards"]);
    assert_eq!(
        tasks["tasks"][0]["card_id"],
        original_tasks["tasks"][0]["card_id"]
    );
    let scope = scope_json(&root, "--staged")?;
    assert_eq!(scope["scope"], "staged");
    assert_eq!(selected["changeset"], scope);
    assert_eq!(tasks["changeset_digest"], scope["digest"]);
    assert_eq!(tasks["changeset"], scope);
    let human = checked_output(work_binary().arg("--root").arg(&root).arg("--staged"))?;
    let text = String::from_utf8(human.stdout)?;
    assert_contains(&text, scope["digest"].as_str().ok_or("no digest")?);
    assert_contains(&text, "staged_read");
    assert_eq!(fs::read(root.join(".git/index"))?, before);
    assert_eq!(work_tree_state(&root)?, state);
    for selected in ["--unstaged", "--worktree"] {
        assert_eq!(work_json(&root, selected)?["cards"], serde_json::json!([]));
    }
    Ok(())
}

#[test]
fn combined_review_analyzes_an_untracked_rust_file_with_spaces() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-untracked")?;
    fs::write(root.join("src/new module.rs"), STAGED)?;
    let combined = work_json(&root, "--worktree")?;
    let tasks = agent_index(&root, &["--worktree"])?;
    assert_eq!(combined["cards"][0]["site"]["file"], "src/new module.rs");
    assert_eq!(tasks["tasks"][0]["file"], "src/new module.rs");
    assert_eq!(combined["changeset"], scope_json(&root, "--worktree")?);
    for scope in ["--staged", "--unstaged"] {
        let excluded = work_json(&root, scope)?;
        assert_eq!(excluded["summary"]["cards"], 0);
        let pin = excluded["changeset"]["digest"]
            .as_str()
            .ok_or("missing scope")?;
        for mut command in [work_binary(), agent_binary()] {
            let report = checked_output(
                command
                    .arg("--root")
                    .arg(&root)
                    .args([scope, "--format", "human"]),
            )?;
            let human = String::from_utf8(report.stdout)?;
            assert_contains(&human, pin);
            assert_contains(&human, "src/new module.rs [untracked_excluded_by_scope]");
        }
        assert_eq!(
            excluded["changeset"]["omitted_files"][0]["path"],
            "src/new module.rs"
        );
    }
    Ok(())
}

#[test]
fn staged_static_test_evidence_comes_from_the_index() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-reach")?;
    fs::create_dir(root.join("tests"))?;
    fs::write(
        root.join("tests/exact.rs"),
        "#[test] fn hits() { staged_read(); }\n",
    )?;
    fs::write(root.join("src/new.rs"), STAGED)?;
    run_git(&root, &["add", "."])?;
    let expected = work_json(&root, "--staged")?;
    assert_eq!(expected["cards"][0]["related_tests"][0]["name"], "hits");
    fs::remove_file(root.join("tests/exact.rs"))?;
    fs::write(
        root.join("tests/ambient.rs"),
        "#[test] fn decoy() { staged_read(); }\n",
    )?;
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"other\"\n")?;
    let actual = work_json(&root.join("src"), "--staged")?;
    assert_eq!(actual["cards"], expected["cards"]);
    Ok(())
}

#[test]
fn deleting_a_guard_reselects_its_owner_without_calling_it_an_added_site()
-> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-guard")?;
    let guard = fs::read_to_string(fixture_root("nonnull_new_guard").join("src/lib.rs"))?;
    fs::write(root.join("src/lib.rs"), &guard)?;
    run_git(&root, &["add", "src/lib.rs"])?;
    fs::write(
        root.join("src/lib.rs"),
        guard.replace("    NonNull::new(ptr)?;\n", ""),
    )?;
    let staged = work_json(&root, "--staged")?;
    assert_eq!(staged["cards"][0]["coverage"]["guard_coverage"], "present");
    for scope in ["--unstaged", "--worktree"] {
        let selected = work_json(&root, scope)?;
        assert_eq!(selected["cards"][0]["site"]["owner"], "expose_nonnull");
        assert_eq!(
            selected["cards"][0]["coverage"]["guard_coverage"],
            "missing"
        );
        let tasks = agent_index(&root, &[scope])?;
        assert_eq!(tasks["scope"], &scope[2..]);
        assert_eq!(tasks["tasks"][0]["changed"], scope == "--worktree");
    }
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
    let full = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .args(["unsafe-review", "repo", "--root"])
            .arg(&root)
            .arg("--json"),
    )?;
    let repo: Value = serde_json::from_slice(&full.stdout)?;
    assert_eq!(repo["cards"][0]["id"], cards[0]["id"]);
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
    let full = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .args(["unsafe-review", "repo", "--root"])
            .arg(&root)
            .arg("--json"),
    )?;
    let repo: Value = serde_json::from_slice(&full.stdout)?;
    let all = repo["cards"].as_array().ok_or("missing full scan")?;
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

#[test]
fn unstaged_does_not_inherit_the_adjacent_staged_function() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-adjacent")?;
    fs::write(root.join("src/lib.rs"), STAGED)?;
    run_git(&root, &["add", "src/lib.rs"])?;
    fs::write(
        root.join("src/lib.rs"),
        format!("{STAGED}pub fn neighbor() {{}}\n"),
    )?;
    let selected = work_json(&root, "--unstaged")?;
    assert_eq!(selected["cards"], serde_json::json!([]));
    let staged = agent_index(&root, &["--staged"])?;
    assert_eq!(staged["scope"], "staged");
    assert_eq!(staged["tasks"].as_array().map(Vec::len), Some(2));
    Ok(())
}

#[cfg(unix)]
fn printed_command(command: &str) -> Result<Command, Box<dyn Error>> {
    let suffix = command
        .strip_prefix("unsafe-review ")
        .ok_or("packet prefix")?;
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(format!("exec \"$0\" {suffix}"))
        .arg(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
    Ok(cmd)
}

#[test]
fn grouped_sibling_commands_retain_the_staged_source() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("staged sibling 'quoted' root")?;
    let source = root.join("src/lib.rs");
    let fixture =
        include_str!("../../../../fixtures/target_feature_simd_dispatch_repetition/src/lib.rs");
    fs::write(&source, fixture)?;
    run_git(&root, &["add", "src/lib.rs"])?;
    fs::write(&source, format!("{}{fixture}", "\n".repeat(30)))?;
    let index = agent_index(&root, &["--staged"])?;
    let tasks = index["tasks"].as_array().ok_or("missing index")?;
    let pin = index["changeset_digest"].as_str().ok_or("missing digest")?;
    let id = tasks
        .iter()
        .filter_map(|task| task["card_id"].as_str())
        .find(|id| id.contains("sum-avx2"))
        .ok_or("missing grouped task")?;
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .args(["unsafe-review", "context", "--root"])
            .arg(&root)
            .args(["--staged", "--changeset", pin, id, "--json"]),
    )?;
    let packet: Value = serde_json::from_slice(&output.stdout)?;
    let members = packet["target_feature_group"]["underlying_cards"]
        .as_array()
        .ok_or("missing siblings")?;
    assert!(members.len() > 1);
    for member in members {
        let task = tasks
            .iter()
            .find(|t| t["card_id"] == member["card_id"])
            .ok_or("missing sibling task")?;
        let direct = task["packet_command"]
            .as_str()
            .ok_or("missing task command")?;
        let command = member["context_command"]
            .as_str()
            .ok_or("missing context command")?;
        assert_eq!(command, format!("{direct} --json"));
    }
    #[cfg(unix)]
    {
        let sibling = members
            .iter()
            .find(|m| m["card_id"] != id)
            .ok_or("missing sibling")?;
        let mut cmd = printed_command(sibling["context_command"].as_str().ok_or("command")?)?;
        let child: Value = serde_json::from_slice(&checked_output(&mut cmd)?.stdout)?;
        assert_eq!(child["card_id"], sibling["card_id"]);
        assert_eq!(child["changeset"], index["changeset"]);
        assert_eq!(child["analysis"]["scope"], "staged");
        assert!(
            child["context"]["line"]
                .as_u64()
                .is_some_and(|line| line < 30)
        );
        run_git(&root, &["add", "src/lib.rs"])?;
        let rejected = cmd.output()?;
        assert!(!rejected.status.success() && rejected.stdout.is_empty());
        assert_contains(&String::from_utf8(rejected.stderr)?, "stale changeset");
    }
    Ok(())
}

#[test]
fn staged_packet_and_explanation_are_bound_to_the_selected_bytes() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot packet with 'quotes' and spaces")?;
    let source = root.join("src/lib.rs");
    fs::write(&source, STAGED)?;
    run_git(&root, &["add", "src/lib.rs"])?;
    fs::write(&source, "pub fn worktree_only() {}\n")?;
    let tasks = agent_index(&root, &["--staged"])?;
    let id = tasks["tasks"][0]["card_id"].as_str().ok_or("absent card")?;
    let pin = tasks["changeset_digest"]
        .as_str()
        .ok_or("absent changeset")?;
    let packet = tasks["tasks"][0]["packet_command"]
        .as_str()
        .ok_or("absent packet")?;
    assert_contains(packet, "--staged --changeset");
    assert_contains(packet, pin);
    let command = |name: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
        cmd.args(["unsafe-review", name, "--root"])
            .arg(&root)
            .args(["--staged", "--changeset", pin, id]);
        cmd
    };
    let data = checked_output(&mut command("context"))?;
    let value: Value = serde_json::from_slice(&data.stdout)?;
    assert_eq!(value["changeset"]["digest"], pin);
    let detail = checked_output(&mut command("explain"))?;
    let text = String::from_utf8(detail.stdout)?;
    assert_contains(&text, "staged_read");
    assert_contains(&text, id);
    #[cfg(unix)]
    {
        // Run the actual printed command through the shell on a controlled
        // fixture; quoting and flag order are part of this contract.
        let handoff = checked_output(&mut printed_command(packet)?)?;
        let packet: Value = serde_json::from_slice(&handoff.stdout)?;
        assert_eq!(packet["changeset"]["digest"], pin);
    }
    run_git(&root, &["add", "src/lib.rs"])?;
    for name in ["context", "explain"] {
        let rejected = command(name).output()?;
        assert!(!rejected.status.success());
        assert!(rejected.stdout.is_empty());
        assert_contains(&String::from_utf8(rejected.stderr)?, "stale changeset");
    }
    Ok(())
}

#[test]
fn local_card_flags_reject_ambiguous_queries_before_analysis() -> Result<(), Box<dyn Error>> {
    let pin = format!("changeset-sha256:{}", "a".repeat(64));
    let cases = [
        (
            vec!["context", "--staged", "--worktree", "id"],
            "choose one",
        ),
        (
            vec!["explain", "--changeset", &pin, "id"],
            "requires a local scope",
        ),
        (
            vec!["context", "--staged", "--changeset", "short", "id"],
            "64 hex digits",
        ),
        (
            vec![
                "explain",
                "--staged",
                "--changeset",
                &pin,
                "--changeset",
                &pin,
                "id",
            ],
            "expected one",
        ),
        (
            vec![
                "context",
                "--worktree",
                "--file",
                "lib.rs",
                "--lines",
                "1-2",
            ],
            "requires a card id",
        ),
    ];
    for (args, message) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .args(args)
            .output()?;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert_contains(&String::from_utf8(output.stderr)?, message);
    }
    Ok(())
}

#[test]
fn review_root_is_independent_of_inherited_git_worktree_and_index() -> Result<(), Box<dyn Error>> {
    let (_a, other) = work_fixture_repo("snapshot-ambient")?;
    let (_b, selected) = work_fixture_repo("snapshot-root")?;
    fs::write(other.join("src/lib.rs"), STAGED)?;
    run_git(&other, &["add", "src/lib.rs"])?;
    let expected = work_json(&selected, "--staged")?;
    assert_eq!(expected["summary"]["cards"], 0);
    assert_eq!(work_json(&other, "--staged")?["summary"]["cards"], 2);
    for foreign_repo in [true, false] {
        let mut command = work_binary();
        command
            .arg("--root")
            .arg(&selected)
            .args(["--staged", "--json"]);
        if foreign_repo {
            command
                .env("GIT_DIR", other.join(".git"))
                .env("GIT_WORK_TREE", &other);
        } else {
            command
                .env("GIT_INDEX_FILE", other.join(".git/index"))
                .env("GIT_OBJECT_DIRECTORY", other.join(".git/objects"));
        }
        let output = checked_output(&mut command)?;
        let actual: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(
            actual["provenance"]["root_abs"],
            expected["provenance"]["root_abs"]
        );
        assert_eq!(actual["changeset"], expected["changeset"]);
        assert_eq!(actual["summary"]["cards"], 0);
    }
    Ok(())
}

#[test]
fn removing_attached_safety_docs_reselects_only_the_affected_api() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("snapshot-doc-deletion")?;
    let file = root.join("src/lib.rs");
    fs::write(
        &file,
        format!("/// # Safety\n/// p must be valid.\n{STAGED}"),
    )?;
    run_git(&root, &["add", "src/lib.rs"])?;
    fs::write(&file, STAGED)?;
    let review = work_json(&root, "--unstaged")?;
    assert_eq!(review["cards"][0]["site"]["owner"], "staged_read");
    assert_eq!(
        review["cards"][0]["coverage"]["contract_coverage"],
        "missing"
    );
    let tasks = agent_index(&root, &["--unstaged"])?;
    assert_eq!(tasks["tasks"][0]["changed"], false);
    // Removing an unrelated preceding function must not have the same effect.
    fs::write(&file, format!("pub fn other() {{}}\n{STAGED}"))?;
    run_git(&root, &["add", "src/lib.rs"])?;
    fs::write(&file, STAGED)?;
    assert_eq!(
        work_json(&root, "--unstaged")?["cards"],
        serde_json::json!([])
    );
    Ok(())
}

#[test]
fn closed_local_report_pipes_preserve_selection_exit_codes() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("local closed report pipe")?;
    fs::write(root.join("src/lib.rs"), STAGED)?;
    run_git(&root, &["add", "src/lib.rs"])?;
    let index = agent_index(&root, &["--staged"])?;
    let id = index["tasks"][0]["card_id"].as_str().ok_or("absent card")?;
    let pin = index["changeset_digest"].as_str().ok_or("missing digest")?;
    for args in [
        &["work", "--staged", "--json"][..],
        &["work", "--staged"],
        &["scope", "--staged", "--format", "json"],
        &["agent", "tasks", "--staged"],
        &["context", "--staged", "--changeset", pin, id],
        &["explain", "--staged", "--changeset", pin, id],
        &["work", "--help"],
        &["explain", "--help"],
        &["context", "--help"],
        &["agent", "--help"],
    ] {
        let (reader, writer) = std::io::pipe()?;
        drop(reader);
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .args(args)
            .current_dir(&root)
            .stdout(writer)
            .output()?;
        let error = String::from_utf8(output.stderr)?;
        assert!(output.status.success(), "{args:?} {error}");
        assert!(!error.contains("Broken pipe"), "{args:?} {error}");
    }
    Ok(())
}
