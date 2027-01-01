use serde_json::Value;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

#[path = "e2e/local_snapshot.rs"]
mod local_snapshot;

#[test]
fn cargo_subcommand_alias_runs_check_json() -> Result<(), Box<dyn Error>> {
    let fixture = fixture_root("raw_pointer_alignment");
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("check")
            .arg("--root")
            .arg(&fixture)
            .arg("--diff")
            .arg(fixture.join("change.diff"))
            .arg("--format")
            .arg("json"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    let value: Value = serde_json::from_str(&stdout)?;

    assert_eq!(value["schema_version"], "0.2");
    assert_eq!(value["tool"], "unsafe-review");
    assert_eq!(value["scope"], "diff");
    assert_eq!(value["summary"]["cards"], 1);
    assert_eq!(value["cards"][0]["class"], "guard_missing");
    assert_eq!(value["cards"][0]["operation_family"], "raw_pointer_read");

    Ok(())
}

#[test]
fn build_commit_follows_branch_updates_without_source_changes() -> Result<(), Box<dyn Error>> {
    // Exercise Cargo's real rerun decisions with the CLI build script but
    // without rebuilding the workspace or touching the caller's Git refs.
    let temp = TempDir::new("unsafe-review-build-commit")?;
    let root = temp.path();
    let package = root.join("nested");
    fs::create_dir_all(package.join("src"))?;
    fs::write(
        package.join("Cargo.toml"),
        "[package]\nname = 'identity-probe'\nversion = '0.0.0'\nedition = '2024'\n",
    )?;
    fs::write(package.join("build.rs"), include_str!("../build.rs"))?;
    fs::write(
        package.join("src/main.rs"),
        r#"fn main() { println!("{}", env!("UNSAFE_REVIEW_BUILD_COMMIT")); }"#,
    )?;
    run_git(root, &["init", "-q"])?;
    run_git(root, &["config", "user.email", "build@example.test"])?;
    run_git(root, &["config", "user.name", "build test"])?;
    run_git(root, &["config", "commit.gpgsign", "false"])?;
    let check_commit = || -> Result<(), Box<dyn Error>> {
        let built = checked_output(
            Command::new(env!("CARGO"))
                .current_dir(&package)
                .env("CARGO_TARGET_DIR", root.join("target"))
                .args(["run", "--offline", "--quiet"]),
        )?;
        assert_eq!(
            String::from_utf8(built.stdout)?.trim(),
            run_git(root, &["rev-parse", "HEAD"])?
        );
        Ok(())
    };
    run_git(root, &["add", "nested"])?;
    run_git(root, &["commit", "-qm", "initial"])?;
    check_commit()?;
    run_git(root, &["commit", "--allow-empty", "-qm", "loose"])?;
    check_commit()?;
    run_git(root, &["pack-refs", "--all"])?;
    check_commit()?;
    run_git(root, &["commit", "--allow-empty", "-qm", "after packing"])?;
    check_commit()
}

#[test]
fn cargo_subcommand_alias_writes_pr_summary_artifact() -> Result<(), Box<dyn Error>> {
    let fixture = fixture_root("raw_pointer_alignment");
    let temp = TempDir::new("unsafe-review-cargo-alias-e2e")?;
    let summary_path = temp.path().join("nested").join("pr-summary.md");

    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("check")
            .arg("--root")
            .arg(&fixture)
            .arg("--diff")
            .arg(fixture.join("change.diff"))
            .arg("--format")
            .arg("pr-summary")
            .arg("--out")
            .arg(&summary_path),
    )?;

    assert_eq!(String::from_utf8(output.stdout)?.trim(), "");
    let summary = fs::read_to_string(summary_path)?;
    assert!(summary.contains("# unsafe-review PR summary"));
    assert!(summary.contains("## Card table"));
    assert!(summary.contains("`guard_missing`"));
    assert!(summary.contains("`raw_pointer_read`"));
    assert!(summary.contains("## Trust boundary"));

    Ok(())
}

#[test]
fn first_pr_stdout_points_to_top_card_handoff() -> Result<(), Box<dyn Error>> {
    let fixture = fixture_root("raw_pointer_alignment");
    let diff_path = fixture.join("change.diff");
    let temp = TempDir::new("unsafe-review-first-pr-stdout-e2e")?;
    let out_dir = temp.path().join("review-kit");

    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("first-pr")
            .arg("--root")
            .arg(&fixture)
            .arg("--diff")
            .arg(&diff_path)
            .arg("--out-dir")
            .arg(&out_dir),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    assert!(
        stdout.starts_with("unsafe-review first-pr\n"),
        "first-pr stdout must start with the invoked command label: {stdout}"
    );
    assert_contains(&stdout, "unsafe-review wrote an advisory PR bundle.");
    // Artifact paths in console output are normalised to forward slashes on all
    // platforms; compare against the normalised form.
    assert_contains(
        &stdout,
        &format!("- Artifact directory: {}", path_display_fwd(&out_dir)),
    );
    assert_contains(&stdout, "Open:");
    assert_contains(&stdout, &path_display_fwd(&out_dir.join("pr-summary.md")));
    assert_contains(&stdout, "Agent repair queue:");
    assert_contains(
        &stdout,
        &format!(
            "{} (copy-only; unsafe-review did not run an agent)",
            path_display_fwd(&out_dir.join("repair-queue.json"))
        ),
    );
    assert_contains(&stdout, "Top card:");
    assert_contains(&stdout, "src/lib.rs:8 `raw_pointer_read`");
    assert_contains(&stdout, "Class: `guard_missing`");
    assert_contains(&stdout, "Missing: guard, witness");
    assert_contains(
        &stdout,
        "- Reviewer comments: 1 selected, 0 omitted; top card selected because guard_coverage: missing — actionable high-priority card",
    );
    assert_contains(&stdout, "- Additional reviewer actions: none");
    let cards: Value = serde_json::from_str(&fs::read_to_string(out_dir.join("cards.json"))?)?;
    let card_id = cards["cards"][0]["id"]
        .as_str()
        .ok_or("missing cards[0].id")?;
    let canonical_repro = cards["cards"][0]["confirmation_cue"]["minimal_repro"]["steps"][0]
        .as_str()
        .ok_or("missing canonical minimal repro cue")?;
    assert!(canonical_repro.contains(card_id));
    assert_contains(
        &stdout,
        "Minimal repro cue: Confirm this card still maps to",
    );
    assert_not_contains(
        &stdout,
        &format!("Minimal repro cue: Confirm ReviewCard `{card_id}`"),
    );
    let rendered_root = rendered_shell_path(&fixture);
    let rendered_diff = rendered_shell_path(&diff_path);
    assert_contains(
        &stdout,
        &format!("Explain top card:\n  unsafe-review explain --root {rendered_root} {card_id}"),
    );
    assert_contains(
        &stdout,
        "Verify: Build/run `cargo +nightly miri test read_header` first",
    );
    let selected_actions = stdout
        .lines()
        .skip_while(|line| !line.starts_with("- Additional reviewer actions:"))
        .take(1)
        .collect::<Vec<_>>();
    assert_eq!(
        selected_actions,
        vec!["- Additional reviewer actions: none"]
    );
    assert_contains(&stdout, "Explain top card:");
    let top_card = stdout
        .lines()
        .skip_while(|line| *line != "Top card:")
        .take_while(|line| !line.starts_with("- Additional reviewer actions:"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_contains(&top_card, "Route:");
    assert_contains(&top_card, "Next:");
    assert_contains(&top_card, "Hypothesis:");
    assert_contains(&top_card, "Verify:");
    assert_contains(&top_card, "Minimal repro cue:");
    assert_contains(&top_card, "Limitation: Minimal repro cue only;");
    assert_not_contains(&top_card, "Confirmation step:");
    assert_not_contains(&top_card, "    - Confirm ReviewCard");
    assert_order(&stdout, "Top card:", "Additional reviewer actions: none");
    assert_order(
        &stdout,
        "Additional reviewer actions: none",
        "Secondary handoffs:",
    );
    assert_contains(
        &stdout,
        &format!("unsafe-review explain --root {rendered_root}"),
    );
    assert_contains(&stdout, "Agent packet:");
    assert_contains(
        &stdout,
        &format!("unsafe-review context --root {rendered_root}"),
    );
    assert_contains(&stdout, "--json");
    assert_contains(&stdout, "receipts:");
    assert_contains(
        &stdout,
        &format!(
            "receipts: unsafe-review receipt audit --root {rendered_root} --diff {rendered_diff} --format markdown"
        ),
    );
    assert_contains(&stdout, "receipts: unsafe-review receipt audit --root");
    assert_contains(
        &stdout,
        &format!(
            "policy: {} (ReviewCard-only; manual candidates excluded)",
            path_display_fwd(&out_dir.join("policy-report.md"))
        ),
    );
    assert_contains(&stdout, "baseline new:");
    assert_contains(
        &stdout,
        &format!(
            "baseline new: unsafe-review baseline init --root {} (clean base/default branch only; records pre-existing debt)",
            rendered_root
        ),
    );
    assert_contains(
        &stdout,
        "clean base/default branch only; records pre-existing debt",
    );
    assert_contains(&stdout, "Manual candidates:");
    assert_contains(
        &stdout,
        &format!(
            "none (advisory sidecars: {}, {}, {}; not analyzer ReviewCards; no agent or tokmd run)",
            path_display_fwd(&out_dir.join("manual-candidates.json")),
            path_display_fwd(&out_dir.join("manual-repair-queue.json")),
            path_display_fwd(&out_dir.join("tokmd-packets.json")),
        ),
    );
    assert!(
        !stdout.contains("Manual candidate queue preview:"),
        "zero manual candidates should not print a queue preview:\n{stdout}"
    );
    assert_order(&stdout, "Top card:", "Secondary handoffs:");
    assert_order(&stdout, "receipts:", "policy:");
    assert_order(&stdout, "policy:", "baseline new:");
    assert_order(&stdout, "baseline new:", "Manual candidates:");
    assert_order(&stdout, "Manual candidates:", "Artifacts:");
    assert_contains(
        &stdout,
        &format!(
            "Artifacts: 18 files indexed by {} and {}; inspect review-kit.json for the complete bundle inventory",
            path_display_fwd(&out_dir.join("review-kit.json")),
            path_display_fwd(&out_dir.join("unsafe-review-gate.json")),
        ),
    );
    assert_not_contains(&stdout, &path_display_fwd(&out_dir.join("cards.json")));
    assert_not_contains(
        &stdout,
        &path_display_fwd(&out_dir.join("github-summary.md")),
    );
    assert_not_contains(
        &stdout,
        &path_display_fwd(&out_dir.join("comment-plan.json")),
    );
    assert_not_contains(
        &stdout,
        &path_display_fwd(&out_dir.join("receipt-audit.md")),
    );
    assert_contains(&stdout, "Trust boundary:");
    assert_contains(&stdout, "static unsafe contract review only");
    assert_contains(
        &stdout,
        "Trust boundary: static unsafe contract review only; not memory-safety proof, not UB-free status, not Miri-clean status, and not a site-execution claim unless a matching witness receipt says so; unsafe-review did not run witnesses, post comments, edit source, or enforce blocking policy.",
    );
    assert_contains(&stdout, "not memory-safety proof");
    assert_contains(
        &stdout,
        "unsafe-review did not run witnesses, post comments, edit source, or enforce blocking policy.",
    );

    Ok(())
}

#[test]
fn pr_alias_with_explicit_flags_produces_same_bundle_as_first_pr() -> Result<(), Box<dyn Error>> {
    // `pr` with explicit --root/--diff behaves identically to `first-pr` with
    // those flags (no auto-detection path because explicit flags are supplied).
    let fixture = fixture_root("raw_pointer_alignment");
    let temp = TempDir::new("unsafe-review-pr-alias-e2e")?;
    let out_dir = temp.path().join("pr-alias-review-kit");

    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("pr")
            .arg("--root")
            .arg(&fixture)
            .arg("--diff")
            .arg(fixture.join("change.diff"))
            .arg("--out-dir")
            .arg(&out_dir),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    // `pr` produces the same advisory bundle while presenting a bounded,
    // action-first front panel for the command the user typed.
    assert!(
        stdout.starts_with("unsafe-review pr\n"),
        "pr stdout must start with the invoked command label: {stdout}"
    );
    assert_contains(&stdout, "Result: advisory");
    assert_contains(&stdout, "Scope: diff; scan status: complete;");
    assert_contains(
        &stdout,
        "Movement: new 1 | worsened 0 | improved 0 | resolved 0 | inherited 0",
    );
    assert_contains(&stdout, "Reviewer actions: selected 1, omitted 0");
    assert_contains(
        &stdout,
        "Top action: src/lib.rs:8 raw_pointer_read [guard_missing]",
    );
    assert_contains(&stdout, "Missing: guard, witness");
    assert_contains(&stdout, "Explain: unsafe-review explain --root");
    assert_contains(&stdout, "Agent packet: unsafe-review context --root");
    assert_contains(&stdout, "Bundle:");
    assert_contains(
        &stdout,
        "Trust: static unsafe contract review only; not memory-safety proof, not UB-free status, not Miri-clean status, and not a site-execution claim unless a matching witness receipt says so; unsafe-review did not run witnesses, post comments, edit source, or enforce blocking policy.",
    );
    assert!(
        stdout.lines().count() <= 20,
        "pr front panel should remain bounded; got {} lines:\n{stdout}",
        stdout.lines().count()
    );
    // The advisory bundle files must be on disk.
    assert!(
        out_dir.join("pr-summary.md").exists(),
        "pr-summary.md must be written by `pr` alias"
    );
    assert!(
        out_dir.join("cards.json").exists(),
        "cards.json must be written by `pr` alias"
    );
    assert!(
        out_dir.join("review-kit.json").exists(),
        "review-kit.json must be written by `pr` alias"
    );

    Ok(())
}

#[test]
fn pr_alias_accepts_exact_base_and_head_sha_inputs() -> Result<(), Box<dyn Error>> {
    let repo = exact_pr_fixture_repo("unsafe-review-exact-pr-e2e")?;
    let out_dir = repo.temp.path().join("review-kit");

    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("pr")
            .arg("--root")
            .arg(&repo.root)
            .arg("--base-sha")
            .arg(&repo.base_sha)
            .arg("--head-sha")
            .arg(&repo.head_sha)
            .arg("--out-dir")
            .arg(&out_dir),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    assert!(
        stdout.starts_with("unsafe-review pr\n"),
        "exact SHA PR path must preserve the pr entrypoint label: {stdout}"
    );
    let cards_text = fs::read_to_string(out_dir.join("cards.json"))?;
    let cards: Value = serde_json::from_str(&cards_text)?;
    assert_eq!(cards["scope"], "diff");
    assert_eq!(cards["provenance"]["base_sha"], repo.base_sha);
    assert_eq!(cards["provenance"]["head_sha"], repo.head_sha);
    let families = cards["cards"]
        .as_array()
        .ok_or_else(|| "cards.json cards field must be an array".to_string())?
        .iter()
        .filter_map(|card| card["operation_family"].as_str())
        .collect::<Vec<_>>();
    assert!(
        families.contains(&"raw_pointer_deref"),
        "exact SHA path must preserve normal analyzer output; families={families:?}"
    );

    Ok(())
}

#[test]
fn pr_alias_rejects_exact_head_sha_mismatch() -> Result<(), Box<dyn Error>> {
    let repo = exact_pr_fixture_repo("unsafe-review-exact-pr-mismatch-e2e")?;
    let out_dir = repo.temp.path().join("review-kit");
    let stale_head_sha = "1111111111111111111111111111111111111111";

    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("pr")
        .arg("--root")
        .arg(&repo.root)
        .arg("--base-sha")
        .arg(&repo.base_sha)
        .arg("--head-sha")
        .arg(stale_head_sha)
        .arg("--out-dir")
        .arg(&out_dir)
        .output()?;

    assert!(
        !output.status.success(),
        "stale exact-head input must fail before analysis"
    );
    assert_eq!(
        output.status.code(),
        Some(2),
        "exact-head mismatch must be a tool/input error"
    );
    let stderr = String::from_utf8(output.stderr)?;
    assert!(
        stderr.contains("--head-sha expected"),
        "stderr must name the expected head SHA mismatch: {stderr}"
    );
    assert!(
        stderr.contains("before running pr"),
        "stderr must name the command the user ran: {stderr}"
    );
    assert!(
        stderr.contains("git -C"),
        "stderr must include a copyable git command: {stderr}"
    );
    assert!(
        stderr.contains("fetch origin"),
        "stderr must show the exact fetch step: {stderr}"
    );
    assert!(
        stderr.contains("baseRefName,baseRefOid,headRefOid"),
        "stderr must tell users to capture the base branch name plus exact SHAs: {stderr}"
    );
    assert!(
        stderr.contains("pull/<number>/head") && stderr.contains("<base-ref-name>"),
        "stderr must use the public PR pull ref and base branch for checkout recovery: {stderr}"
    );
    assert!(
        stderr.contains(&repo.base_sha) && stderr.contains(stale_head_sha),
        "stderr must keep exact base/head SHAs visible: {stderr}"
    );
    assert!(
        stderr.contains("checkout --detach"),
        "stderr must show the detach checkout step: {stderr}"
    );
    assert!(
        !out_dir.join("cards.json").exists(),
        "stale exact-head input must not write PR artifacts"
    );

    Ok(())
}

#[test]
fn pr_alias_rejects_dirty_worktree_with_exact_head_sha() -> Result<(), Box<dyn Error>> {
    let repo = exact_pr_fixture_repo("unsafe-review-exact-pr-dirty-e2e")?;
    let out_dir = repo.temp.path().join("review-kit");
    fs::write(
        repo.root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr.add(1) }\n}\n",
    )?;

    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("pr")
        .arg("--root")
        .arg(&repo.root)
        .arg("--base-sha")
        .arg(&repo.base_sha)
        .arg("--head-sha")
        .arg(&repo.head_sha)
        .arg("--out-dir")
        .arg(&out_dir)
        .output()?;

    assert!(
        !output.status.success(),
        "dirty exact-head worktree must fail before analysis"
    );
    assert_eq!(
        output.status.code(),
        Some(2),
        "dirty exact-head worktree must be a tool/input error"
    );
    let stderr = String::from_utf8(output.stderr)?;
    assert!(
        stderr.contains("dirty worktree"),
        "stderr must explain that exact-head mode requires a clean worktree: {stderr}"
    );
    assert!(
        !out_dir.join("cards.json").exists(),
        "dirty exact-head input must not write PR artifacts"
    );

    Ok(())
}

