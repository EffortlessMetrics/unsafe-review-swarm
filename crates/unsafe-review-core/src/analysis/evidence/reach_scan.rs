use crate::analysis::scanner::text_detection::{LineCommentState, line_for_text_detection};
use crate::domain::{ReachEvidence, RelatedTest};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Static calls in the test files selected by this analysis. Discovery already
/// handled ignores, nested worktrees, symlinks and file limits. Do not walk the
/// tree again here. Unchanged tests can still be evidence for a changed owner.
///
/// Build on the first named site so quiet scans need no extra reads. The index
/// stores one location per (owner, file), never source text or a card verdict.
/// It is dropped at the end of the analysis, including on cancellation.
pub(crate) struct TestReach<'a> {
    root: &'a Path,
    files: &'a [PathBuf],
    calls: OnceCell<BTreeMap<String, Vec<RelatedTest>>>,
}

impl<'a> TestReach<'a> {
    pub(crate) fn new(root: &'a Path, files: &'a [PathBuf]) -> Self {
        Self {
            root,
            files,
            calls: OnceCell::new(),
        }
    }

    pub(crate) fn evidence(&self, owner: Option<&str>) -> (ReachEvidence, Vec<RelatedTest>) {
        let Some(owner) = owner else {
            return (
                ReachEvidence {
                    state: "unknown".to_string(),
                    summary: "No owner function could be inferred".to_string(),
                },
                Vec::new(),
            );
        };
        let calls = self
            .calls
            .get_or_init(|| index_tests(self.root, self.files));
        let tests = calls.get(owner).cloned().unwrap_or_default();
        let count = tests.len();
        let (state, summary) = match count {
            0 => (
                "unreached",
                format!("No static test mention of owner `{owner}` was found"),
            ),
            1 => (
                "owner_reached",
                format!("1 related test file mentions owner `{owner}`"),
            ),
            _ => (
                "owner_reached",
                format!("{count} related test files mention owner `{owner}`"),
            ),
        };
        (
            ReachEvidence {
                state: state.to_string(),
                summary,
            },
            tests,
        )
    }
}

fn index_tests(root: &Path, files: &[PathBuf]) -> BTreeMap<String, Vec<RelatedTest>> {
    let mut calls: BTreeMap<String, Vec<RelatedTest>> = BTreeMap::new();
    // RelatedTest order is lexical, independent of source-first scan priority.
    let mut files: Vec<_> = files.iter().collect();
    files.sort_unstable();
    for rel in files {
        let Ok(text) = fs::read_to_string(root.join(rel)) else {
            // A failed test read supplies no evidence. The regular scan still
            // reports read failures at the corresponding file boundary.
            continue;
        };
        if !rel.to_string_lossy().contains("test") && !text.contains("#[test]") {
            continue;
        }
        let file = rel.to_string_lossy().replace('\\', "/");
        visit_test_calls(&text, is_pure_test_file(rel), |owner, name, line| {
            if calls
                .get(owner)
                .and_then(|tests| tests.last())
                .is_some_and(|t| t.file == file)
            {
                return;
            }
            let (name, line) = name
                .cloned()
                .unwrap_or_else(|| (format!("calls {owner}"), line));
            calls
                .entry(owner.to_string())
                .or_default()
                .push(RelatedTest {
                    name,
                    file: file.clone(),
                    line,
                });
        });
    }
    calls
}

/// Identify all call/use shapes on a masked line in one pass. The scanner's
/// owner names are whole ASCII identifiers. A method, qualified call, macro
/// invocation or record constructor counts. A definition or bare name does not.
fn call_names(code: &str) -> impl Iterator<Item = &str> {
    code.match_indices(['(', '!', '{'])
        .filter_map(|(pos, delimiter)| {
            if delimiter == "!" && code[pos..].starts_with("!=") {
                return None;
            }
            let prefix = code[..pos].trim_end_matches([' ', '\t']);
            let owner = last_identifier(prefix);
            if owner.is_empty()
                || last_identifier(prefix[..prefix.len() - owner.len()].trim_end()) == "fn"
            {
                return None;
            }
            Some(owner)
        })
}

