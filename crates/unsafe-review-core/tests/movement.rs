//! #2271 PR1: base/head movement acceptance matrix.
//!
//! A small owned two-file crate is analyzed as base and as head through the
//! real analyzer; [`evaluate_base_head_movement`] classifies each canonical
//! subject. No saved baseline ledger is involved: an untouched card must
//! report inherited context, not a PR introduction.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use unsafe_review_core::{
    AnalysisMode, AnalyzeInput, AnalyzeOutput, DiffSource, PolicyMode, Scope, SubjectMovement,
    analyze, evaluate_base_head_movement,
};

fn unique_root(prefix: &str) -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("clock before UNIX epoch: {error}"))?
        .as_nanos();
    let root = std::env::temp_dir().join(format!("unsafe-review-movement-{prefix}-{nanos}"));
    fs::create_dir_all(root.join("src"))
        .map_err(|error| format!("create fixture dirs failed: {error}"))?;
    Ok(root)
}

fn write_crate(root: &Path, lib_rs: &str) -> Result<(), String> {
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"movement-fixture\"\nversion = \"0.0.0\"\nedition = \"2021\"\n",
    )
    .map_err(|error| format!("write manifest failed: {error}"))?;
    fs::write(root.join("src/lib.rs"), lib_rs)
        .map_err(|error| format!("write source failed: {error}"))?;
    Ok(())
}

fn analyze_repo(root: &Path, max_cards: Option<usize>) -> Result<AnalyzeOutput, String> {
    analyze(AnalyzeInput {
        root: root.to_path_buf(),
        scope: Scope::Repo,
        diff: DiffSource::NoneRepoScan,
        mode: AnalysisMode::Repo,
        policy: PolicyMode::Advisory,
        include_unchanged_tests: true,
        max_cards,
    })
}

fn analyze_diff(root: &Path, diff_name: &str) -> Result<AnalyzeOutput, String> {
    analyze(AnalyzeInput {
        root: root.to_path_buf(),
        scope: Scope::Diff,
        diff: DiffSource::File(root.join(diff_name)),
        mode: AnalysisMode::Draft,
        policy: PolicyMode::Advisory,
        include_unchanged_tests: true,
        max_cards: None,
    })
}

fn movement_for(
    output: &AnalyzeOutput,
    base: &AnalyzeOutput,
    owner: &str,
) -> Result<SubjectMovement, String> {
    let report = evaluate_base_head_movement(base, output);
    report
        .subjects
        .iter()
        .find(|entry| {
            entry
                .head_card_id
                .as_deref()
                .or(entry.base_card_id.as_deref())
                .is_some_and(|id| id.contains(owner))
        })
        .map(|entry| entry.movement)
        .ok_or_else(|| format!("no subject for owner `{owner}`"))
}

fn assert_reconciled(report: &unsafe_review_core::MovementReport) {
    let summary = &report.summary;
    assert_eq!(
        summary.introduced
            + summary.worsened
            + summary.improved
            + summary.resolved
            + summary.inherited
            + summary.unknown,
        summary.subjects,
        "movement buckets must reconcile exactly with the subject count"
    );
    assert_eq!(
        summary.subjects,
        report.subjects.len(),
        "summary subject count must match the per-card entries"
    );
    for entry in &report.subjects {
        assert!(
            !entry.reason.trim().is_empty(),
            "every verdict needs its reason"
        );
        assert!(
            !entry.ledger_baseline_state.trim().is_empty()
                && !entry.ledger_outcome_movement.trim().is_empty(),
            "ledger posture must be recorded side by side"
        );
    }
}

const BASE_LIB: &str = r#"pub struct Header(u32);

pub fn read_header(ptr: *const u8) -> Header {
    unsafe { ptr.cast::<Header>().read() }
}

pub fn peek_word(ptr: *const u32) -> u32 {
    unsafe { *ptr }
}
"#;

const GUARDED_LIB: &str = r#"pub struct Header(u32);

pub fn read_header(ptr: *const u8) -> Header {
    unsafe { ptr.cast::<Header>().read() }
}