#[test]
fn pr_alias_missing_base_prints_fetch_remediation() -> Result<(), Box<dyn Error>> {
    let repo = exact_pr_fixture_repo("unsafe-review-missing-base-remediation-e2e")?;
    let out_dir = repo.temp.path().join("review-kit");
    let missing_base = "origin/missing-base";

    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("pr")
        .arg("--root")
        .arg(&repo.root)
        .arg("--base")
        .arg(missing_base)
        .arg("--out-dir")
        .arg(&out_dir)
        .output()?;

    assert!(
        !output.status.success(),
        "missing base must fail before analysis"
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.contains("base ref 'origin/missing-base' could not be resolved"));
    assert!(stderr.contains("Recovery:"));
    assert!(stderr.contains("git fetch --no-tags origin"));
    assert!(stderr.contains("git fetch --unshallow origin"));
    assert!(stderr.contains(&format!(
        "unsafe-review pr --root \"{}\" --base {missing_base}",
        repo.root.display()
    )));
    assert!(!out_dir.join("cards.json").exists());

    Ok(())
}

#[test]
fn pr_alias_auto_detect_unresolved_base_prints_actionable_error() -> Result<(), Box<dyn Error>> {
    // When `pr` is run without explicit flags from a directory that is not
    // inside a git repository, the error must name the exact command to run
    // and must exit with a tool-error code (2), not a policy-violation code (1).
    let temp = TempDir::new("unsafe-review-pr-no-git")?;

    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("pr")
        .current_dir(temp.path())
        .output()?;

    assert!(
        !output.status.success(),
        "pr in a non-git directory must exit non-zero"
    );
    assert_eq!(
        output.status.code(),
        Some(2),
        "pr detection failure must use exit code 2 (tool error), not 1 (policy)"
    );
    let stderr = String::from_utf8(output.stderr)?;
    let combined = format!("{stderr}{}", String::from_utf8(output.stdout)?);
    assert!(
        combined.contains("--base") || combined.contains("--root"),
        "error must name the explicit flag to use: {combined}"
    );
    assert!(
        combined.contains("unsafe-review first-pr") || combined.contains("unsafe-review pr"),
        "error must name the command to run: {combined}"
    );

    Ok(())
}

#[test]
fn help_output_mentions_pr_alias() -> Result<(), Box<dyn Error>> {
    // The top-level help must include a one-line hint about `unsafe-review pr`.
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("--help"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    assert!(
        stdout.contains("  pr           first-run PR review bundle"),
        "help must mention the `pr` first-run entry point: {stdout}"
    );
    assert!(
        stdout.contains("auto-detects root and base ref"),
        "help must say pr auto-detects first-run inputs: {stdout}"
    );
    assert!(
        stdout.contains(
            "pr-setup     print read-only external GitHub PR checkout and raw-diff commands"
        ),
        "help must mention the read-only external PR setup helper: {stdout}"
    );
    assert!(
        stdout.contains("  scope        name the analyzed source state"),
        "help must mention the read-only scope identity: {stdout}"
    );
    assert!(
        stdout.contains("  environment  name the analyzed configuration envelope"),
        "help must mention the read-only environment identity: {stdout}"
    );

    Ok(())
}

#[test]
fn help_output_routes_to_per_command_help() -> Result<(), Box<dyn Error>> {
    // The top-level help is an overview, so it must tell the reader where the
    // full flag list for a single command lives.
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("--help"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    assert!(
        stdout.contains("unsafe-review <command> --help"),
        "top-level help must point at per-command help: {stdout}"
    );
    assert!(
        stdout.contains("Start here:"),
        "top-level help must offer a first-run entry point: {stdout}"
    );
    assert!(
        stdout.contains(
            "unsafe-review finds unsafe Rust changes missing a safety contract, guard, test, or witness."
        ),
        "top-level help must state the product sentence: {stdout}"
    );
    assert!(
        stdout.contains(
            "unsafe-review does not run witnesses, post comments, edit source, or block by default."
        ),
        "top-level help must state the advisory default posture: {stdout}"
    );

    Ok(())
}

#[test]
fn help_output_groups_and_lists_every_routable_command() -> Result<(), Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("--help"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    let groups = [
        "Review a change:",
        "Inspect a finding:",
        "Track and discharge coverage debt:",
        "Repository posture:",
    ];
    for group in groups {
        assert!(
            stdout.contains(group),
            "top-level help must group commands by task, missing `{group}`: {stdout}"
        );
    }

    // Collect the command entries listed inside the task groups. A group runs
    // from its header to the next blank line; an entry is a line indented by
    // exactly two spaces (continuation lines are indented further).
    let mut listed: Vec<&str> = Vec::new();
    let mut group_text = String::new();
    let mut in_group = false;
    for line in stdout.lines() {
        if groups.contains(&line) {
            in_group = true;
            continue;
        }
        if line.trim().is_empty() {
            in_group = false;
            continue;
        }
        if !in_group {
            continue;
        }
        group_text.push_str(line);
        group_text.push('\n');
        let Some(rest) = line.strip_prefix("  ") else {
            continue;
        };
        if rest.starts_with(' ') {
            continue;
        }
        let name = rest.split(' ').next().unwrap_or_default();
        listed.push(name);

        // Descriptions share one column so each group reads as a table.
        let description_column = line.len() - rest.trim_start_matches(name).trim_start().len();
        assert_eq!(
            description_column, HELP_DESCRIPTION_COLUMN,
            "command `{name}` description must start at column {HELP_DESCRIPTION_COLUMN}: {line:?}"
        );
    }

    // Every command the parser routes appears in exactly one task group,
    // including the editor entrypoint, and the groups list nothing else.
    // Compatibility aliases that route into another command's entry are named
    // in that entry's text rather than taking a line of their own.
    assert!(
        group_text.contains("`receipt-template` is a compatibility name"),
        "the routed `receipt-template` alias must be named in the receipt entry: {stdout}"
    );

    let mut expected = vec![
        "check",
        "repo",
        "scope",
        "work",
        "agent",
        "environment",
        "pr",
        "pr-setup",
        "first-pr",
        "review",
        "pilot",
        "badges",
        "explain",
        "context",
        "lsp",
        "candidate",
        "baseline",
        "confirm",
        "support",
        "outcome",
        "policy",
        "receipt",
        "doctor",
        "init",
    ];
    expected.sort_unstable();
    let mut actual = listed.clone();
    actual.sort_unstable();
    assert_eq!(
        actual, expected,
        "task groups must list every routed command exactly once: {stdout}"
    );

    Ok(())
}

/// Column (0-indexed) where every top-level help command description starts.
const HELP_DESCRIPTION_COLUMN: usize = 15;

#[test]
fn doctor_names_missing_witness_tools_as_informational() -> Result<(), Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("doctor")
            .arg("--root")
            .arg(fixture_root("raw_pointer_alignment")),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    assert!(
        stdout.contains(
            "missing witness tools are informational only: review and witness routing still work without them; install a tool only to run its opt-in witness"
        ),
        "doctor must give a next step for missing witness tools\nstdout:\n{stdout}"
    );

    Ok(())
}

#[test]
fn first_pr_help_lists_current_bundle_artifacts() -> Result<(), Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("first-pr")
            .arg("--help"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    for artifact in [
        "review-kit.json",
        "unsafe-review-gate.json",
        "cards.json",
        "pr-summary.md",
        "github-summary.md",
        "cards.sarif",
        "comment-plan.json",
        "witness-plan.md",
        "receipt-audit.md",
        "receipt-audit.json",
        "policy-report.json",
        "policy-report.md",
        "manual-candidates.json",
        "manual-repair-queue.json",
        "tokmd-packets.json",
        "usefulness-telemetry.json",
        "lsp.json",
        "repair-queue.json",
    ] {
        assert!(
            stdout.contains(artifact),
            "first-pr help must list bundle artifact `{artifact}`\nstdout:\n{stdout}"
        );
    }

    Ok(())
}

#[test]
fn review_command_helps_document_exit_code_contract() -> Result<(), Box<dyn Error>> {
    // Agents script on exit codes, and they read per-command help, not just the
    // top-level overview. Every review-command help must restate the 0/1/2
    // contract next to its trust boundary.
    for command in ["check", "first-pr", "pilot", "repo"] {
        let output = checked_output(
            Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
                .arg("unsafe-review")
                .arg(command)
                .arg("--help"),
        )?;
        let stdout = String::from_utf8(output.stdout)?;

        for line in [
            "Exit codes:",
            "0  ran to completion: clean, or advisory findings (advisory policy default)",
            "1  ran to completion: no-new-debt policy found new or worsened coverage gaps",
            "2  tool did not complete a review: usage, input/IO, or internal error",
        ] {
            assert!(
                stdout.contains(line),
                "`{command} --help` must document `{line}`\nstdout:\n{stdout}"
            );
        }
    }

    Ok(())
}

#[test]
fn first_pr_artifact_write_failure_prints_recovery() -> Result<(), Box<dyn Error>> {
    let fixture = fixture_root("raw_pointer_alignment");
    let temp = TempDir::new("unsafe-review-pr-artifact-write-failure")?;
    let blocked = temp.path().join("blocked-output");
    fs::write(&blocked, "not a directory\n")?;

    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("pr")
        .arg("--root")
        .arg(&fixture)
        .arg("--diff")
        .arg(fixture.join("change.diff"))
        .arg("--out-dir")
        .arg(&blocked)
        .output()?;

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.contains("create"));
    assert!(stderr.contains("blocked-output"));
    assert!(stderr.contains("Recovery:"));
    assert!(stderr.contains("unsafe-review doctor --root ."));
    assert!(stderr.contains("choose a writable output directory or parent"));
    assert!(String::from_utf8(output.stdout)?.is_empty());

    Ok(())
}