// The scanner infers ASCII owner names. Work backwards from the call
// delimiter so qualified names and surrounding Unicode remain intact.
fn last_identifier(prefix: &str) -> &str {
    prefix
        .rsplit(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
        .next()
        .unwrap_or_default()
}

fn is_pure_test_file(rel: &Path) -> bool {
    rel.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s == "tests" || s == "test")
    })
}

/// Files under a test(s) directory contain only test code. In a mixed
/// source file, credit calls only within a test-gated block. Masking must
/// precede both brace tracking and call detection, including across lines.
fn visit_test_calls(
    text: &str,
    pure: bool,
    mut visit: impl FnMut(&str, Option<&(String, usize)>, usize),
) {
    let mut mask = LineCommentState::default();
    let mut last_test = None;
    let mut pending_test_attr = false;
    let mut pending_test_name = false;
    let mut depth = 0usize;
    for (idx, line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let code = line_for_text_detection(line, &mut mask);
        if pure {
            if let Some(name) = test_fn_name(&code) {
                last_test = Some((name, line_no));
            }
            for owner in call_names(&code) {
                visit(owner, last_test.as_ref(), line_no);
            }
            continue;
        }

        // Split at braces so a call just before a closing brace still
        // belongs to the test, but production code after it cannot count.
        for part in code.split_inclusive(['{', '}']) {
            let test_attr = part.contains("#[test]");
            pending_test_attr |= test_attr || part.contains("#[cfg(test)]");
            pending_test_name |= test_attr;
            if part.ends_with('{') && (pending_test_attr || depth > 0) {
                depth += 1;
                pending_test_attr = false;
            }
            if depth > 0 {
                if let Some(name) = test_fn_name(part) {
                    if pending_test_name || last_test.is_none() {
                        last_test = Some((name, line_no));
                    }
                    pending_test_name = false;
                }
                for owner in call_names(part) {
                    visit(owner, last_test.as_ref(), line_no);
                }
                if part.ends_with('}') {
                    depth -= 1;
                    if depth == 0 {
                        last_test = None;
                    }
                }
            } else if part.contains(';') {
                // A gated item without a body (e.g. mod tests;) must not
                // leak its attribute to the next production function.
                pending_test_attr = false;
                pending_test_name = false;
            }
        }
    }
}

/// Parse a test function name from a masked code line, including the
/// `#[test] fn name() { ... }` one-line shape.  Returns `None` for
/// non-function lines.
fn test_fn_name(code: &str) -> Option<String> {
    if let Some(name) = parse_test_name(code) {
        return Some(name);
    }
    // Attribute-prefixed definition on one line: parse past the attribute.
    let after_attr = code.find(']')?;
    parse_test_name(code[after_attr + 1..].trim_start())
}