pub fn peek_word(ptr: *const u32) -> u32 {
    assert!((ptr as usize) % core::mem::align_of::<u32>() == 0);
    unsafe { *ptr }
}
"#;

fn fixture_pair(head_lib: &str) -> Result<(PathBuf, PathBuf), String> {
    let base = unique_root("base")?;
    let head = unique_root("head")?;
    write_crate(&base, BASE_LIB)?;
    write_crate(&head, head_lib)?;
    Ok((base, head))
}

fn cleanup(root: &Path) -> Result<(), String> {
    fs::remove_dir_all(root).map_err(|error| format!("remove temp root failed: {error}"))
}

#[test]
fn unchanged_cards_are_inherited_context_without_any_baseline() -> Result<(), String> {
    let (base_root, head_root) = fixture_pair(BASE_LIB)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, None)?;
    assert!(!base.cards.is_empty(), "fixture must produce cards");
    let report = evaluate_base_head_movement(&base, &head);
    for entry in &report.subjects {
        assert_eq!(
            entry.movement,
            SubjectMovement::Inherited,
            "unchanged subject must be inherited context, not introduced: {}",
            entry.subject
        );
    }
    assert_eq!(report.summary.inherited, report.summary.subjects);
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn line_shift_does_not_break_subject_matching() -> Result<(), String> {
    // Prepend comment lines: every line number moves, but subjects stay.
    let shifted = format!("// movement probe header\n// second line\n{BASE_LIB}");
    let (base_root, head_root) = fixture_pair(&shifted)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, None)?;
    let report = evaluate_base_head_movement(&base, &head);
    assert!(!report.subjects.is_empty());
    for entry in &report.subjects {
        assert_eq!(
            entry.movement,
            SubjectMovement::Inherited,
            "line-shifted subject must still match: {}",
            entry.subject
        );
    }
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn new_operation_is_introduced_while_context_stays_inherited() -> Result<(), String> {
    let head_lib = format!(
        "{BASE_LIB}\n/// # Safety\n///\n/// Caller guarantees `ptr` is valid.\npub fn peek_byte(ptr: *const u8) -> u8 {{\n    unsafe {{ *ptr }}\n}}\n"
    );
    let (base_root, head_root) = fixture_pair(&head_lib)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, None)?;
    let report = evaluate_base_head_movement(&base, &head);
    assert_eq!(
        movement_for(&head, &base, "peek-byte")?,
        SubjectMovement::Introduced
    );
    assert_eq!(
        movement_for(&head, &base, "read-header")?,
        SubjectMovement::Inherited
    );
    assert_eq!(
        movement_for(&head, &base, "peek-word")?,
        SubjectMovement::Inherited
    );
    assert_eq!(report.summary.introduced, 1);
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn added_guard_is_improved_without_resolving() -> Result<(), String> {
    // peek-word gains an alignment guard; the unsafe operation stays.
    let base_root = unique_root("guard-base")?;
    let head_root = unique_root("guard-head")?;
    write_crate(&base_root, BASE_LIB)?;
    write_crate(&head_root, GUARDED_LIB)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, None)?;
    let report = evaluate_base_head_movement(&base, &head);
    let entry = report
        .subjects
        .iter()
        .find(|entry| {
            entry
                .head_card_id
                .as_deref()
                .is_some_and(|id| id.contains("peek-word"))
        })
        .ok_or_else(|| "peek-word subject missing".to_string())?;
    assert_eq!(entry.movement, SubjectMovement::Improved);
    let card = head
        .cards
        .iter()
        .find(|card| card.id.0.contains("peek-word"))
        .ok_or_else(|| "peek-word card missing".to_string())?;
    assert!(
        card.class.is_actionable(),
        "improved evidence must keep the gap open"
    );
    assert_eq!(
        movement_for(&head, &base, "read-header")?,
        SubjectMovement::Inherited
    );
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn removed_guard_is_worsened() -> Result<(), String> {
    // read-header keeps its shape; peek-word loses its alignment guard.
    let base_root = unique_root("unguard-base")?;
    let head_root = unique_root("unguard-head")?;
    write_crate(&base_root, GUARDED_LIB)?;
    write_crate(&head_root, BASE_LIB)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, None)?;
    let report = evaluate_base_head_movement(&base, &head);
    assert_eq!(
        movement_for(&head, &base, "peek-word")?,
        SubjectMovement::Worsened
    );
    assert_eq!(
        movement_for(&head, &base, "read-header")?,
        SubjectMovement::Inherited
    );
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn removed_operation_is_resolved_only_when_head_is_complete() -> Result<(), String> {
    let trimmed = BASE_LIB.replace(
        "\npub fn peek_word(ptr: *const u32) -> u32 {\n    unsafe { *ptr }\n}\n",
        "\n",
    );
    assert!(
        !trimmed.contains("peek_word"),
        "head fixture must drop the operation"
    );
    let (base_root, head_root) = fixture_pair(&trimmed)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, None)?;
    let report = evaluate_base_head_movement(&base, &head);
    assert_eq!(
        movement_for(&head, &base, "peek-word")?,
        SubjectMovement::Resolved
    );
    assert_eq!(
        movement_for(&head, &base, "read-header")?,
        SubjectMovement::Inherited
    );
    assert_eq!(report.summary.resolved, 1);
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn removed_operation_is_resolved_when_diff_head_covers_its_file() -> Result<(), String> {
    // A diff-scoped head that scans the subject's file and finds the
    // operation gone reports resolved: coverage, not mere absence.
    let trimmed = BASE_LIB.replace(
        "\npub fn peek_word(ptr: *const u32) -> u32 {\n    unsafe { *ptr }\n}\n",
        "\n",
    );
    let (base_root, head_root) = fixture_pair(&trimmed)?;
    fs::write(
        head_root.join("change.diff"),
        "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,0 +1,1 @@\n+// context edit\n",
    )
    .map_err(|error| format!("write change.diff failed: {error}"))?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_diff(&head_root, "change.diff")?;
    assert!(
        head.diff_scoped_files
            .iter()
            .any(|file| file.ends_with("src/lib.rs") || file.ends_with("src\\lib.rs")),
        "diff-scoped head must cover the subject file: {:?}",
        head.diff_scoped_files
    );
    let report = evaluate_base_head_movement(&base, &head);
    assert_eq!(
        movement_for(&head, &base, "peek-word")?,
        SubjectMovement::Resolved
    );
    assert_eq!(
        movement_for(&head, &base, "read-header")?,
        SubjectMovement::Inherited
    );
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn removed_operation_is_unknown_when_head_is_capped() -> Result<(), String> {
    let trimmed = BASE_LIB.replace(
        "\npub fn peek_word(ptr: *const u32) -> u32 {\n    unsafe { *ptr }\n}\n",
        "\n",
    );
    let (base_root, head_root) = fixture_pair(&trimmed)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, Some(0))?;
    assert!(
        head.summary.scan_capped,
        "capped head must report scan_capped"
    );
    let report = evaluate_base_head_movement(&base, &head);
    for entry in &report.subjects {
        assert_eq!(
            entry.movement,
            SubjectMovement::Unknown,
            "a capped head cannot emit a clean verdict: {}",
            entry.subject
        );
    }
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn narrow_head_scan_cannot_resolve_uncovered_cards() -> Result<(), String> {
    // A diff-scoped head that never scans the subject's file must not
    // report its base card as resolved.
    let trimmed = BASE_LIB.replace(
        "\npub fn peek_word(ptr: *const u32) -> u32 {\n    unsafe { *ptr }\n}\n",
        "\n",
    );
    let (base_root, head_root) = fixture_pair(&trimmed)?;
    fs::write(
        head_root.join("change.diff"),
        "diff --git a/src/other.rs b/src/other.rs\n--- /dev/null\n+++ b/src/other.rs\n@@ -0,0 +1 @@\n+// unrelated\n",
    )
    .map_err(|error| format!("write change.diff failed: {error}"))?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_diff(&head_root, "change.diff")?;
    let report = evaluate_base_head_movement(&base, &head);
    for entry in &report.subjects {
        assert_eq!(
            entry.movement,
            SubjectMovement::Unknown,
            "an uncovered base card must not resolve: {}",
            entry.subject
        );
    }
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn unresolved_diff_entries_force_unknown() -> Result<(), String> {
    let (base_root, head_root) = fixture_pair(BASE_LIB)?;
    fs::write(
        head_root.join("change.diff"),
        "diff --git a/src/ghost.rs b/src/ghost.rs\n--- /dev/null\n+++ b/src/ghost.rs\n@@ -0,0 +1 @@\n+// added\n",
    )
    .map_err(|error| format!("write change.diff failed: {error}"))?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_diff(&head_root, "change.diff")?;
    assert!(
        !head.unresolved_diff_files.is_empty(),
        "ghost file must stay unresolved"
    );
    let report = evaluate_base_head_movement(&base, &head);
    for entry in &report.subjects {
        assert_eq!(
            entry.movement,
            SubjectMovement::Unknown,
            "unresolved diff input must not emit a clean verdict: {}",
            entry.subject
        );
    }
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn narrow_base_scan_cannot_introduce_uncovered_subjects() -> Result<(), String> {
    // A diff-scoped base that never scanned lib.rs must not report its
    // head-only cards as introduced, even though the base side is otherwise
    // complete. This is the introduced-direction mirror of the uncovered
    // head rule.
    let (base_root, head_root) = fixture_pair(BASE_LIB)?;
    for root in [&base_root, &head_root] {
        fs::write(
            root.join("src/other.rs"),
            "pub fn helper() -> u32 {\n    41\n}\n",
        )
        .map_err(|error| format!("write other.rs failed: {error}"))?;
        fs::write(
            root.join("change.diff"),
            "diff --git a/src/other.rs b/src/other.rs\n--- /dev/null\n+++ b/src/other.rs\n@@ -0,0 +1,3 @@\n+pub fn helper() -> u32 {\n+    41\n+}\n",
        )
        .map_err(|error| format!("write change.diff failed: {error}"))?;
    }
    let base = analyze_diff(&base_root, "change.diff")?;
    let head = analyze_repo(&head_root, None)?;
    assert!(!head.summary.scan_capped, "test setup must stay uncapped");
    let report = evaluate_base_head_movement(&base, &head);
    for entry in &report.subjects {
        assert_eq!(
            entry.movement,
            SubjectMovement::Unknown,
            "a base that never scanned the file must not report introduced: {}",
            entry.subject
        );
        assert!(
            entry.reason.contains("did not cover"),
            "unexpected reason: {}",
            entry.reason
        );
    }
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn diff_scoped_base_covering_the_file_can_introduce() -> Result<(), String> {
    // A diff-scoped base that DID scan lib.rs and found no peek_word card
    // licenses a genuine introduction at head.
    let trimmed = BASE_LIB.replace(
        "\npub fn peek_word(ptr: *const u32) -> u32 {\n    unsafe { *ptr }\n}\n",
        "\n",
    );
    // The base must actually lack the operation. A diff window that
    // merely excludes it cannot establish that the head introduced it.
    let (head_root, base_root) = fixture_pair(&trimmed)?;
    assert_eq!(analyze_repo(&base_root, None)?.cards.len(), 1);
    for root in [&base_root, &head_root] {
        fs::write(
            root.join("change.diff"),
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -0,0 +1 @@\n+// touch\n",
        )
        .map_err(|error| format!("write change.diff failed: {error}"))?;
    }
    let base = analyze_diff(&base_root, "change.diff")?;
    assert!(
        base.diff_scoped_files
            .iter()
            .any(|file| file.ends_with("src/lib.rs") || file.ends_with("src\\lib.rs")),
        "base must cover the subject file: {:?}",
        base.diff_scoped_files
    );
    let head = analyze_repo(&head_root, None)?;
    let report = evaluate_base_head_movement(&base, &head);
    // peek-word is absent from the covering base scan and present at head.
    let introduced: Vec<&str> = report
        .subjects
        .iter()
        .filter(|entry| entry.movement == SubjectMovement::Introduced)
        .map(|entry| entry.subject.as_str())
        .collect();
    assert!(
        introduced
            .iter()
            .any(|subject| subject.contains("peek-word")),
        "covering base scan must license the introduction: {introduced:?}"
    );
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn renamed_owner_splits_subjects_without_collapse() -> Result<(), String> {
    // Same operation text under a different owner is a different subject:
    // resolved plus introduced, never a silent match.
    let renamed = BASE_LIB.replace("pub fn peek_word", "pub fn peek_dword");
    let (base_root, head_root) = fixture_pair(&renamed)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, None)?;
    let report = evaluate_base_head_movement(&base, &head);
    assert_eq!(
        movement_for(&head, &base, "peek-word")?,
        SubjectMovement::Resolved
    );
    assert_eq!(
        movement_for(&head, &base, "peek-dword")?,
        SubjectMovement::Introduced
    );
    assert_eq!(
        movement_for(&head, &base, "read-header")?,
        SubjectMovement::Inherited
    );
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn unknown_verdicts_name_their_exact_cause() -> Result<(), String> {
    // Capped head: the base-only subject reports head incompleteness.
    let trimmed = BASE_LIB.replace(
        "\npub fn peek_word(ptr: *const u32) -> u32 {\n    unsafe { *ptr }\n}\n",
        "\n",
    );
    let (base_root, head_root) = fixture_pair(&trimmed)?;
    let base = analyze_repo(&base_root, None)?;
    let capped = analyze_repo(&head_root, Some(0))?;
    let capped_report = evaluate_base_head_movement(&base, &capped);
    let capped_entry = capped_report
        .subjects
        .iter()
        .find(|entry| entry.movement == SubjectMovement::Unknown)
        .ok_or_else(|| "capped head must yield unknown".to_string())?;
    assert!(
        capped_entry.reason.contains("head analysis is incomplete"),
        "unexpected reason: {}",
        capped_entry.reason
    );
    cleanup(&base_root)?;
    cleanup(&head_root)?;

    // Uncovered file: the diff-scoped head resolves its named file but
    // never scans the subject's file.
    let (base_root, head_root) = fixture_pair(&trimmed)?;
    fs::write(
        head_root.join("src/other.rs"),
        "pub fn helper() -> u32 {\n    41\n}\n",
    )
    .map_err(|error| format!("write other.rs failed: {error}"))?;
    fs::write(
        head_root.join("change.diff"),
        "diff --git a/src/other.rs b/src/other.rs\n--- /dev/null\n+++ b/src/other.rs\n@@ -0,0 +1,3 @@\n+pub fn helper() -> u32 {\n+    41\n+}\n",
    )
    .map_err(|error| format!("write change.diff failed: {error}"))?;
    let narrowed = analyze_diff(&head_root, "change.diff")?;
    let narrowed_report = evaluate_base_head_movement(&base, &narrowed);
    let narrowed_entry = narrowed_report
        .subjects
        .iter()
        .find(|entry| entry.movement == SubjectMovement::Unknown)
        .ok_or_else(|| "uncovered head must yield unknown".to_string())?;
    assert!(
        narrowed_entry.reason.contains("did not cover"),
        "unexpected reason: {}",
        narrowed_entry.reason
    );
    cleanup(&base_root)?;
    cleanup(&head_root)?;

    // Duplicates: identical subjects on one side name the ambiguity.
    let duplicated = format!(
        "{BASE_LIB}\npub fn peek_word(ptr: *const u32) -> u32 {{\n    unsafe {{ *ptr }}\n}}\n"
    );
    let (base_root, head_root) = fixture_pair(&duplicated)?;
    let dup_base = analyze_repo(&base_root, None)?;
    let dup_head = analyze_repo(&head_root, None)?;
    let dup_report = evaluate_base_head_movement(&dup_base, &dup_head);
    let dup_entry = dup_report
        .subjects
        .iter()
        .find(|entry| entry.movement == SubjectMovement::Unknown)
        .ok_or_else(|| "duplicates must yield unknown".to_string())?;
    assert!(
        dup_entry.reason.contains("duplicate subject identity"),
        "unexpected reason: {}",
        dup_entry.reason
    );
    assert_reconciled(&dup_report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn duplicate_subjects_are_unknown_never_forced() -> Result<(), String> {
    let duplicated = format!(
        "{BASE_LIB}\n/// # Safety\n///\n/// Caller guarantees `ptr` is valid.\npub fn peek_word(ptr: *const u32) -> u32 {{\n    unsafe {{ *ptr }}\n}}\n"
    );
    let (base_root, head_root) = fixture_pair(&duplicated)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, None)?;
    let report = evaluate_base_head_movement(&base, &head);
    let peek: Vec<_> = report
        .subjects
        .iter()
        .filter(|entry| entry.subject.contains("peek-word"))
        .collect();
    assert_eq!(peek.len(), 1, "same base identity must collapse once");
    assert_eq!(peek[0].movement, SubjectMovement::Unknown);
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}

#[test]
fn ledger_posture_rides_alongside_without_changing() -> Result<(), String> {
    let (base_root, head_root) = fixture_pair(BASE_LIB)?;
    let base = analyze_repo(&base_root, None)?;
    let head = analyze_repo(&head_root, None)?;
    let report = evaluate_base_head_movement(&base, &head);
    for entry in &report.subjects {
        assert!(
            !entry.ledger_baseline_state.trim().is_empty()
                && !entry.ledger_outcome_movement.trim().is_empty(),
            "every entry records the ledger-derived posture side by side"
        );
    }
    // No ledger is configured here, so every card keeps its non-baseline
    // posture while the new verdict reports inherited context.
    for card in &head.cards {
        let block = card.coverage_block();
        assert_eq!(
            block.baseline_state.as_str(),
            "new",
            "untouched cards stay non-baseline without a ledger"
        );
    }
    assert_reconciled(&report);
    cleanup(&base_root)?;
    cleanup(&head_root)?;
    Ok(())
}
#[test]
fn unchanged_subject_outside_the_diff_window_cannot_appear_or_disappear() -> Result<(), String> {
    let root = unique_root("unchanged-outside")?;
    write_crate(&root, BASE_LIB)?;
    fs::write(root.join("change.diff"), "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-pub struct Header(u8);\n+pub struct Header(u32);\n")
        .map_err(|error| error.to_string())?;
    let all = analyze_repo(&root, None)?;
    let diff = analyze_diff(&root, "change.diff")?;
    cleanup(&root)?;
    assert_eq!(diff.cards.len(), 1);
    assert_eq!(diff.summary.outside_diff_ids.len(), 1);
    for (before, after) in [(&all, &diff), (&diff, &all)] {
        let report = evaluate_base_head_movement(before, after);
        assert_reconciled(&report);
        assert_eq!(report.summary.introduced, 0);
        assert_eq!(report.summary.resolved, 0);
        assert_eq!(report.summary.inherited, 1);
        assert_eq!(report.summary.unknown, 1);
        assert!(report.subjects.iter().any(|entry| {
            entry.movement == SubjectMovement::Unknown && entry.reason.contains("outside the diff")
        }));
    }
    Ok(())
}

#[test]
fn repeated_operations_keep_their_full_scan_identity_in_a_narrow_diff() -> Result<(), String> {
    let root = unique_root("repeated-site")?;
    let operation = "    unsafe { v.get_unchecked(i) };\n";
    let source = format!(
        "pub fn peek(v: &[u8], i: usize) {{\n{operation}{}{operation}}}\n",
        "\n".repeat(8)
    );
    write_crate(&root, &source)?;
    fs::write(
        root.join("change.diff"),
        format!("--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,0 +11,1 @@\n+{operation}"),
    )
    .map_err(|error| error.to_string())?;
    let repo = analyze_repo(&root, None)?;
    let diff = analyze_diff(&root, "change.diff")?;
    cleanup(&root)?;
    assert_eq!(repo.cards.len(), 2);
    assert_eq!(diff.cards.len(), 1);
    assert_eq!(diff.cards[0].id, repo.cards[1].id);
    assert!(diff.summary.outside_diff_ids.contains(&repo.cards[0].id.0));
    let report = evaluate_base_head_movement(&repo, &diff);
    assert_reconciled(&report);
    assert_eq!(report.summary.unknown, 1);
    Ok(())
}

#[test]
fn filters_that_hide_test_calls_cannot_change_evidence_movement() -> Result<(), String> {
    use unsafe_review_core::{DiscoveryOptions, analyze_with_discovery};
    let root = unique_root("reach-filters")?;
    write_crate(&root, BASE_LIB)?;
    fs::create_dir(root.join("tests")).map_err(|e| e.to_string())?;
    fs::write(
        root.join("tests/local.rs"),
        "#[test] fn local() { peek_word(&1); }",
    )
    .map_err(|e| e.to_string())?;
    let full = analyze_repo(&root, None)?;
    let filtered = analyze_with_discovery(
        AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            mode: AnalysisMode::Repo,
            diff: DiffSource::NoneRepoScan,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        },
        DiscoveryOptions {
            include: vec!["src/**".to_string()],
            ..DiscoveryOptions::repo_defaults()
        },
    )?;
    cleanup(&root)?;
    for (before, after) in [(&full, &filtered), (&filtered, &full)] {
        let report = evaluate_base_head_movement(before, after);
        assert_reconciled(&report);
        assert_eq!(report.summary.unknown, 1);
        assert_eq!(report.summary.inherited, 1);
        assert_eq!(report.summary.worsened, 0);
        assert_eq!(report.summary.improved, 0);
    }
    Ok(())
}

#[test]
fn matching_slugs_for_distinct_paths_do_not_prove_subject_identity() -> Result<(), String> {
    let root = unique_root("path-collision")?;
    write_crate(&root, BASE_LIB)?;
    let first = analyze_repo(&root, None)?;
    fs::rename(root.join("src/lib.rs"), root.join("src-lib.rs")).map_err(|e| e.to_string())?;
    let second = analyze_repo(&root, None)?;
    cleanup(&root)?;
    let report = evaluate_base_head_movement(&first, &second);
    assert_reconciled(&report);
    assert_eq!(report.summary.unknown, 2);
    Ok(())
}

#[test]
fn a_change_in_grouping_only_obscures_the_operations_it_replaces() -> Result<(), String> {
    let root = unique_root("split-site")?;
    let source = "pub fn same(x: *const u8, y: *const u8) -> bool {\n    unsafe {\n        x.read() == y.read()\n    }\n}\n";
    write_crate(&root, &format!("{source}{BASE_LIB}"))?;
    let mut legacy = analyze_repo(&root, None)?;
    write_crate(&root, source)?;
    let current = analyze_repo(&root, None)?;
    cleanup(&root)?;
    assert_eq!(legacy.cards.len(), 4);
    assert_eq!(current.cards.len(), 2);
    let (old, members) = legacy
        .summary
        .split_operation_subjects
        .pop_first()
        .ok_or("missing whole-line identity")?;
    assert_eq!(members.len(), 2);
    // Model a previous scan that returned the two reads as one card.
    legacy.cards.retain(|card| card.id != current.cards[1].id);
    let combined = legacy
        .cards
        .iter_mut()
        .find(|card| card.id == current.cards[0].id)
        .ok_or("missing first read")?;
    combined.id.0 = format!("{old}-c1");
    legacy.summary.cards = legacy.cards.len();

    for (base, head, introduced, resolved) in [
        (&legacy, &current, 0, 2),
        (&current, &legacy, 2, 0),
        (&current, &current, 0, 0),
    ] {
        let report = evaluate_base_head_movement(base, head);
        assert_reconciled(&report);
        assert_eq!(
            report.summary.unknown,
            if introduced + resolved > 0 { 3 } else { 0 }
        );
        assert_eq!(report.summary.introduced, introduced);
        assert_eq!(report.summary.resolved, resolved);
    }
    Ok(())
}