#[test]
fn failed_rerun_into_existing_bundle_preserves_and_rejects_mixed_bundle()
-> Result<(), Box<dyn Error>> {
    // Option A fail-closed falsifier (#1883): a failed first-pr rerun into an
    // existing bundle must exit 2 naming the blocked artifact, print no
    // success output, leave the bundle in place, and the verifier must reject
    // the resulting mixed bundle.
    //
    // Write-path basis (verified on current main in
    // crates/unsafe-review-cli/src/execute.rs): first-pr renders every
    // artifact in memory, then writes them in place with sequential
    // fs::write — cards.json first, review-kit.json near-last, gate manifest
    // / movement / usefulness-telemetry after it — with no temp-dir, rename,
    // or tombstone. Blocking review-kit.json therefore leaves a genuine
    // mid-bundle mix: the early prefix carries new-run bytes while the
    // blocked artifact and everything after it are never overwritten.
    let fixture_a = fixture_root("raw_pointer_alignment");
    let fixture_b = fixture_root("raw_pointer_deref");
    let diff_a_before = fs::read(fixture_a.join("change.diff"))?;
    let src_a_before = fs::read(fixture_a.join("src/lib.rs"))?;
    let diff_b_before = fs::read(fixture_b.join("change.diff"))?;
    let src_b_before = fs::read(fixture_b.join("src/lib.rs"))?;

    let temp = TempDir::new("unsafe-review-failed-rerun-falsifier")?;
    let mixed_dir = temp.path().join("review-kit");
    let reference_dir = temp.path().join("reference-kit");

    // (a) First run with input A, then verify the bundle passes as-is.
    let first = run_first_pr_bundle(&fixture_a, &mixed_dir)?;
    assert!(
        first.status.success(),
        "first run with input A must succeed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let check = run_check_first_pr_artifacts(&mixed_dir)?;
    assert!(
        check.status.success(),
        "first-run bundle must verify clean\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    let old_cards = fs::read(mixed_dir.join("cards.json"))?;
    let old_gate_manifest = fs::read(mixed_dir.join("unsafe-review-gate.json"))?;
    let old_movement = fs::read(mixed_dir.join("movement.json"))?;
    let old_telemetry = fs::read(mixed_dir.join("usefulness-telemetry.json"))?;

    // Independent clean run with input B: defines the new-run bytes without
    // depending on the failed run's partial state.
    let reference = run_first_pr_bundle(&fixture_b, &reference_dir)?;
    assert!(
        reference.status.success(),
        "reference run with input B must succeed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&reference.stdout),
        String::from_utf8_lossy(&reference.stderr)
    );
    let new_cards = fs::read(reference_dir.join("cards.json"))?;
    let old_ids = falsifier_card_ids(&old_cards)?;
    let new_ids = falsifier_card_ids(&new_cards)?;
    assert_ne!(
        old_ids, new_ids,
        "fixture switch must produce observably different cards or the rerun proves nothing"
    );

    // (b) Root-proof failure injection: replace the old review-kit.json file
    // with a directory, so the rerun's in-place write of that artifact fails
    // while every earlier artifact write succeeds. No permission-bit tricks:
    // those are bypassed when tests run as root.
    fs::remove_file(mixed_dir.join("review-kit.json"))?;
    fs::create_dir(mixed_dir.join("review-kit.json"))?;

    // (c) Rerun input B into the same out-dir: must fail closed.
    let rerun = run_first_pr_bundle(&fixture_b, &mixed_dir)?;
    assert!(
        !rerun.status.success(),
        "rerun into the blocked bundle must fail"
    );
    assert_eq!(
        rerun.status.code(),
        Some(2),
        "failed rerun must exit 2 (tool did not complete a review)"
    );
    let rerun_stderr = String::from_utf8(rerun.stderr)?;
    assert!(
        rerun_stderr.contains("review-kit.json"),
        "rerun stderr must name the blocked artifact\nstderr:\n{rerun_stderr}"
    );
    assert!(
        rerun_stderr.contains("Recovery:"),
        "rerun stderr must carry Recovery guidance\nstderr:\n{rerun_stderr}"
    );
    assert!(
        rerun_stderr.contains("unsafe-review doctor"),
        "rerun stderr must point at the doctor next step\nstderr:\n{rerun_stderr}"
    );
    let rerun_stdout = String::from_utf8(rerun.stdout)?;
    assert!(
        rerun_stdout.is_empty(),
        "failed rerun must print no success output"
    );
    assert_eq!(
        fs::read(fixture_a.join("change.diff"))?,
        diff_a_before,
        "fixture A diff must be untouched by the rerun"
    );
    assert_eq!(
        fs::read(fixture_a.join("src/lib.rs"))?,
        src_a_before,
        "fixture A source must be untouched by the rerun"
    );
    assert_eq!(
        fs::read(fixture_b.join("change.diff"))?,
        diff_b_before,
        "fixture B diff must be untouched by the rerun"
    );
    assert_eq!(
        fs::read(fixture_b.join("src/lib.rs"))?,
        src_b_before,
        "fixture B source must be untouched by the rerun"
    );

    // (d) Product-left seam. Contract-wording note: "review-kit.json ==
    // old-run bytes" cannot hold as on-disk file bytes under the prescribed
    // root-proof injection — replacing the old file with a directory
    // necessarily displaces it. The test therefore asserts the closest seam
    // the verified write path permits: the blocked artifact was NOT
    // overwritten (still the injected directory, not a file), the pre-block
    // prefix carries new-run bytes, and the post-block tail retains old-run
    // bytes. cards.json comparison is modulo provenance.generated_at, which
    // is per-run wall time by design; every other field must match exactly.
    let mixed_cards = fs::read(mixed_dir.join("cards.json"))?;
    let mixed_cards_normalized = normalize_falsifier_cards_json(&mixed_cards)?;
    let new_cards_normalized = normalize_falsifier_cards_json(&new_cards)?;
    assert_eq!(
        mixed_cards_normalized, new_cards_normalized,
        "failed rerun must have overwritten cards.json with new-run content: \
         the failure happened mid-bundle, not at creation"
    );
    assert!(
        mixed_dir.join("review-kit.json").is_dir(),
        "blocked artifact path must still be the injected directory: \
         the rerun did not overwrite review-kit.json"
    );
    assert!(
        !mixed_dir.join("review-kit.json").is_file(),
        "blocked artifact path must not be a regular file after the failed rerun"
    );
    assert_eq!(
        fs::read(mixed_dir.join("unsafe-review-gate.json"))?,
        old_gate_manifest,
        "gate manifest is written after review-kit.json and must retain old-run bytes"
    );
    assert_eq!(
        fs::read(mixed_dir.join("movement.json"))?,
        old_movement,
        "movement.json is written after review-kit.json and must retain old-run bytes"
    );
    assert_eq!(
        fs::read(mixed_dir.join("usefulness-telemetry.json"))?,
        old_telemetry,
        "usefulness-telemetry.json is written last and must retain old-run bytes"
    );
    assert!(
        mixed_dir.is_dir(),
        "failed rerun must leave the bundle directory in place"
    );

    // (e) The verifier must reject the mixed bundle (fail-closed verdict).
    let verdict = run_check_first_pr_artifacts(&mixed_dir)?;
    assert!(
        !verdict.status.success(),
        "verifier must reject the mixed bundle"
    );
    let verdict_text = format!(
        "{}{}",
        String::from_utf8_lossy(&verdict.stdout),
        String::from_utf8_lossy(&verdict.stderr)
    );
    assert!(
        verdict_text.contains("review-kit.json"),
        "verifier rejection must name the blocked artifact\nverdict:\n{verdict_text}"
    );
    assert!(
        !verdict_text.contains("check-first-pr-artifacts: ok"),
        "verifier must not report ok on the mixed bundle\nverdict:\n{verdict_text}"
    );

    // Cleanup on the passing path removes only the injected directory; the
    // disposable out-dirs vanish with TempDir's Drop on every path.
    fs::remove_dir(mixed_dir.join("review-kit.json"))?;

    Ok(())
}

fn run_first_pr_bundle(fixture: &Path, out_dir: &Path) -> Result<Output, Box<dyn Error>> {
    Ok(Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("first-pr")
        .arg("--root")
        .arg(fixture)
        .arg("--diff")
        .arg(fixture.join("change.diff"))
        .arg("--out-dir")
        .arg(out_dir)
        .output()?)
}

fn run_check_first_pr_artifacts(dir: &Path) -> Result<Output, Box<dyn Error>> {
    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    Ok(Command::new("cargo")
        .arg("run")
        .arg("--locked")
        .arg("-p")
        .arg("xtask")
        .arg("--")
        .arg("check-first-pr-artifacts")
        .arg(dir)
        .current_dir(&workspace_root)
        .output()?)
}

fn falsifier_card_ids(cards_json: &[u8]) -> Result<Vec<String>, Box<dyn Error>> {
    let doc: Value = serde_json::from_slice(cards_json)?;
    let cards = doc
        .get("cards")
        .and_then(Value::as_array)
        .ok_or("cards.json must carry a cards array")?;
    let mut ids: Vec<String> = Vec::new();
    for card in cards {
        let id = card
            .get("id")
            .and_then(Value::as_str)
            .ok_or("every card in cards.json must carry an id")?;
        ids.push(id.to_string());
    }
    ids.sort();
    assert!(
        !ids.is_empty(),
        "cards.json must carry at least one card for the falsifier seam"
    );
    Ok(ids)
}

fn normalize_falsifier_cards_json(cards_json: &[u8]) -> Result<Value, Box<dyn Error>> {
    let mut doc: Value = serde_json::from_slice(cards_json)?;
    let provenance = doc
        .get_mut("provenance")
        .ok_or("cards.json must carry a provenance object")?;
    let removed = provenance
        .as_object_mut()
        .ok_or("cards.json provenance must be an object")?
        .remove("generated_at");
    assert!(
        removed.is_some(),
        "cards.json provenance must carry generated_at (per-run wall time, excluded from byte comparison)"
    );
    Ok(doc)
}

#[test]
fn first_pr_help_shows_exact_external_pr_setup_cue() -> Result<(), Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("first-pr")
            .arg("--help"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    for expected in [
        "External PR setup:",
        "gh pr view <number> --repo <owner>/<repo> --json baseRefName,baseRefOid,headRefOid",
        "unsafe-review pr-setup --repo <owner>/<repo> --number <number> --base-ref <base-ref-name> --base-sha <base-sha> --head-sha <head-sha> --root /path/to/repo --out-dir /path/to/review-kit --diff-out /path/to/change.diff",
        "git -C /path/to/repo fetch origin <base-ref-name> pull/<number>/head && git -C /path/to/repo checkout --detach <head-sha> && unsafe-review pr --root /path/to/repo --base-sha <base-sha> --head-sha <head-sha> --out-dir /path/to/review-kit",
        "mkdir -p /path/to && git -C /path/to/repo diff --binary --full-index --output=/path/to/change.diff <base-sha>...<head-sha> && unsafe-review pr --root /path/to/repo --diff /path/to/change.diff --out-dir /path/to/review-kit",
    ] {
        assert!(
            stdout.contains(expected),
            "first-pr help must include exact external PR setup cue `{expected}`\nstdout:\n{stdout}"
        );
    }

    Ok(())
}

#[test]
fn explain_help_names_markdown_as_default_format() -> Result<(), Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("explain")
            .arg("--help"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    assert!(
        stdout.contains("- --format <name> markdown (default) or json"),
        "explain help must name markdown as the default format\nstdout:\n{stdout}"
    );
    assert!(
        !stdout.contains("json (default)"),
        "explain help must not claim json is the default format\nstdout:\n{stdout}"
    );

    Ok(())
}

#[test]
fn pr_setup_prints_read_only_external_pr_commands() -> Result<(), Box<dyn Error>> {
    let diff_out = std::env::current_dir()?.join("target/external-pilots/bytes-pr827.diff");
    let out_dir = std::env::current_dir()?.join("target/external-pilots/bytes-pr827/first-pr");
    let diff_out_parent = diff_out
        .parent()
        .ok_or("expected diff output path to have a parent")?;
    let diff_out_arg = rendered_pr_setup_path(&diff_out);
    let out_dir_arg = rendered_pr_setup_path(&out_dir);
    let diff_out_parent_arg = rendered_pr_setup_path(diff_out_parent);
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("pr-setup")
            .arg("--repo")
            .arg("tokio-rs/bytes")
            .arg("--number")
            .arg("827")
            .arg("--base-ref")
            .arg("main")
            .arg("--base-sha")
            .arg("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
            .arg("--head-sha")
            .arg("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
            .arg("--root")
            .arg("/tmp/bytes checkout")
            .arg("--out-dir")
            .arg("target/external-pilots/bytes-pr827/first-pr")
            .arg("--diff-out")
            .arg("target/external-pilots/bytes-pr827.diff"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    for expected in [
        "unsafe-review pr-setup".to_string(),
        "Read-only setup commands for external GitHub PR tokio-rs/bytes#827.".to_string(),
        "This command did not fetch, checkout, run unsafe-review, execute witnesses, post comments, or edit source.".to_string(),
        "gh pr view 827 --repo tokio-rs/bytes --json baseRefName,baseRefOid,headRefOid".to_string(),
        format!("git -C \"/tmp/bytes checkout\" fetch origin main pull/827/head && git -C \"/tmp/bytes checkout\" checkout --detach bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb && unsafe-review pr --root \"/tmp/bytes checkout\" --base-sha aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa --head-sha bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb --out-dir {out_dir_arg}"),
        format!("mkdir -p {diff_out_parent_arg} && git -C \"/tmp/bytes checkout\" diff --binary --full-index --output={diff_out_arg} aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa...bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb && unsafe-review pr --root \"/tmp/bytes checkout\" --diff {diff_out_arg} --out-dir {out_dir_arg}"),
        "baseRefName: main".to_string(),
        "baseRefOid: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
        "headRefOid: bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
        format!("out_dir: {}", out_dir.display()),
        "Trust boundary: always advisory;".to_string(),
    ] {
        assert_contains(&stdout, &expected);
    }

    Ok(())
}

#[test]
fn pr_setup_rejects_injected_repo_token() -> Result<(), Box<dyn Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("pr-setup")
        .arg("--repo")
        .arg("tokio-rs/bytes;rm")
        .arg("--number")
        .arg("827")
        .arg("--base-ref")
        .arg("main")
        .arg("--base-sha")
        .arg("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .arg("--head-sha")
        .arg("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        .output()?;

    assert!(
        !output.status.success(),
        "malformed repo token must be rejected"
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    assert_contains(&stderr, "invalid --repo");
    let stdout = String::from_utf8(output.stdout)?;
    assert!(
        !stdout.contains("git -C"),
        "rejected input must not print a command plan: {stdout}"
    );

    Ok(())
}

#[test]
fn pr_setup_rejects_injected_base_ref() -> Result<(), Box<dyn Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("pr-setup")
        .arg("--repo")
        .arg("tokio-rs/bytes")
        .arg("--number")
        .arg("827")
        .arg("--base-ref")
        .arg("main;echo")
        .arg("--base-sha")
        .arg("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .arg("--head-sha")
        .arg("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        .output()?;

    assert!(
        !output.status.success(),
        "malformed base ref must be rejected"
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    assert_contains(&stderr, "invalid --base-ref");
    let stdout = String::from_utf8(output.stdout)?;
    assert!(
        !stdout.contains("git -C"),
        "rejected input must not print a command plan: {stdout}"
    );

    Ok(())
}

#[test]
fn pr_setup_rejects_shell_expanding_diff_path() -> Result<(), Box<dyn Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("pr-setup")
        .arg("--repo")
        .arg("tokio-rs/bytes")
        .arg("--number")
        .arg("827")
        .arg("--base-ref")
        .arg("main")
        .arg("--base-sha")
        .arg("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .arg("--head-sha")
        .arg("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        .arg("--diff-out")
        .arg("target/$(whoami).diff")
        .output()?;

    assert!(
        !output.status.success(),
        "shell-expanding diff path must be rejected"
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    assert_contains(&stderr, "invalid --diff-out");
    let stdout = String::from_utf8(output.stdout)?;
    assert!(
        !stdout.contains("git -C"),
        "rejected input must not print a command plan: {stdout}"
    );

    Ok(())
}

#[test]
fn pr_setup_rejects_shell_expanding_out_dir() -> Result<(), Box<dyn Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("pr-setup")
        .arg("--repo")
        .arg("tokio-rs/bytes")
        .arg("--number")
        .arg("827")
        .arg("--base-ref")
        .arg("main")
        .arg("--base-sha")
        .arg("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        .arg("--head-sha")
        .arg("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        .arg("--out-dir")
        .arg("target/$(whoami)")
        .output()?;

    assert!(
        !output.status.success(),
        "shell-expanding out dir must be rejected"
    );
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr)?;
    assert_contains(&stderr, "invalid --out-dir");
    let stdout = String::from_utf8(output.stdout)?;
    assert!(
        !stdout.contains("git -C"),
        "rejected input must not print a command plan: {stdout}"
    );

    Ok(())
}

#[test]
fn candidate_help_is_command_specific() -> Result<(), Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("candidate")
            .arg("--help"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;

    assert!(
        stdout.contains("unsafe-review candidate: import and project manual advisory candidates")
    );
    assert!(stdout.contains("unsafe-review candidate new --class <stable-byte-class>"));
    assert!(stdout.contains("unsafe-review candidate import <manual-candidate.json>"));
    assert!(stdout.contains("unsafe-review candidate lint <manual-candidate.json>"));
    assert!(stdout.contains("unsafe-review candidate list"));
    assert!(stdout.contains("unsafe-review candidate witness-plan"));
    assert!(stdout.contains("stable-byte-source-getter-reentry"));
    assert!(stdout.contains("reports the first schema error plus all TODO markers"));
    assert!(stdout.contains("candidate new and candidate lint are authoring aids only"));
    assert!(stdout.contains("manual_candidate `true`"));
    assert!(stdout.contains("analyzer_discovered `false`"));
    assert!(stdout.contains("not analyzer-discovered findings"));
    assert!(!stdout.contains("Commands:\n  check"));

    Ok(())
}

#[test]
fn subcommand_help_is_command_specific() -> Result<(), Box<dyn Error>> {
    // Table of (subcommand args, expected keyword unique to that subcommand's help).
    let cases: &[(&[&str], &str)] = &[
        (&["check", "--help"], "unsafe-review check:"),
        (&["first-pr", "--help"], "unsafe-review first-pr:"),
        (&["review", "--help"], "unsafe-review first-pr:"),
        (&["pr", "--help"], "unsafe-review first-pr:"),
        (&["pilot", "--help"], "unsafe-review pilot:"),
        (&["explain", "--help"], "unsafe-review explain:"),
        (&["context", "--help"], "unsafe-review context:"),
        (&["confirm", "--help"], "unsafe-review confirm:"),
        (&["receipt", "--help"], "unsafe-review receipt:"),
        (&["receipt", "audit", "-h"], "unsafe-review receipt:"),
        (&["outcome", "--help"], "unsafe-review outcome:"),
        (&["policy", "--help"], "unsafe-review policy:"),
        (&["pr-setup", "--help"], "unsafe-review pr-setup:"),
        (&["doctor", "--help"], "unsafe-review doctor:"),
        (&["badges", "--help"], "unsafe-review badges:"),
        (&["lsp", "--help"], "unsafe-review lsp:"),
    ];

    for (subargs, expected) in cases {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
        cmd.arg("unsafe-review");
        for arg in *subargs {
            cmd.arg(arg);
        }
        let output = checked_output(&mut cmd)?;
        let stdout = String::from_utf8(output.stdout)?;

        assert!(
            stdout.contains(expected),
            "subcommand {:?}: expected stdout to contain `{expected}`\nstdout:\n{stdout}",
            subargs
        );
        // Must NOT fall back to the top-level command list header.
        assert!(
            !stdout.contains("Commands:\n  check"),
            "subcommand {:?}: fell back to top-level help\nstdout:\n{stdout}",
            subargs
        );
        // Each help must contain "Usage:".
        assert!(
            stdout.contains("Usage:"),
            "subcommand {:?}: missing 'Usage:'\nstdout:\n{stdout}",
            subargs
        );
    }

    Ok(())
}

#[test]
fn init_is_preview_only_deterministic_and_conflict_visible() -> Result<(), Box<dyn Error>> {
    let temp = TempDir::new("unsafe-review-init-e2e")?;
    let root = temp.path().join("repo");
    let workflow = root.join(".github/workflows/unsafe-review-first-pr.yml");
    fs::create_dir_all(workflow.parent().ok_or("workflow path has no parent")?)?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"init-fixture\"\n",
    )?;
    fs::write(root.join(".gitignore"), "target/\n")?;
    fs::write(&workflow, "name: owner-managed-workflow\n")?;
    let proposal_dir = temp.path().join("proposal");

    let run_init = || {
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("init")
            .arg("--root")
            .arg(&root)
            .arg("--format")
            .arg("json")
            .arg("--out")
            .arg(&proposal_dir)
            .output()
    };

    let first = run_init()?;
    assert!(first.status.success(), "init failed: {:?}", first.status);
    let first_stdout = String::from_utf8(first.stdout)?;
    let first_json: Value = serde_json::from_str(&first_stdout)?;
    assert_eq!(first_json["mode"], "preview_only");
    assert_eq!(first_json["writes_repository"], false);
    assert_eq!(first_json["proposed_files"][0]["status"], "conflict");
    assert!(first_json["proposed_files"][0]["diff"]
        .as_str()
        .is_some_and(|diff| diff.contains("--- a/.github/workflows/unsafe-review-first-pr.yml")));
    assert_eq!(first_json["warnings"][0]["code"], "missing_git");
    assert!(String::from_utf8(first.stderr)?.contains("Proposal written:"));
    assert_eq!(
        fs::read_to_string(&workflow)?,
        "name: owner-managed-workflow\n"
    );

    let second = run_init()?;
    assert_eq!(first_stdout, String::from_utf8(second.stdout)?);
    assert!(proposal_dir.join("unsafe-review-init.json").is_file());

    let default_preview = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("init")
        .arg("--root")
        .arg(&root)
        .output()?;
    assert!(default_preview.status.success());
    let human = String::from_utf8(default_preview.stdout)?;
    assert!(human.contains("Recommendations:"));
    assert!(human.contains("optional_snippet"));
    assert!(human.contains("target/unsafe-review/unsafe-review-gate.json"));
    assert!(human.contains("<verified-release-ref>"));
    assert!(!root.join("unsafe-review-init.json").exists());

    Ok(())
}

#[cfg(unix)]
#[test]
fn init_unrepresentable_root_retains_preview_without_lossy_handoffs() -> Result<(), Box<dyn Error>>
{
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let temp = TempDir::new("unsafe-review-init-path-encoding")?;
    let root = temp.path().join(OsString::from_vec(b"repo-\xff".to_vec()));
    init_handoff_repo(&root)?;
    run_git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    let workflow = root.join(".github/workflows/unsafe-review-first-pr.yml");
    fs::create_dir_all(workflow.parent().ok_or("workflow parent")?)?;
    fs::write(&workflow, "name: owner-managed-workflow\n")?;
    let before = work_tree_state(&root)?;
    // Lossy conversion must never redirect inspection or a later command.
    let lossy_alias = PathBuf::from(root.to_string_lossy().into_owned());
    fs::create_dir_all(&lossy_alias)?;
    fs::write(lossy_alias.join("alias-only.txt"), "wrong repository\n")?;
    let proposal_dir = temp.path().join("proposal");
    let run_init = |format, out: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
        command.args(["unsafe-review", "init", "--format", format]);
        command.current_dir(&root);
        if out {
            command.arg("--out").arg(&proposal_dir);
        }
        checked_output(&mut command)
    };

    let first = run_init("json", false)?;
    let proposal: Value = serde_json::from_slice(&first.stdout)?;
    assert_eq!(proposal["mode"], "preview_only");
    assert_eq!(proposal["writes_repository"], false);
    assert!(proposal.as_object().ok_or("proposal")?.contains_key("root"));
    assert!(proposal["root"].is_null());
    assert!(proposal["root_display"].is_string());
    assert_eq!(proposal["repository"]["cargo_manifest"], true);
    assert_eq!(proposal["repository"]["base_ref"], "origin/main");
    assert_eq!(proposal["proposed_files"][0]["status"], "conflict");
    assert!(
        proposal["proposed_files"][0]
            .as_object()
            .ok_or("file")?
            .contains_key("absolute_path")
    );
    assert!(proposal["proposed_files"][0]["absolute_path"].is_null());
    assert_contains(
        proposal["proposed_files"][0]["diff"]
            .as_str()
            .ok_or("diff")?,
        "owner-managed-workflow",
    );
    for key in [
        "doctor",
        "first_pr",
        "first_pr_artifacts",
        "review_baseline_separately",
    ] {
        assert!(
            proposal["commands"]
                .as_object()
                .ok_or("commands")?
                .contains_key(key)
        );
        assert!(
            proposal["commands"][key].is_null(),
            "lossy command/path: {key}"
        );
    }
    let warnings = proposal["warnings"].as_array().ok_or("warnings")?;
    assert!(proposal["repository"]["git_root"].is_null());
    assert!(
        !warnings
            .iter()
            .any(|warning| warning["code"] == "missing_git"),
        "non-UTF-8 checkout identity is unavailable, not absent"
    );
    assert!(
        warnings
            .iter()
            .any(|warning| warning["code"] == "unrepresentable_path")
    );
    let recommendations = proposal["recommendations"]
        .as_array()
        .ok_or("recommendations")?;
    for (kind, keys) in [
        ("baseline", vec!["command", "ledger_path", "snapshot_path"]),
        ("badge", vec!["command"]),
        ("ub_review", vec!["artifact"]),
    ] {
        let recommendation = recommendations
            .iter()
            .find(|item| item["kind"] == kind)
            .ok_or("recommendation")?;
        for key in keys {
            assert!(
                recommendation
                    .as_object()
                    .ok_or("recommendation object")?
                    .contains_key(key)
            );
        }
    }
    for recommendation in recommendations {
        for key in ["command", "ledger_path", "snapshot_path", "artifact"] {
            assert!(recommendation[key].is_null(), "lossy recommendation: {key}");
        }
    }
    let human = String::from_utf8(run_init("human", false)?.stdout)?;
    assert_contains(&human, "unrepresentable_path");
    assert_contains(&human, "unavailable");
    assert!(!human.contains("unsafe-review doctor --root"));
    assert!(!human.contains("Provide an explicit --base"));
    assert_eq!(first.stdout, run_init("json", false)?.stdout);
    assert!(!proposal_dir.exists());
    assert_eq!(first.stdout, run_init("json", true)?.stdout);
    assert!(proposal_dir.join("unsafe-review-init.json").is_file());
    assert_eq!(fs::read_dir(&proposal_dir)?.count(), 1);
    assert_eq!(
        fs::read_to_string(&workflow)?,
        "name: owner-managed-workflow\n"
    );
    for destination in ["target", "policy", "badges", "unsafe-review-init.json"] {
        assert!(!root.join(destination).exists());
        assert!(!lossy_alias.join(destination).exists());
    }
    assert_eq!(work_tree_state(&root)?, before);
    Ok(())
}

#[cfg(windows)]
#[test]
fn init_native_identity_windows_ordinary_control() -> Result<(), Box<dyn Error>> {
    let mut temp = TempDir::new("unsafe-review-init-windows-control")?;
    temp.path = fs::canonicalize(temp.path())?;
    let root = temp.path().join("ordinary-control");
    fs::create_dir_all(&root)?;
    let proposal = init_handoff_proposal(temp.path(), &root)?;
    assert!(proposal["root"].is_string());
    assert!(proposal["commands"]["doctor"].is_string());
    assert!(proposal["commands"]["first_pr_artifacts"].is_string());
    assert!(proposal["proposed_files"][0]["absolute_path"].is_string());
    assert!(
        !proposal["warnings"]
            .as_array()
            .ok_or("warnings")?
            .iter()
            .any(|warning| warning["code"] == "unrepresentable_path")
    );
    Ok(())
}

#[cfg(windows)]
#[test]
fn init_native_identity_windows_period() -> Result<(), Box<dyn Error>> {
    init_native_identity_windows_refusal(".")
}

#[cfg(windows)]
#[test]
fn init_native_identity_windows_space() -> Result<(), Box<dyn Error>> {
    init_native_identity_windows_refusal(" ")
}

#[cfg(windows)]
fn init_native_identity_windows_refusal(suffix: &str) -> Result<(), Box<dyn Error>> {
    let mut temp = TempDir::new("unsafe-review-init-windows-identity")?;
    // Keep creation, inspection and cleanup in the native Windows namespace.
    temp.path = fs::canonicalize(temp.path())?;
    let stem = "repo";
    let alias = temp.path().join(stem);
    let root = temp.path().join(format!("{stem}{suffix}"));
    for path in [&root, &alias] {
        fs::create_dir_all(path.join(".github/workflows"))?;
    }
    assert_ne!(fs::canonicalize(&root)?, fs::canonicalize(&alias)?);
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"native-root\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
    )?;
    let workflow = root.join(".github/workflows/unsafe-review-first-pr.yml");
    let alias_workflow = alias.join(".github/workflows/unsafe-review-first-pr.yml");
    fs::write(&workflow, "name: native-owner-workflow\n")?;
    fs::write(&alias_workflow, "name: alias-owner-workflow\n")?;

    let proposal = init_handoff_proposal(temp.path(), &root)?;
    assert_eq!(proposal["mode"], "preview_only");
    assert_eq!(proposal["writes_repository"], false);
    assert_eq!(proposal["repository"]["cargo_manifest"], true);
    assert!(proposal["root"].is_null());
    assert_eq!(
        Path::new(proposal["root_display"].as_str().ok_or("root display")?),
        fs::canonicalize(&root)?
    );
    let file = &proposal["proposed_files"][0];
    assert_eq!(file["status"], "conflict");
    assert!(file["absolute_path"].is_null());
    let diff = file["diff"].as_str().ok_or("native conflict diff")?;
    assert_contains(diff, "native-owner-workflow");
    assert!(!diff.contains("alias-owner-workflow"));
    for key in [
        "doctor",
        "first_pr",
        "first_pr_artifacts",
        "review_baseline_separately",
    ] {
        assert!(
            proposal["commands"]
                .as_object()
                .ok_or("commands")?
                .contains_key(key)
        );
        assert!(
            proposal["commands"][key].is_null(),
            "ambiguous identity: {key}"
        );
    }
    for recommendation in proposal["recommendations"]
        .as_array()
        .ok_or("recommendations")?
    {
        for key in ["command", "ledger_path", "snapshot_path", "artifact"] {
            assert!(
                recommendation[key].is_null(),
                "ambiguous recommendation: {key}"
            );
        }
    }
    assert!(
        proposal["warnings"]
            .as_array()
            .ok_or("warnings")?
            .iter()
            .any(|warning| warning["code"] == "unrepresentable_path")
    );
    assert_eq!(
        proposal,
        init_handoff_proposal(temp.path(), &root)?,
        "native preview must remain deterministic"
    );
    assert_eq!(
        fs::read_to_string(&workflow)?,
        "name: native-owner-workflow\n"
    );
    assert_eq!(
        fs::read_to_string(&alias_workflow)?,
        "name: alias-owner-workflow\n"
    );
    assert!(!alias.join("Cargo.toml").exists());
    for destination in ["target", "policy", "badges", "unsafe-review-init.json"] {
        assert!(!root.join(destination).exists());
        assert!(!alias.join(destination).exists());
    }
    Ok(())
}

#[test]
fn init_handoffs_keep_foreign_root_base_and_output() -> Result<(), Box<dyn Error>> {
    let temp = TempDir::new("unsafe-review-init-foreign-root")?;
    let caller = temp.path().join("caller");
    let target = temp.path().join("target repo's $literal;name");
    init_handoff_repo(&caller)?;
    init_handoff_repo(&target)?;
    fs::write(
        caller.join("src/caller_only.rs"),
        "pub unsafe fn caller_only(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;
    fs::write(caller.join("src/inherited.rs"), "pub fn caller_safe() {}\n")?;
    let caller_before = work_tree_state(&caller)?;
    run_git(&target, &["update-ref", "refs/remotes/origin/main", "HEAD"])?;
    fs::write(
        target.join("src/lib.rs"),
        "pub unsafe fn changed_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(&target, &["add", "src/lib.rs"])?;
    run_git(&target, &["commit", "-qm", "changed seam"])?;

    // Relative input must remain usable after copying the handoff to another cwd.
    let relative_target = Path::new("..").join(target.file_name().ok_or("target name")?);
    let proposal = init_handoff_proposal(&caller, &relative_target)?;
    let absolute_proposal = init_handoff_proposal(&caller, &target)?;
    assert_eq!(proposal["commands"], absolute_proposal["commands"]);
    let resolved_target = PathBuf::from(proposal["root"].as_str().ok_or("resolved root")?);
    assert_eq!(
        fs::canonicalize(&resolved_target)?,
        fs::canonicalize(&target)?
    );
    let first_pr = proposal["commands"]["first_pr"]
        .as_str()
        .ok_or("first PR command missing despite resolvable base")?;
    assert_contains(first_pr, "--base origin/main");
    assert_contains(first_pr, "--out-dir");
    assert!(
        !target.join("target").exists(),
        "init must remain preview-only"
    );
    assert_eq!(work_tree_state(&caller)?, caller_before);

    let human = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .args(["unsafe-review", "init", "--root"])
            .arg(&target)
            .current_dir(&caller),
    )?;
    let human = String::from_utf8(human.stdout)?;
    for (label, key) in [("Doctor", "doctor"), ("First PR", "first_pr")] {
        let command = proposal["commands"][key].as_str().ok_or("command string")?;
        assert_contains(&human, &format!("- {label}: {command}\n"));
        let output = init_follow_handoff(&caller, command)?;
        if key == "doctor" {
            assert_contains(
                &String::from_utf8(output.stdout)?,
                &format!("workspace root: {}", resolved_target.display()),
            );
        }
    }
    let artifact_dir = PathBuf::from(
        proposal["commands"]["first_pr_artifacts"]
            .as_str()
            .ok_or("artifact destination")?,
    );
    assert_eq!(artifact_dir, resolved_target.join("target/unsafe-review"));
    let cards: Value = serde_json::from_str(&fs::read_to_string(artifact_dir.join("cards.json"))?)?;
    let cards = cards["cards"].as_array().ok_or("cards array")?;
    assert!(!cards.is_empty(), "changed unsafe seam must be selected");
    for card in cards {
        assert_eq!(card["site"]["file"], "src/lib.rs");
        assert_eq!(card["site"]["owner"], "changed_byte");
    }

    let recommendations = proposal["recommendations"]
        .as_array()
        .ok_or("recommendations")?;
    let badge = recommendations
        .iter()
        .find(|item| item["kind"] == "badge")
        .ok_or("badge")?;
    init_follow_handoff(&caller, badge["command"].as_str().ok_or("badge command")?)?;
    assert!(target.join("badges/unsafe-review.json").is_file());
    let expected_badges = temp.path().join("expected-badges");
    let caller_badges = temp.path().join("caller-badges");
    for (root, out) in [(&target, &expected_badges), (&caller, &caller_badges)] {
        checked_output(
            Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
                .args(["unsafe-review", "badges", "--root"])
                .arg(root)
                .arg("--out")
                .arg(out),
        )?;
    }
    let generated_badge = fs::read(target.join("badges/unsafe-review.json"))?;
    assert_eq!(
        generated_badge,
        fs::read(expected_badges.join("unsafe-review.json"))?
    );
    assert_ne!(
        generated_badge,
        fs::read(caller_badges.join("unsafe-review.json"))?
    );
    let baseline = recommendations
        .iter()
        .find(|item| item["kind"] == "baseline")
        .ok_or("baseline")?;
    let preview = init_follow_handoff(
        &caller,
        &format!(
            "{} --dry-run --format json",
            baseline["command"].as_str().ok_or("baseline command")?
        ),
    )?;
    let preview: Value = serde_json::from_slice(&preview.stdout)?;
    assert_eq!(preview["mode"], "preview");
    assert_eq!(preview["writes_files"], false);
    let debt_cards = preview["cards"].as_array().ok_or("baseline debt cards")?;
    for path in ["src/lib.rs", "src/inherited.rs"] {
        assert!(
            debt_cards.iter().any(|card| card["path"] == path),
            "missing target debt: {path}"
        );
    }
    assert!(
        !debt_cards
            .iter()
            .any(|card| card["path"] == "src/caller_only.rs")
    );
    assert_eq!(
        Path::new(baseline["ledger_path"].as_str().ok_or("ledger path")?),
        resolved_target.join("policy/unsafe-review-baseline.toml")
    );
    assert_eq!(preview["ledger_path"], baseline["ledger_path"]);
    assert_eq!(preview["snapshot_path"], baseline["snapshot_path"]);
    assert!(
        !target.join("policy").exists(),
        "baseline preview must not write"
    );

    // Repeating the copied PR command from a third cwd retains scope and output.
    init_follow_handoff(temp.path(), first_pr)?;
    let repeated: Value =
        serde_json::from_str(&fs::read_to_string(artifact_dir.join("cards.json"))?)?;
    assert_eq!(repeated["cards"].as_array().ok_or("repeated cards")?, cards);
    assert_eq!(work_tree_state(&caller)?, caller_before);
    for destination in ["target", "badges", "policy"] {
        assert!(
            !caller.join(destination).exists(),
            "handoff wrote into caller: {destination}"
        );
        assert!(
            !temp.path().join(destination).exists(),
            "handoff wrote into third cwd: {destination}"
        );
    }
    Ok(())
}

#[test]
fn init_missing_base_requires_input_instead_of_repo_scan() -> Result<(), Box<dyn Error>> {
    let temp = TempDir::new("unsafe-review-init-missing-base")?;
    for git_checkout in [false, true] {
        let root = temp
            .path()
            .join(if git_checkout { "git" } else { "no-git" });
        fs::create_dir_all(&root)?;
        if git_checkout {
            init_handoff_repo(&root)?;
        }
        let proposal = init_handoff_proposal(temp.path(), &root)?;
        assert!(
            proposal["commands"]
                .as_object()
                .ok_or("commands object")?
                .contains_key("first_pr")
        );
        assert!(
            proposal["commands"]["first_pr"].is_null(),
            "missing base must not offer an unconstrained PR: {proposal}"
        );
        let prerequisite = proposal["commands"]["first_pr_prerequisite"]
            .as_str()
            .ok_or("explicit missing-base prerequisite")?;
        assert_contains(prerequisite, "--base");
        assert_contains(prerequisite, "--diff");
        let human = checked_output(
            Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
                .args(["unsafe-review", "init", "--root"])
                .arg(&root),
        )?;
        assert_contains(&String::from_utf8(human.stdout)?, prerequisite);
        assert!(!root.join("target").exists());
    }
    Ok(())
}

#[test]
fn init_handoff_carries_each_detected_base() -> Result<(), Box<dyn Error>> {
    let temp = TempDir::new("unsafe-review-init-base-priority")?;
    let root = temp.path();
    init_handoff_repo(root)?;
    for reference in ["review-base", "main", "master"] {
        run_git(
            root,
            &[
                "update-ref",
                &format!("refs/remotes/origin/{reference}"),
                "HEAD",
            ],
        )?;
    }
    run_git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/review-base",
        ],
    )?;
    for (reference, remove) in [
        ("origin/review-base", "refs/remotes/origin/HEAD"),
        ("origin/main", "refs/remotes/origin/main"),
        ("origin/master", "refs/remotes/origin/master"),
    ] {
        let proposal = init_handoff_proposal(root, root)?;
        assert_eq!(proposal["repository"]["base_ref"], reference);
        assert_contains(
            proposal["commands"]["first_pr"]
                .as_str()
                .ok_or("PR command")?,
            &format!("--base {reference}"),
        );
        if remove.ends_with("HEAD") {
            run_git(root, &["symbolic-ref", "--delete", remove])?;
        } else {
            run_git(root, &["update-ref", "-d", remove])?;
        }
    }
    Ok(())
}

fn init_handoff_repo(root: &Path) -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(root.join("src"))?;
    run_git(root, &["init", "-q"])?;
    run_git(root, &["config", "user.email", "init@example.test"])?;
    run_git(root, &["config", "user.name", "init handoff test"])?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"init-handoff\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(root.join(".gitignore"), "target/\nbadges/\n")?;
    fs::write(root.join("src/lib.rs"), "pub fn base() {}\n")?;
    fs::write(
        root.join("src/inherited.rs"),
        "pub unsafe fn inherited_only(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;
    run_git(root, &["add", "."])?;
    run_git(root, &["commit", "-qm", "base"])?;
    Ok(())
}

fn init_handoff_proposal(caller: &Path, root: &Path) -> Result<Value, Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .args(["unsafe-review", "init", "--root"])
            .arg(root)
            .args(["--format", "json"])
            .current_dir(caller),
    )?;
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn init_follow_handoff(caller: &Path, generated: &str) -> Result<Output, Box<dyn Error>> {
    // Substitute only the executable, leaving the actual generated shell arguments intact.
    let arguments = generated
        .strip_prefix("unsafe-review ")
        .ok_or("handoff executable")?;
    let mut shell = if cfg!(windows) {
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command"]);
        command.arg(format!("function unsafe_review_test {{ & $env:UNSAFE_REVIEW_TEST_BIN unsafe-review @args }}; unsafe_review_test {arguments}; exit $LASTEXITCODE"));
        command
    } else {
        let mut command = Command::new("sh");
        command.arg("-c").arg(format!("unsafe_review_test() {{ \"$UNSAFE_REVIEW_TEST_BIN\" unsafe-review \"$@\"; }}; unsafe_review_test {arguments}"));
        command
    };
    checked_output(
        shell
            .env(
                "UNSAFE_REVIEW_TEST_BIN",
                env!("CARGO_BIN_EXE_cargo-unsafe-review"),
            )
            .current_dir(caller),
    )
}

#[test]
fn cargo_bin_policy_violation_exits_1_not_2() -> Result<(), Box<dyn Error>> {
    // Exit-code contract: cargo-unsafe-review must exit 1 for policy violations
    // (no-new-debt) and exit 2 only for tool errors. Before the fix, the binary
    // mapped every RunFailure to exit 2, making policy failures indistinguishable
    // from crashes in CI scripts.
    let fixture = fixture_root("raw_pointer_alignment");

    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("check")
        .arg("--root")
        .arg(&fixture)
        .arg("--diff")
        .arg(fixture.join("change.diff"))
        .arg("--format")
        .arg("json")
        .arg("--policy")
        .arg("no-new-debt")
        .output()?;

    assert!(
        !output.status.success(),
        "no-new-debt violation must exit non-zero"
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "no-new-debt violation must exit 1 (policy), not 2 (tool error)"
    );
    let stderr = String::from_utf8(output.stderr)?;
    assert!(
        stderr.contains("policy:"),
        "stderr must carry the 'policy:' category prefix: {stderr}"
    );

    Ok(())
}

/// #2006 regression: a `--max-cards` capped `first-pr` run must not be
/// indistinguishable from a complete one on the front door.
///
/// Before the fix the capped run printed a smaller "Review cards" / "Open
/// actionable gaps" pair and nothing else, so it was byte-shaped exactly like a
/// genuine smaller result. The same root is run twice — capped and complete —
/// and only the capped run may carry the disclosure.
///
/// Drift-lock: drop the `capped_scan_notice` print in `print_first_pr_overview` → RED.
#[test]
fn capped_first_pr_run_discloses_the_cap_on_the_terminal() -> Result<(), Box<dyn Error>> {
    let temp = TempDir::new("unsafe-review-cli-capped-disclosure-e2e")?;
    let scan_root = temp.path().join("fixture");
    fs::create_dir_all(scan_root.join("src"))?;
    fs::write(
        scan_root.join("Cargo.toml"),
        "[package]\nname = \"capped-disclosure-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(
        scan_root.join("src/lib.rs"),
        "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n\
         pub unsafe fn bravo(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;
    // first-pr is diff-scoped; supply the change that introduced both sites so the
    // run does not fall back to `git diff` against a non-repository.
    let diff_path = scan_root.join("change.diff");
    fs::write(
        &diff_path,
        "diff --git a/src/lib.rs b/src/lib.rs\n\
         --- a/src/lib.rs\n\
         +++ b/src/lib.rs\n\
         @@ -1,0 +1,2 @@\n\
         +pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n\
         +pub unsafe fn bravo(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;

    let run = |out_dir: &Path, cap: Option<&str>| -> Result<String, Box<dyn Error>> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
        command
            .arg("unsafe-review")
            .arg("first-pr")
            .arg("--root")
            .arg(&scan_root)
            .arg("--diff")
            .arg(&diff_path)
            .arg("--out-dir")
            .arg(out_dir);
        if let Some(cap) = cap {
            command.arg("--max-cards").arg(cap);
        }
        let output = command.output()?;
        assert!(
            output.status.success(),
            "first-pr run must exit 0: status={:?}\nstderr:\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr),
        );
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    };

    let capped = run(&temp.path().join("capped"), Some("1"))?;
    let complete = run(&temp.path().join("complete"), None)?;

    assert!(
        capped.contains("Partial scan:"),
        "a capped run must disclose the cap on the terminal, got:\n{capped}"
    );
    assert!(
        capped.contains("--max-cards 1"),
        "the disclosure must name the cap that bound the run, got:\n{capped}"
    );
    assert!(
        capped.contains("Retry without cap: unsafe-review first-pr")
            && capped.contains("--root")
            && capped.contains("--diff")
            && capped.contains("--out-dir"),
        "a capped run must provide an exact retry command, got:\n{capped}"
    );
    assert!(
        !complete.contains("Partial scan:"),
        "a complete run must not claim to be partial, got:\n{complete}"
    );
    // The disclosure is the ONLY thing distinguishing the two headline blocks —
    // that is precisely the bug, so assert the counts really do differ.
    assert!(
        capped.contains("- Scope: 1 ReviewCard"),
        "capped run must report the reduced card count, got:\n{capped}"
    );
    assert!(
        !complete.contains("- Scope: 1 ReviewCard"),
        "fixture must yield more than one card uncapped, got:\n{complete}"
    );

    Ok(())
}

/// #2006 regression: the capped state must reach the structured artifacts too,
/// so a machine consumer cannot read a truncated bundle as a complete inventory.
///
/// Drift-lock: stop projecting `scan_capped` into `cards.json` or the gate
/// manifest → RED.
#[test]
fn capped_first_pr_run_marks_cards_json_and_gate_manifest() -> Result<(), Box<dyn Error>> {
    let temp = TempDir::new("unsafe-review-cli-capped-artifacts-e2e")?;
    let scan_root = temp.path().join("fixture");
    fs::create_dir_all(scan_root.join("src"))?;
    fs::write(
        scan_root.join("Cargo.toml"),
        "[package]\nname = \"capped-artifacts-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(
        scan_root.join("src/lib.rs"),
        "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n\
         pub unsafe fn bravo(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;
    // first-pr is diff-scoped; supply the change that introduced both sites so the
    // run does not fall back to `git diff` against a non-repository.
    let diff_path = scan_root.join("change.diff");
    fs::write(
        &diff_path,
        "diff --git a/src/lib.rs b/src/lib.rs\n\
         --- a/src/lib.rs\n\
         +++ b/src/lib.rs\n\
         @@ -1,0 +1,2 @@\n\
         +pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n\
         +pub unsafe fn bravo(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;

    let out_dir = temp.path().join("bundle");
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("first-pr")
        .arg("--root")
        .arg(&scan_root)
        .arg("--diff")
        .arg(&diff_path)
        .arg("--out-dir")
        .arg(&out_dir)
        .arg("--max-cards")
        .arg("1")
        .output()?;
    assert!(
        output.status.success(),
        "capped first-pr must exit 0: {:?}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
    );

    let cards: Value = serde_json::from_str(&fs::read_to_string(out_dir.join("cards.json"))?)?;
    assert_eq!(
        cards["summary"]["scan_capped"], true,
        "cards.json summary must mark the run capped: {}",
        cards["summary"]
    );
    assert_eq!(
        cards["summary"]["card_cap"], 1,
        "cards.json summary must carry the cap: {}",
        cards["summary"]
    );
    assert!(
        cards["summary"]["unsafe_sites"].as_u64() > cards["summary"]["cards"].as_u64(),
        "a capped run must show more discovered sites than emitted cards: {}",
        cards["summary"]
    );

    let gate: Value = serde_json::from_str(&fs::read_to_string(
        out_dir.join("unsafe-review-gate.json"),
    )?)?;
    assert_eq!(
        gate["scan_capped"], true,
        "the gate manifest must disclose the cap alongside its movement counts: {gate}"
    );
    assert_eq!(
        gate["card_cap"], 1,
        "the gate manifest must carry the cap value: {gate}"
    );
    // The manifest stays advisory — disclosure is not a verdict.
    assert_eq!(
        gate["status"], "advisory",
        "cap disclosure must not change the advisory posture: {gate}"
    );

    let pr_summary = fs::read_to_string(out_dir.join("pr-summary.md"))?;
    assert!(
        pr_summary.contains("Partial scan:"),
        "the PR summary must disclose the cap next to its counts:\n{pr_summary}"
    );

    Ok(())
}

/// Bug A regression: a capped repo scan must report stop_reason=max_cards and exit 0
/// even when `--timeout-seconds` is supplied.  Before the fix, the timed_out()
/// guard could fire on the terminal capped event (stop_reason=MaxCards) if the
/// timeout clock elapsed by the time that event arrived, causing the scan to be
/// mislabelled as stop_reason=timeout and exit 2.
#[test]
fn repo_capped_scan_reports_max_cards_not_timeout() -> Result<(), Box<dyn Error>> {
    // Build a temp fixture with two unsafe files so --max-cards=1 stops early.
    let temp = TempDir::new("unsafe-review-cli-capped-timeout-e2e")?;
    let scan_root = temp.path().join("fixture");
    fs::create_dir_all(scan_root.join("src"))?;
    fs::write(
        scan_root.join("Cargo.toml"),
        "[package]\nname = \"capped-timeout-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(
        scan_root.join("src/lib.rs"),
        "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;
    fs::write(
        scan_root.join("src/beta.rs"),
        "pub unsafe fn beta(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;

    let report_path = temp.path().join("repo.json");
    let status_path = temp.path().join("repo.json.status.json");

    // A capped scan must exit 0 (not 2), even with --timeout-seconds supplied.
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("repo")
        .arg("--root")
        .arg(&scan_root)
        .arg("--format")
        .arg("json")
        .arg("--out")
        .arg(&report_path)
        .arg("--max-cards")
        .arg("1")
        .arg("--timeout-seconds")
        .arg("300")
        .output()?;

    assert!(
        output.status.success(),
        "capped scan must exit 0 (not tool-error 2): status={:?}\nstderr:\n{}\nstdout:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "capped scan must exit 0, not 1 or 2"
    );

    // Status sidecar must carry stop_reason=max_cards, not timeout.
    assert!(
        status_path.exists(),
        "capped scan must write a status sidecar"
    );
    let status_json = fs::read_to_string(&status_path)?;
    let status: Value = serde_json::from_str(&status_json)?;
    assert_eq!(
        status["stop_reason"], "max_cards",
        "capped scan stop_reason must be max_cards, not timeout or error: {}",
        status_json
    );
    assert_eq!(
        status["phase"], "complete",
        "capped scan phase must be complete: {status_json}"
    );
    assert_eq!(
        status["operator"]["state"], "capped",
        "capped scan operator state must be capped: {status_json}"
    );
    assert_eq!(
        status["operator"]["downstream_consumable"], true,
        "capped scan must be downstream-consumable: {status_json}"
    );

    Ok(())
}

/// Bug B regression: the capped arm of the repo-scan operator guidance must
/// describe card-level truncation (all files scanned, card list capped), not
/// file-level truncation (which only applies to genuinely file-truncated paths).
/// Under `--max-cards`, all files ARE scanned — only the card list is trimmed.
#[test]
fn repo_capped_scan_operator_json_uses_card_level_wording() -> Result<(), Box<dyn Error>> {
    // Build a temp fixture with two unsafe files; cap at 1 card.
    let temp = TempDir::new("unsafe-review-cli-capped-wording-e2e")?;
    let scan_root = temp.path().join("fixture");
    fs::create_dir_all(scan_root.join("src"))?;
    fs::write(
        scan_root.join("Cargo.toml"),
        "[package]\nname = \"capped-wording-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(
        scan_root.join("src/lib.rs"),
        "pub unsafe fn alpha(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;
    fs::write(
        scan_root.join("src/beta.rs"),
        "pub unsafe fn beta(ptr: *const u8) -> u8 { unsafe { *ptr } }\n",
    )?;

    let report_path = temp.path().join("repo.json");
    let status_path = temp.path().join("repo.json.status.json");

    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("repo")
        .arg("--root")
        .arg(&scan_root)
        .arg("--format")
        .arg("json")
        .arg("--out")
        .arg(&report_path)
        .arg("--max-cards")
        .arg("1")
        .output()?;

    assert!(
        output.status.success(),
        "capped scan must exit 0: status={:?}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
    );

    assert!(
        status_path.exists(),
        "capped scan must write a status sidecar"
    );
    let status_json = fs::read_to_string(&status_path)?;
    let status: Value = serde_json::from_str(&status_json)?;

    let limitation = status["operator"]["partial_report_limitation"]
        .as_str()
        .unwrap_or("");
    // Card-level wording: all files were scanned; the cap applies to the card list.
    assert!(
        limitation.contains("All files scanned"),
        "capped operator limitation must say all files were scanned (card-level, not file-level): {limitation}"
    );
    assert!(
        limitation.contains("card list truncated") || limitation.contains("--max-cards"),
        "capped operator limitation must describe card list truncation: {limitation}"
    );
    assert!(
        limitation.contains("cap=1"),
        "capped operator limitation must embed the configured cap value: {limitation}"
    );
    // Must NOT use the old file-level snapshot wording.
    assert!(
        !limitation.contains("Completed-file snapshot only"),
        "capped operator limitation must not use file-level snapshot wording: {limitation}"
    );

    Ok(())
}

/// Hostile source-shape regression: a large but valid Rust file must remain a
/// truthful repo scan input rather than panic, silently fall back, or emit an
/// empty success report.
#[test]
fn repo_huge_source_file_scans_without_panic_or_scope_fallback() -> Result<(), Box<dyn Error>> {
    let temp = TempDir::new("unsafe-review-cli-huge-source-e2e")?;
    let scan_root = temp.path().join("fixture");
    fs::create_dir_all(scan_root.join("src"))?;
    fs::write(
        scan_root.join("Cargo.toml"),
        "[package]\nname = \"huge-source-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
    )?;
    let padding = "// bounded hostile-source padding for scan coverage\n".repeat(24_000);
    let source = format!(
        "{padding}pub unsafe fn read_byte(ptr: *const u8) -> u8 {{\n    unsafe {{ *ptr }}\n}}\n"
    );
    assert!(
        source.len() > 1_000_000,
        "fixture must exercise a large source file"
    );
    fs::write(scan_root.join("src/lib.rs"), source)?;

    let report_path = temp.path().join("repo.json");
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("repo")
        .arg("--root")
        .arg(&scan_root)
        .arg("--format")
        .arg("json")
        .arg("--out")
        .arg(&report_path)
        .output()?;

    assert!(
        output.status.success(),
        "large source scan must not panic or fail: status={:?}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
    );
    let report: Value = serde_json::from_str(&fs::read_to_string(&report_path)?)?;
    assert_eq!(report["scope"], "repo");
    assert_eq!(report["summary"]["rust_files"], 1);
    assert!(report["summary"]["cards"].as_u64().unwrap_or(0) >= 1);
    assert!(
        report["cards"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|card| card["operation_family"] == "raw_pointer_deref"),
        "large source scan must preserve the raw-pointer dereference card: {report}"
    );
    Ok(())
}

fn assert_contains(haystack: &str, needle: &str) {
    assert!(
        haystack.contains(needle),
        "expected stdout to contain `{needle}`\nstdout:\n{haystack}"
    );
}

fn assert_not_contains(haystack: &str, needle: &str) {
    assert!(
        !haystack.contains(needle),
        "expected stdout not to contain `{needle}`\nstdout:\n{haystack}"
    );
}

fn rendered_shell_path(path: &Path) -> String {
    let raw = if cfg!(windows) {
        path.display().to_string().replace('\\', "/")
    } else {
        path.display().to_string()
    };
    if raw
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-'))
    {
        raw
    } else {
        format!("\"{}\"", raw.replace('"', "\\\""))
    }
}

fn rendered_pr_setup_path(path: &Path) -> String {
    let raw = path.display().to_string();
    if cfg!(windows) {
        format!("\"{}\"", raw.replace('\\', "/"))
    } else {
        format!("\"{}\"", raw)
    }
}

fn assert_order(haystack: &str, before: &str, after: &str) {
    let before_idx = haystack.find(before);
    let after_idx = haystack.find(after);
    assert!(
        matches!((before_idx, after_idx), (Some(left), Some(right)) if left < right),
        "expected `{before}` to appear before `{after}`\nstdout:\n{haystack}"
    );
}

/// Return a forward-slash-normalised display string for a path, matching the
/// normalisation applied by `artifact_path_display` in the console output.
fn path_display_fwd(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn checked_output(command: &mut Command) -> Result<Output, Box<dyn Error>> {
    let output = command.output()?;
    if output.status.success() {
        return Ok(output);
    }
    Err(format!(
        "command failed with status {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .into())
}

fn fixture_root(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}

struct ExactPrFixtureRepo {
    temp: TempDir,
    root: PathBuf,
    base_sha: String,
    head_sha: String,
}

fn exact_pr_fixture_repo(prefix: &str) -> Result<ExactPrFixtureRepo, Box<dyn Error>> {
    let temp = TempDir::new(prefix)?;
    let root = temp.path().join("repo");
    fs::create_dir_all(root.join("src"))?;
    run_git(&root, &["init"])?;
    run_git(
        &root,
        &["config", "user.email", "unsafe-review@example.test"],
    )?;
    run_git(&root, &["config", "user.name", "unsafe-review test"])?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"exact-pr-fixture\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
    )?;
    fs::write(root.join("src/lib.rs"), "pub fn read_byte() -> u8 { 0 }\n")?;
    run_git(&root, &["add", "."])?;
    run_git(&root, &["commit", "-m", "base"])?;
    let base_sha = run_git(&root, &["rev-parse", "HEAD"])?;

    fs::write(
        root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(&root, &["add", "."])?;
    run_git(&root, &["commit", "-m", "head"])?;
    let head_sha = run_git(&root, &["rev-parse", "HEAD"])?;

    Ok(ExactPrFixtureRepo {
        temp,
        root,
        base_sha,
        head_sha,
    })
}

fn run_git(repo: &Path, args: &[&str]) -> Result<String, Box<dyn Error>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "git {:?} failed with status {:?}\nstdout:\n{}\nstderr:\n{}",
            args,
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Result<Self, Box<dyn Error>> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn scope_names_staged_state() -> Result<(), Box<dyn Error>> {
    let temp = TempDir::new("unsafe-review-scope-e2e")?;
    let root = temp.path();
    run_git(root, &["init", "-q"])?;
    run_git(root, &["config", "user.email", "test@example.com"])?;
    run_git(root, &["config", "user.name", "scope-e2e"])?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"scope-demo\"\nversion = \"0.1.0\"\n\n[features]\ndefault = []\nfast = []\n",
    )?;
    fs::write(root.join("src/lib.rs"), "pub fn base() {}\n")?;
    run_git(root, &["add", "."])?;
    run_git(root, &["commit", "-qm", "base"])?;
    fs::write(root.join("src/lib.rs"), "pub fn staged() {}\n")?;
    run_git(root, &["add", "src/lib.rs"])?;

    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("scope")
            .arg("--root")
            .arg(root)
            .arg("--staged")
            .arg("--format")
            .arg("json"),
    )?;
    let value: Value = serde_json::from_str(&String::from_utf8(output.stdout)?)?;
    assert_eq!(value["changeset"]["scope"], "staged");
    assert!(
        value["changeset"]["digest"]
            .as_str()
            .unwrap_or_default()
            .starts_with("changeset-sha256:"),
        "change set must carry its subject digest: {value}"
    );
    assert_eq!(
        value["changeset"]["included_files"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert!(
        value["changeset"]["identities"]["index_state"].is_string(),
        "staged scope must pin the index state: {value}"
    );
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("scope")
            .arg("--root")
            .arg(root)
            .arg("--staged"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    assert!(
        stdout.contains("scope: staged"),
        "human scope names the scope: {stdout}"
    );
    assert!(
        stdout.contains("digest: changeset-sha256:"),
        "human scope names the subject digest: {stdout}"
    );
    Ok(())
}

#[test]
fn check_configuration_names_gated_cards_under_selection() -> Result<(), Box<dyn Error>> {
    // Two cfg-gated unsafe fns added on top of a base commit: under
    // (--features fast, --target aarch64) both are active; under a
    // contradictory selection both are inactive; default runs print no
    // configuration section at all so golden output stays byte-stable.
    let temp = TempDir::new("unsafe-review-configuration-e2e")?;
    let root = temp.path();
    run_git(root, &["init", "-q"])?;
    run_git(root, &["config", "user.email", "test@example.com"])?;
    run_git(root, &["config", "user.name", "configuration-e2e"])?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"configuration-demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\ndefault = []\nfast = []\n",
    )?;
    fs::write(
        root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(root, &["add", "."])?;
    run_git(root, &["commit", "-qm", "base"])?;
    let base = run_git(root, &["rev-parse", "HEAD"])?;
    fs::write(
        root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n\n#[cfg(feature = \"fast\")]\npub unsafe fn read_fast(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n\n#[cfg(target_arch = \"aarch64\")]\npub unsafe fn read_neon(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(root, &["add", "."])?;
    run_git(root, &["commit", "-qm", "head"])?;

    let run = |extra: &[&str], format: &str| -> Result<serde_json::Value, Box<dyn Error>> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
        command
            .arg("unsafe-review")
            .arg("check")
            .arg("--root")
            .arg(root)
            .arg("--base")
            .arg(&base)
            .arg("--format")
            .arg(format);
        for flag in extra {
            command.arg(flag);
        }
        let output = checked_output(&mut command)?;
        Ok(serde_json::from_str(&String::from_utf8(output.stdout)?)?)
    };

    let active = run(
        &["--features", "fast", "--target", "aarch64-apple-darwin"],
        "json",
    )?;
    assert!(
        active["cards"].as_array().map(Vec::len).unwrap_or_default() >= 2,
        "gated unsafe fns must produce cards: {active}"
    );
    // Each gated fn yields two subjects (the fn-signature card and the
    // operation card inside its body); structural scope gates both, where
    // the old line-window scan only saw the in-body operations.
    assert_eq!(active["configuration"]["gated_cards"], 4);
    assert_eq!(active["configuration"]["active"], 4);
    assert_eq!(active["configuration"]["inactive"], 0);
    assert!(
        active["configuration"]["environment_digest"]
            .as_str()
            .unwrap_or_default()
            .starts_with("environment-sha256:"),
        "configuration names the envelope digest: {active}"
    );

    let inactive = run(
        &[
            "--no-default-features",
            "--target",
            "x86_64-unknown-linux-gnu",
        ],
        "json",
    )?;
    assert_eq!(inactive["configuration"]["gated_cards"], 4);
    assert_eq!(inactive["configuration"]["active"], 0);
    assert_eq!(inactive["configuration"]["inactive"], 4);

    let plain = run(&[], "json")?;
    assert!(
        plain.get("configuration").is_none(),
        "default runs must not gain a configuration key: {plain}"
    );
    Ok(())
}

#[test]
fn check_aperture_reports_manifest_only_when_requested() -> Result<(), Box<dyn Error>> {
    // The aperture manifest is opt-in: `--aperture` adds a versioned
    // `aperture` section to human/json output, default runs stay
    // byte-stable without it, and an envelope selection plus `--aperture`
    // renders both sections with the envelope reflected in the manifest.
    let temp = TempDir::new("unsafe-review-aperture-e2e")?;
    let root = temp.path();
    run_git(root, &["init", "-q"])?;
    run_git(root, &["config", "user.email", "test@example.com"])?;
    run_git(root, &["config", "user.name", "aperture-e2e"])?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"aperture-demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[features]\ndefault = []\nfast = []\n",
    )?;
    fs::write(
        root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(root, &["add", "."])?;
    run_git(root, &["commit", "-qm", "base"])?;
    let base = run_git(root, &["rev-parse", "HEAD"])?;
    fs::write(
        root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n\n#[cfg(feature = \"fast\")]\npub unsafe fn read_fast(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(root, &["add", "."])?;
    run_git(root, &["commit", "-qm", "head"])?;

    let run = |extra: &[&str], format: &str| -> Result<serde_json::Value, Box<dyn Error>> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
        command
            .arg("unsafe-review")
            .arg("check")
            .arg("--root")
            .arg(root)
            .arg("--base")
            .arg(&base)
            .arg("--format")
            .arg(format);
        for flag in extra {
            command.arg(flag);
        }
        let output = checked_output(&mut command)?;
        Ok(serde_json::from_str(&String::from_utf8(output.stdout)?)?)
    };

    let plain = run(&[], "json")?;
    assert!(
        plain.get("aperture").is_none(),
        "default runs must not gain an aperture key: {plain}"
    );

    let manifest = run(&["--aperture"], "json")?;
    let aperture = &manifest["aperture"];
    assert_eq!(aperture["schema_version"], 1);
    assert!(
        aperture["digest"]
            .as_str()
            .unwrap_or_default()
            .starts_with("aperture-sha256:"),
        "manifest names its digest: {aperture}"
    );
    assert_eq!(aperture["scope"], "diff");
    // ApertureFiles declares native PathBuf values; compare the exact population.
    let analyzed_files: Vec<PathBuf> =
        serde_json::from_value(aperture["files"]["analyzed_diff_files"].clone())?;
    assert_eq!(
        analyzed_files,
        vec![PathBuf::from("src").join("lib.rs")],
        "manifest names exactly the analyzed files: {aperture}"
    );
    assert_eq!(aperture["configuration"]["envelope_selected"], false);
    assert!(
        aperture["limitations"]
            .as_array()
            .map(Vec::len)
            .unwrap_or_default()
            >= 1,
        "manifest always states its limitations: {aperture}"
    );

    let both = run(&["--aperture", "--features", "fast"], "json")?;
    assert!(
        both.get("configuration").is_some(),
        "envelope runs keep the configuration section: {both}"
    );
    assert_eq!(both["aperture"]["configuration"]["envelope_selected"], true);
    assert_eq!(both["aperture"]["configuration"]["gated_cards"], 2);
    Ok(())
}

#[test]
fn check_impact_reselects_unchanged_seams_by_owner() -> Result<(), Box<dyn Error>> {
    // Same-owner impact is opt-in: `--impact` relates changed guard and
    // contract lines to the unchanged unsafe subjects in their owner,
    // leaves other owners alone, and default runs stay byte-stable.
    let temp = TempDir::new("unsafe-review-impact-e2e")?;
    let root = temp.path();
    run_git(root, &["init", "-q"])?;
    run_git(root, &["config", "user.email", "test@example.com"])?;
    run_git(root, &["config", "user.name", "impact-e2e"])?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"impact-demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    fs::write(
        root.join("src/lib.rs"),
        "/// # Safety\n/// Caller holds the buffer.\npub unsafe fn read_checked(ptr: *const u8, len: usize) -> u8 {\n    // padding one\n    // padding two\n    // padding three\n    // padding four\n    // padding five\n    // padding six\n    if len == 0 {\n        return 0;\n    }\n    unsafe { *ptr }\n}\n\npub unsafe fn read_other(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(root, &["add", "."])?;
    run_git(root, &["commit", "-qm", "base"])?;
    let base = run_git(root, &["rev-parse", "HEAD"])?;
    fs::write(
        root.join("src/lib.rs"),
        "/// # Safety (exclusive)\n/// Caller holds the buffer.\npub unsafe fn read_checked(ptr: *const u8, len: usize) -> u8 {\n    // padding one\n    // padding two\n    // padding three\n    // padding four\n    // padding five\n    // padding six\n    if len == 0 {\n        return 1;\n    }\n    unsafe { *ptr }\n}\n\npub unsafe fn read_other(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(root, &["add", "."])?;
    run_git(root, &["commit", "-qm", "head"])?;

    let run = |extra: &[&str], format: &str| -> Result<serde_json::Value, Box<dyn Error>> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
        command
            .arg("unsafe-review")
            .arg("check")
            .arg("--root")
            .arg(root)
            .arg("--base")
            .arg(&base)
            .arg("--format")
            .arg(format);
        for flag in extra {
            command.arg(flag);
        }
        let output = checked_output(&mut command)?;
        Ok(serde_json::from_str(&String::from_utf8(output.stdout)?)?)
    };

    let plain = run(&[], "json")?;
    assert!(
        plain.get("impact").is_none(),
        "default runs must not gain an impact key: {plain}"
    );

    let inventory = run(&["--impact"], "json")?;
    let impact = &inventory["impact"];
    assert_eq!(impact["schema_version"], 1);
    assert!(
        impact["digest"]
            .as_str()
            .unwrap_or_default()
            .starts_with("impact-sha256:"),
        "inventory names its digest: {impact}"
    );
    let affected = impact["affected"].as_array().cloned().unwrap_or_default();
    assert!(
        !affected.is_empty(),
        "changed guard and contract must reselect the unchanged operation: {impact}"
    );
    assert!(
        affected.iter().all(|seam| seam["owner"] == "read_checked"),
        "only the changed owner is affected: {impact}"
    );
    let causes: Vec<&str> = affected
        .iter()
        .filter_map(|seam| seam["cause"].as_str())
        .collect();
    assert!(
        causes.contains(&"enclosing_owner_changed"),
        "guard edit is an owner cause: {impact}"
    );
    assert!(
        causes.contains(&"safety_contract_changed"),
        "contract edit is a contract cause: {impact}"
    );
    let items = impact["items"].as_array().cloned().unwrap_or_default();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["owner"], "read_checked");
    assert_eq!(items[0]["code_changed"], true);
    assert_eq!(items[0]["contract_changed"], true);
    Ok(())
}

#[test]
fn check_stages_distinguish_pending_and_evaluated_impact() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("unsafe-review-stages-impact")?;
    let source = r#"pub unsafe fn guarded(ptr: *const u8, len: usize) -> u8 {
    if len == 0 { return 0; }
    unsafe { *ptr }
}

pub unsafe fn neighbor(ptr: *const u8) -> u8 {
    // SAFETY: caller supplies readable storage.
    unsafe { *ptr }
}
"#;
    let file = root.join("src/lib.rs");
    fs::write(&file, source)?;
    run_git(&root, &["commit", "-qam", "base"])?;
    let base = run_git(&root, &["rev-parse", "HEAD"])?;
    fs::write(
        file,
        source
            .replace("len == 0", "len < 2")
            .replace("storage", "bytes"),
    )?;
    run_git(&root, &["commit", "-qam", "guard and rationale"])?;

    let check = |flags: &[&str]| -> Result<Value, Box<dyn Error>> {
        let output = checked_output(
            Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
                .args(["unsafe-review", "check", "--root"])
                .arg(&root)
                .args(["--base", &base, "--format", "json", "--stages"])
                .args(flags),
        )?;
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    let pending = check(&[])?;
    let evaluated = check(&["--impact"])?;
    assert_eq!(pending["cards"], evaluated["cards"]);
    for (report, expected) in [(&pending, "pending"), (&evaluated, "available")] {
        let stages = report["stages"]["stages"]
            .as_array()
            .ok_or("missing stages")?;
        // Evaluating same-owner impact alone cannot establish route readiness.
        for (stage, name, state) in [
            (
                "affected_subjects_analyzed",
                "affected_seam_analysis",
                expected,
            ),
            ("action_ready", "route_readiness", "pending"),
        ] {
            let fact = stages
                .iter()
                .find(|record| record["stage"] == stage)
                .and_then(|record| record["required_facts"].as_array())
                .and_then(|facts| facts.iter().find(|fact| fact["name"] == name))
                .ok_or_else(|| format!("missing {name}"))?;
            assert_eq!(fact["required"], true, "{name}");
            assert_eq!(fact["state"], state, "{name}");
        }
    }

    // Both reads are in scope. Only the guard edit changes owner code.
    let cards = evaluated["cards"].as_array().ok_or("missing cards")?;
    let edges = evaluated["impact"]["affected"]
        .as_array()
        .ok_or("missing impact")?;
    let read_id = |line: u64| {
        cards
            .iter()
            .find(|card| {
                card["site"]["line"] == line && card["operation_family"] == "raw_pointer_deref"
            })
            .and_then(|card| card["id"].as_str())
            .ok_or("missing read")
    };
    let guarded = read_id(3)?;
    let neighbor = read_id(8)?;
    assert!(edges.iter().any(|edge| edge["card_id"] == guarded
        && edge["owner"] == "guarded"
        && edge["cause"] == "enclosing_owner_changed"
        && edge["changed_lines"] == serde_json::json!([2])));
    assert!(
        edges
            .iter()
            .all(|edge| edge["card_id"] != neighbor && edge["owner"] != "neighbor")
    );
    assert!(
        evaluated["impact"]["limitations"]
            .as_array()
            .ok_or("missing limitations")?
            .iter()
            .filter_map(Value::as_str)
            .any(|note| note.contains("neighbor") && note.contains("call-site SAFETY"))
    );
    Ok(())
}

fn work_fixture_repo(prefix: &str) -> Result<(TempDir, PathBuf), Box<dyn Error>> {
    let temp = TempDir::new(prefix)?;
    let root = temp.path().to_path_buf();
    run_git(&root, &["init", "-q"])?;
    run_git(&root, &["config", "user.email", "test@example.com"])?;
    run_git(&root, &["config", "user.name", "work-e2e"])?;
    fs::create_dir_all(root.join("src"))?;
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"work-demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )?;
    fs::write(root.join("src/lib.rs"), "pub fn base() {}\n")?;
    run_git(&root, &["add", "."])?;
    run_git(&root, &["commit", "-qm", "base"])?;
    Ok((temp, root))
}

fn work_tree_state(root: &Path) -> Result<String, Box<dyn Error>> {
    let staged = run_git(root, &["diff", "--cached"])?;
    let unstaged = run_git(root, &["diff"])?;
    let status = run_git(root, &["status", "--porcelain"])?;
    Ok(format!("{staged}\n---\n{unstaged}\n---\n{status}"))
}

fn work_binary() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
    command.arg("unsafe-review").arg("work");
    command
}

#[test]
fn work_staged_reviews_index_without_shell_diff() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("unsafe-review-work-staged-e2e")?;
    fs::write(
        root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(&root, &["add", "src/lib.rs"])?;
    let before = work_tree_state(&root)?;

    let output = checked_output(
        work_binary()
            .arg("--root")
            .arg(&root)
            .arg("--staged")
            .arg("--short"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    assert_contains(
        &stdout,
        "unsafe-review work: staged changes (HEAD -> index)",
    );
    assert_contains(&stdout, "scope: staged, HEAD ");
    assert_contains(&stdout, "included: src/lib.rs");
    assert_contains(&stdout, "changeset ");
    assert_contains(&stdout, "read_byte");
    assert_contains(
        &stdout,
        "recheck this scope: unsafe-review work --staged --root",
    );
    assert_contains(&stdout, "scope identity: unsafe-review scope --root");

    // The authoring loop must not move the index or worktree.
    assert_eq!(work_tree_state(&root)?, before);

    // Execute the generated recheck command: same scope, same result shape.
    let recheck = checked_output(
        work_binary()
            .arg("--root")
            .arg(&root)
            .arg("--staged")
            .arg("--short"),
    )?;
    let recheck_stdout = String::from_utf8(recheck.stdout)?;
    assert_contains(&recheck_stdout, "scope: staged, HEAD ");

    // Execute the generated explain command for the top JSON card.
    let json_output = checked_output(
        work_binary()
            .arg("--root")
            .arg(&root)
            .arg("--staged")
            .arg("--json"),
    )?;
    let value: Value = serde_json::from_str(&String::from_utf8(json_output.stdout)?)?;
    let card_id = value["cards"][0]["id"]
        .as_str()
        .ok_or("work json must carry card ids")?;
    assert!(!card_id.is_empty(), "card id must not be empty");
    let explain = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("explain")
            .arg("--root")
            .arg(&root)
            .arg(card_id),
    )?;
    let explained = String::from_utf8(explain.stdout)?;
    assert_contains(&explained, card_id);
    Ok(())
}

#[test]
fn work_staged_names_mixed_unstaged_edits() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("unsafe-review-work-mixed-e2e")?;
    fs::write(root.join("src/lib.rs"), "pub fn staged() {}\n")?;
    run_git(&root, &["add", "src/lib.rs"])?;
    fs::write(
        root.join("src/lib.rs"),
        "pub fn staged() {}\n\npub fn also_unstaged() {}\n",
    )?;

    let output = checked_output(
        work_binary()
            .arg("--root")
            .arg(&root)
            .arg("--staged")
            .arg("--short"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    assert_contains(&stdout, "additional unstaged changes");
    assert_contains(
        &stdout,
        "Source: Git index. Later working edits are excluded.",
    );
    assert!(!stdout.contains("worktree bytes are analyzed"));
    assert_contains(&stdout, "src/lib.rs");
    Ok(())
}

#[test]
fn work_quiet_scope_names_scope_never_safe() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("unsafe-review-work-quiet-e2e")?;
    fs::write(root.join("src/lib.rs"), "pub fn harmless() {}\n")?;
    run_git(&root, &["add", "src/lib.rs"])?;

    let output = checked_output(
        work_binary()
            .arg("--root")
            .arg(&root)
            .arg("--staged")
            .arg("--short"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    assert_contains(&stdout, "scope: staged, HEAD ");
    assert_contains(&stdout, "No changed unsafe-review gaps were found");
    assert_contains(&stdout, "cards: 0");
    Ok(())
}

#[test]
fn work_rejects_scope_conflicts_and_non_git_roots() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("unsafe-review-work-reject-e2e")?;

    let conflict = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("work")
        .arg("--root")
        .arg(&root)
        .arg("--staged")
        .arg("--unstaged")
        .output()?;
    assert!(!conflict.status.success(), "two scope flags must fail");
    assert_eq!(conflict.status.code(), Some(2));
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&conflict.stderr),
        String::from_utf8_lossy(&conflict.stdout)
    );
    assert_contains(&combined, "only one of --staged, --unstaged, --worktree");

    let bare = TempDir::new("unsafe-review-work-no-git-e2e")?;
    let outside = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("work")
        .arg("--root")
        .arg(bare.path())
        .output()?;
    assert!(!outside.status.success(), "work outside git must fail");
    assert_eq!(outside.status.code(), Some(2));
    Ok(())
}

#[test]
fn help_output_mentions_work_front_door() -> Result<(), Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("--help"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    assert_contains(
        &stdout,
        "work         review staged, unstaged, or combined local changes in one screen",
    );

    let work_help = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("work")
            .arg("--help"),
    )?;
    let work_stdout = String::from_utf8(work_help.stdout)?;
    assert_contains(&work_stdout, "[--staged|--unstaged|--worktree]");
    Ok(())
}

fn agent_binary() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"));
    command.arg("unsafe-review").arg("agent").arg("tasks");
    command
}

fn agent_index(root: &Path, extra: &[&str]) -> Result<Value, Box<dyn Error>> {
    let output = checked_output(agent_binary().arg("--root").arg(root).args(extra))?;
    Ok(serde_json::from_str(&String::from_utf8(output.stdout)?)?)
}

#[test]
fn agent_tasks_indexes_staged_scope_with_commands() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("unsafe-review-agent-tasks-e2e")?;
    fs::write(
        root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(&root, &["add", "src/lib.rs"])?;
    let before = work_tree_state(&root)?;

    let value = agent_index(&root, &["--scope", "staged"])?;
    assert_eq!(
        value["schema_version"], "unsafe-review/agent-task-index/v1",
        "index must carry its versioned schema: {value}"
    );
    let tasks = value["tasks"].as_array().ok_or("tasks must be an array")?;
    assert!(!tasks.is_empty(), "staged unsafe change must yield tasks");
    let task = &tasks[0];
    for key in [
        "task_id",
        "subject_id",
        "card_id",
        "file",
        "line",
        "class",
        "movement",
        "role",
        "mechanism",
        "action_kind",
        "route_readiness",
        "agent_applicability",
        "packet_command",
        "recheck_command",
    ] {
        assert!(task.get(key).is_some(), "task must carry `{key}`: {task}");
    }
    assert!(
        value["changeset_digest"]
            .as_str()
            .unwrap_or_default()
            .starts_with("changeset-sha256:"),
        "index must pin the analyzed change set: {value}"
    );
    assert!(
        value["digest"]
            .as_str()
            .unwrap_or_default()
            .starts_with("task-index-sha256:"),
        "index must carry its digest: {value}"
    );
    assert_eq!(
        value["truncation"]["truncated"], false,
        "index below the cap must not read truncated: {value}"
    );

    // Execute the generated packet command for the first task.
    let packet = task["packet_command"]
        .as_str()
        .ok_or("packet command must be a string")?;
    let mut argv: Vec<&str> = packet.split_whitespace().collect();
    assert_eq!(argv.remove(0), "unsafe-review");
    let packet_output =
        checked_output(Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review")).args(argv))?;
    let packet_stdout = String::from_utf8(packet_output.stdout)?;
    assert_contains(&packet_stdout, task["card_id"].as_str().unwrap_or_default());

    // Execute the generated recheck command: same scope reproduces the tasks.
    let recheck = value["tasks"][0]["recheck_command"]
        .as_str()
        .ok_or("recheck command must be a string")?;
    let mut re_argv: Vec<&str> = recheck.split_whitespace().collect();
    assert_eq!(re_argv.remove(0), "unsafe-review");
    let recheck_output =
        checked_output(Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review")).args(re_argv))?;
    let rechecked: Value = serde_json::from_str(&String::from_utf8(recheck_output.stdout)?)?;
    assert_eq!(
        rechecked["tasks"][0]["task_id"], tasks[0]["task_id"],
        "recheck must reproduce the same tasks"
    );

    // Read queries never move the index or worktree.
    assert_eq!(work_tree_state(&root)?, before);
    Ok(())
}

#[test]
fn agent_tasks_filters_narrow_and_caps_truncate() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("unsafe-review-agent-filter-e2e")?;
    fs::write(
        root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(&root, &["add", "src/lib.rs"])?;

    let human_only = agent_index(&root, &["--scope", "staged", "--human-only"])?;
    for task in human_only["tasks"].as_array().cloned().unwrap_or_default() {
        assert_eq!(
            task["agent_applicability"], "human_only",
            "human-only filter must select human tasks: {task}"
        );
    }

    let capped = agent_index(&root, &["--scope", "staged", "--max-tasks", "1"])?;
    assert_eq!(capped["tasks"].as_array().map(Vec::len), Some(1));
    assert_eq!(capped["truncation"]["truncated"], true);
    assert!(
        capped["truncation"]["omitted_tasks"]
            .as_u64()
            .unwrap_or_default()
            >= 1,
        "omitted rows must be counted: {capped}"
    );
    assert_contains(
        capped["truncation"]["expansion"]
            .as_str()
            .unwrap_or_default(),
        "--max-tasks",
    );

    let bad_role = Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
        .arg("unsafe-review")
        .arg("agent")
        .arg("tasks")
        .arg("--root")
        .arg(&root)
        .arg("--role")
        .arg("prod")
        .output()?;
    assert!(!bad_role.status.success(), "unknown role must fail");
    assert_eq!(bad_role.status.code(), Some(2));
    Ok(())
}

#[test]
fn agent_tasks_human_lists_same_tasks() -> Result<(), Box<dyn Error>> {
    let (_temp, root) = work_fixture_repo("unsafe-review-agent-human-e2e")?;
    fs::write(
        root.join("src/lib.rs"),
        "pub unsafe fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
    )?;
    run_git(&root, &["add", "src/lib.rs"])?;

    let value = agent_index(&root, &["--scope", "staged"])?;
    let output = checked_output(
        agent_binary()
            .arg("--root")
            .arg(&root)
            .arg("--scope")
            .arg("staged")
            .arg("--format")
            .arg("human"),
    )?;
    let stdout = String::from_utf8(output.stdout)?;
    assert_contains(&stdout, "Task index unsafe-review/agent-task-index/v1");
    for task in value["tasks"].as_array().cloned().unwrap_or_default() {
        let task_id = task["task_id"].as_str().unwrap_or_default();
        assert_contains(&stdout, task_id);
    }
    Ok(())
}

#[test]
fn help_output_mentions_agent_tasks() -> Result<(), Box<dyn Error>> {
    let output = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("--help"),
    )?;
    assert_contains(
        &String::from_utf8(output.stdout)?,
        "agent        machine task index over local changes for LLM consumers",
    );

    let agent_help = checked_output(
        Command::new(env!("CARGO_BIN_EXE_cargo-unsafe-review"))
            .arg("unsafe-review")
            .arg("agent")
            .arg("--help"),
    )?;
    let stdout = String::from_utf8(agent_help.stdout)?;
    assert_contains(&stdout, "agent tasks");
    assert_contains(&stdout, "--max-tasks");
    assert_contains(&stdout, "[--staged|--unstaged|--worktree]");
    Ok(())
}