fn parse_test_name(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if !(trimmed.starts_with("fn ") || trimmed.starts_with("pub fn ")) {
        return None;
    }
    let pos = trimmed.find("fn ")?;
    let rest = &trimmed[pos + 3..];
    let mut name = String::new();
    for ch in rest.chars() {
        if ch == '_' || ch.is_ascii_alphanumeric() {
            name.push(ch);
        } else {
            break;
        }
    }
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
pub(super) fn reach_evidence(
    root: &Path,
    owner: Option<&String>,
) -> (ReachEvidence, Vec<RelatedTest>) {
    let files = crate::input::workspace::discover_rust_files(
        root,
        &crate::api::DiscoveryOptions::default(),
    )
    .unwrap_or_default();
    TestReach::new(root, &files).evidence(owner.map(String::as_str))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn reach_in_mixed_file(text: &str, owner: &str) -> Option<(String, usize)> {
        let mut found = None;
        visit_test_calls(text, false, |candidate, name, line| {
            if candidate == owner && found.is_none() {
                found = Some(
                    name.cloned()
                        .unwrap_or_else(|| (format!("calls {owner}"), line)),
                );
            }
        });
        found
    }

    fn mixed_case(body: &str) -> String {
        format!("#[cfg(test)]\nmod tests {{\n{body}\n}}\n")
    }

    #[test]
    fn multiline_and_one_line_test_calls_are_equivalent() {
        let multiline =
            mixed_case("    #[test]\n    fn checks_target() {\n        target();\n    }\n");
        let one_line = mixed_case("    #[test] fn checks_target() { target() }\n");
        let multi = reach_in_mixed_file(&multiline, "target");
        let single = reach_in_mixed_file(&one_line, "target");
        assert_eq!(
            multi.as_ref().map(|(name, _)| name.as_str()),
            Some("checks_target")
        );
        assert_eq!(
            single.as_ref().map(|(name, _)| name.as_str()),
            Some("checks_target"),
            "one-line test must attribute the same test name"
        );
        assert_eq!(
            multi.is_some(),
            single.is_some(),
            "one-line and multiline calls must agree on evidence"
        );
    }

    #[test]
    fn raw_call_shape_matches_comments_so_masking_is_required() {
        // The bare predicate still matches comment/string shapes on raw
        // lines; every caller must feed it masked code. If this ever goes
        // false, the masking call sites deserve a second look, not applause.
        assert!(call_names("// target()").any(|name| name == "target"));
        assert!(call_names("let _ = \"target()\";").any(|name| name == "target"));
    }

    #[test]
    fn comment_only_call_shape_supplies_no_evidence() {
        let text = mixed_case(
            "    #[test]\n    fn checks_target() {\n        // target()\n        let _ = 1;\n    }\n",
        );
        assert_eq!(
            reach_in_mixed_file(&text, "target"),
            None,
            "comment-only call shape must not count"
        );
    }

    #[test]
    fn string_only_call_shapes_supply_no_evidence() {
        let text = mixed_case(
            "    #[test]\n    fn checks_target() {\n        let _ = \"target()\";\n        let _ = r#\"target()\"#;\n        let _ = 'x';\n    }\n",
        );
        assert_eq!(
            reach_in_mixed_file(&text, "target"),
            None,
            "string/char call shapes must not count"
        );
    }

    #[test]
    fn real_call_with_string_decoy_still_counts() {
        let text = mixed_case(
            "    #[test]\n    fn checks_target() {\n        let _ = \"target()\"; target(); // trailing\n    }\n",
        );
        let found = reach_in_mixed_file(&text, "target");
        assert_eq!(
            found.as_ref().map(|(name, _)| name.as_str()),
            Some("checks_target")
        );
    }

    #[test]
    fn attribute_text_in_comment_opens_no_scope() {
        let text = "fn production() {\n    // #[test]\n    target();\n}\n";
        assert_eq!(
            reach_in_mixed_file(text, "target"),
            None,
            "commented attribute must not open test scope"
        );
    }

    #[test]
    fn braces_in_strings_do_not_move_scope() {
        // The `}` inside the string must not close the test scope before the
        // real call; the `{` must not open one in production code.
        let text = mixed_case(
            "    #[test]\n    fn checks_target() {\n        let _ = \"}\";\n        target();\n    }\n",
        );
        assert_eq!(
            reach_in_mixed_file(&text, "target")
                .as_ref()
                .map(|(name, _)| name.as_str()),
            Some("checks_target")
        );
        let production = "fn production() {\n    let _ = \"{\";\n    target();\n}\n";
        assert_eq!(
            reach_in_mixed_file(production, "target"),
            None,
            "string brace must not open scope in production code"
        );
    }

    #[test]
    fn production_call_outside_test_scope_is_not_reach() {
        let text = "fn production() {\n    target();\n}\n#[cfg(test)]\nmod tests {\n}\n";
        assert_eq!(
            reach_in_mixed_file(text, "target"),
            None,
            "production call must not count even with a test module present"
        );
    }

    #[test]
    fn definition_and_unrelated_text_are_not_calls() {
        // The `fn target` definition must not count as a call site, and a
        // bare mention without a call shape must not either.
        let text = mixed_case(
            "    fn target() {}\n    #[test]\n    fn mentions() {\n        let _ = target;\n    }\n",
        );
        assert_eq!(
            reach_in_mixed_file(&text, "target"),
            None,
            "definitions and bare mentions are not calls"
        );
    }

    #[test]
    fn nested_helper_cannot_overwrite_enclosing_test_name() {
        let text = mixed_case(
            "    #[test]\n    fn checks_target() {\n        target();\n        fn helper() {}\n    }\n",
        );
        assert_eq!(
            reach_in_mixed_file(&text, "target")
                .as_ref()
                .map(|(name, _)| name.as_str()),
            Some("checks_target"),
            "nested helper must not overwrite the enclosing test name"
        );
    }

    fn write_temp_source(prefix: &str, files: &[(&str, &str)]) -> Result<PathBuf, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|err| format!("system clock before UNIX_EPOCH: {err}"))?
            .as_nanos();
        let root = std::env::temp_dir().join(format!("{prefix}-{nanos}"));
        for (rel, contents) in files {
            let path = root.join(rel);
            let parent = path
                .parent()
                .ok_or_else(|| format!("no parent for {}", path.display()))?;
            fs::create_dir_all(parent)
                .map_err(|err| format!("create temp parent failed: {err}"))?;
            fs::write(&path, contents).map_err(|err| format!("write temp source failed: {err}"))?;
        }
        Ok(root)
    }

    #[test]
    fn pipeline_comment_only_fixture_is_unreached() -> Result<(), String> {
        let root = write_temp_source(
            "unsafe-review-reach-comment-only",
            &[(
                "tests/target.rs",
                "#[test]\nfn checks_target() {\n    // target()\n}\n",
            )],
        )?;
        let (evidence, related) = reach_evidence(&root, Some(&"target".to_string()));
        let _ = fs::remove_dir_all(&root);
        assert_eq!(evidence.state, "unreached");
        assert!(related.is_empty());
        Ok(())
    }

    #[test]
    fn reach_summary_pluralizes_test_file_count() -> Result<(), String> {
        let root = write_temp_source(
            "unsafe-review-reach-plural",
            &[
                (
                    "tests/a.rs",
                    "#[test]\nfn checks_target() {\n    target();\n}\n",
                ),
                (
                    "tests/b.rs",
                    "#[test]\nfn also_checks() {\n    target();\n}\n",
                ),
            ],
        )?;
        let (evidence, _) = reach_evidence(&root, Some(&"target".to_string()));
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            evidence.summary,
            "2 related test files mention owner `target`"
        );

        let single = write_temp_source(
            "unsafe-review-reach-singular",
            &[(
                "tests/a.rs",
                "#[test]\nfn checks_target() {\n    target();\n}\n",
            )],
        )?;
        let (single_evidence, _) = reach_evidence(&single, Some(&"target".to_string()));
        let _ = fs::remove_dir_all(&single);
        assert_eq!(
            single_evidence.summary,
            "1 related test file mentions owner `target`"
        );
        Ok(())
    }

    #[test]
    fn pipeline_real_call_names_the_test() -> Result<(), String> {
        let root = write_temp_source(
            "unsafe-review-reach-real-call",
            &[(
                "tests/target.rs",
                "#[test]\nfn checks_target() {\n    target();\n}\n",
            )],
        )?;
        let (evidence, related) = reach_evidence(&root, Some(&"target".to_string()));
        let _ = fs::remove_dir_all(&root);
        assert_eq!(evidence.state, "owner_reached");
        assert_eq!(related.len(), 1);
        assert_eq!(related[0].name, "checks_target");
        Ok(())
    }

    #[test]
    fn selects_whole_calls_without_confusing_function_names_and_operators() {
        let code = "fn read() { crate::read(); v.read_to_end ( ); build!(); Point { x: 1 }; let _ = read != other; }";
        assert_eq!(
            call_names(code).collect::<Vec<_>>(),
            ["read", "read_to_end", "build", "Point"]
        );
        assert!(call_names("fn target() { let _ = target != 42; }").all(|name| name != "target"));
    }

    #[test]
    fn credits_only_calls_inside_test_braces() {
        let text = "#[test] fn t() {\n    inside(); } fn normal() { outside(); }\n";
        assert_eq!(reach_in_mixed_file(text, "inside"), Some(("t".into(), 1)));
        assert_eq!(reach_in_mixed_file(text, "outside"), None);
        let no_body = "#[cfg(test)] mod tests;\nfn f() { outside(); }\n";
        assert_eq!(reach_in_mixed_file(no_body, "outside"), None);
    }

    #[test]
    fn reach_index_is_lazy_shared_across_owners_and_fresh_between_analyses() -> Result<(), String> {
        let root = write_temp_source(
            "unsafe-review-shared-reach",
            &[
                (
                    "tests/check.rs",
                    "#[test] fn a() { first(); second(); first(); }\n#[test] fn b() { second(); }\n",
                ),
                ("benches/check.rs", "#[test] fn bench() { second(); }\n"),
            ],
        )?;
        let paths = [
            PathBuf::from("tests/check.rs"),
            PathBuf::from("benches/check.rs"),
        ];
        let reach = TestReach::new(&root, &paths);
        assert_eq!(reach.evidence(None).0.state, "unknown");
        assert!(reach.calls.get().is_none());
        let (evidence, first) = reach.evidence(Some("first"));
        assert_eq!(evidence.state, "owner_reached");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].name, "a");

        // All owners were indexed on the first lookup. A second lookup
        // must not re-read a changed file or reuse a prior owner's result.
        fs::write(root.join("tests/check.rs"), "#[test] fn c() { third(); }\n")
            .map_err(|err| err.to_string())?;
        let (_, second) = reach.evidence(Some("second"));
        assert_eq!(second.len(), 2);
        assert_eq!(second[0].file, "benches/check.rs");
        assert_eq!(second[1].file, "tests/check.rs");
        assert_eq!(second[1].name, "a");
        assert_eq!(second[1].line, 1);
        assert_eq!(reach.evidence(Some("third")).0.state, "unreached");
        let fresh = TestReach::new(&root, &paths);
        assert_eq!(fresh.evidence(Some("first")).0.state, "unreached");
        assert_eq!(fresh.evidence(Some("second")).1.len(), 1);
        assert_eq!(fresh.evidence(Some("third")).1[0].name, "c");
        fs::remove_dir_all(root).map_err(|err| err.to_string())
    }

    #[test]
    fn reach_stays_within_discovery_and_keeps_selected_unchanged_tests() -> Result<(), String> {
        use crate::api::{
            AnalysisMode, AnalyzeInput, DiffSource, DiscoveryOptions, Scope, analyze,
            analyze_with_discovery,
        };
        let root = write_temp_source(
            "unsafe-review-reach-discovery",
            &[
                (
                    "src/lib.rs",
                    "pub fn peek(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
                ),
                ("tests/local.rs", "#[test] fn local() { peek(); }\n"),
                ("child/.git", "gitdir: elsewhere\n"),
                ("child/tests/test.rs", "#[test] fn nested() { peek(); }\n"),
                ("target/tests/test.rs", "#[test] fn built() { peek(); }\n"),
            ],
        )?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("target/tests"), root.join("tests/linked"))
            .map_err(|err| err.to_string())?;
        let repo = AnalyzeInput {
            root: root.clone(),
            scope: Scope::Repo,
            mode: AnalysisMode::Repo,
            ..AnalyzeInput::default()
        };
        let full = analyze(repo.clone())?;
        assert_eq!(full.cards.len(), 1);
        assert_eq!(full.cards[0].related_tests.len(), 1);
        assert_eq!(full.cards[0].related_tests[0].file, "tests/local.rs");
        let filtered = analyze_with_discovery(
            repo,
            DiscoveryOptions {
                exclude: vec!["tests/**".to_string()],
                ..DiscoveryOptions::repo_defaults()
            },
        )?;
        assert_eq!(filtered.cards[0].reach.state, "unreached");
        assert!(filtered.cards[0].related_tests.is_empty());
        let mut diff = AnalyzeInput {
            root: root.clone(),
            diff: DiffSource::Text(
                "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,0 +2 @@\n+    unsafe { *ptr }\n"
                    .to_string(),
            ),
            ..AnalyzeInput::default()
        };
        let changed = analyze(diff.clone())?;
        assert_eq!(changed.cards[0].related_tests[0].name, "local");
        diff.include_unchanged_tests = false;
        assert_eq!(analyze(diff)?.cards[0].reach.state, "unreached");
        fs::remove_dir_all(root).map_err(|err| err.to_string())
    }
}
