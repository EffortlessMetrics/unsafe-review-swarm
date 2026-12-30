use super::types::OwnershipLimitation;
use globset::{GlobBuilder, GlobMatcher};
use std::path::{Path, PathBuf};

/// One CODEOWNERS rule in file order (index drives last-match semantics).
#[derive(Clone, Debug)]
pub struct CodeownersRule {
    pub line_number: usize,
    pub pattern: String,
    pub owner_tokens: Vec<String>,
    matchers: Vec<GlobMatcher>,
}

impl CodeownersRule {
    pub fn matches(&self, rel_path: &str) -> bool {
        self.matchers
            .iter()
            .any(|matcher| matcher.is_match(rel_path))
    }
}

#[derive(Clone, Debug, Default)]
pub struct ParsedCodeowners {
    pub rules: Vec<CodeownersRule>,
    pub skipped_lines: Vec<OwnershipLimitation>,
}

/// Parse CODEOWNERS text. Invalid lines are skipped (GitHub ignores unusable lines) and
/// recorded in `skipped_lines`. GitHub does not support `!` negation; a leading `!` is
/// part of the pattern literal.
pub fn parse_codeowners_text(text: &str) -> ParsedCodeowners {
    let mut parsed = ParsedCodeowners::default();
    for (idx, raw_line) in text.lines().enumerate() {
        let line_number = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(pattern) = parts.next() else {
            continue;
        };
        let pattern_text = pattern.to_string();
        if pattern_text.is_empty() {
            continue;
        }
        let owner_tokens: Vec<String> = parts.map(str::to_string).collect();
        let matchers = match compile_github_matchers(&pattern_text) {
            Ok(matchers) => matchers,
            Err(detail) => {
                parsed.skipped_lines.push(OwnershipLimitation {
                    code: "codeowners_line_skipped".to_string(),
                    detail: format!("CODEOWNERS line {line_number}: {detail}"),
                });
                continue;
            }
        };
        parsed.rules.push(CodeownersRule {
            line_number,
            pattern: pattern_text,
            owner_tokens,
            matchers,
        });
    }
    parsed
}

pub fn discover_codeowners_path(repo_root: &Path) -> Option<PathBuf> {
    const CANDIDATES: &[&str] = &[".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"];
    for candidate in CANDIDATES {
        let path = repo_root.join(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

#[derive(Clone, Debug)]
pub enum CodeownersLoad {
    Absent,
    Present {
        path: PathBuf,
        rules: Vec<CodeownersRule>,
        skipped_lines: Vec<OwnershipLimitation>,
    },
}

pub fn load_codeowners_from_repo(repo_root: &Path) -> Result<CodeownersLoad, String> {
    let Some(path) = discover_codeowners_path(repo_root) else {
        return Ok(CodeownersLoad::Absent);
    };
    let text =
        std::fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let parsed = parse_codeowners_text(&text);
    Ok(CodeownersLoad::Present {
        path,
        rules: parsed.rules,
        skipped_lines: parsed.skipped_lines,
    })
}

pub fn matching_rules<'a>(
    rules: &'a [CodeownersRule],
    rel_path: &str,
) -> Vec<(usize, &'a CodeownersRule)> {
    rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.matches(rel_path))
        .collect()
}

pub(crate) fn compile_github_matchers(pattern: &str) -> Result<Vec<GlobMatcher>, String> {
    let glob_exprs = github_pattern_globs(pattern);
    if glob_exprs.is_empty() {
        return Err("empty glob".to_string());
    }
    glob_exprs
        .iter()
        .map(|glob_expr| {
            GlobBuilder::new(glob_expr)
                .literal_separator(true)
                .build()
                .map_err(|err| err.to_string())
                .map(|glob| glob.compile_matcher())
        })
        .collect()
}

fn pattern_has_wildcard(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

fn github_pattern_to_primary_glob(pattern: &str) -> (String, String, bool) {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return (String::new(), String::new(), false);
    }
    let leading_anchor = pattern.starts_with('/');
    let without_leading = pattern.trim_start_matches('/');
    let directory_trailing = without_leading.ends_with('/');
    let core = without_leading.trim_end_matches('/').to_string();

    let anchored = leading_anchor || core.contains('/');
    let basename_directory = directory_trailing && !core.contains('/') && !leading_anchor;

    let mut glob = if basename_directory {
        format!("**/{core}/**")
    } else if anchored {
        core.clone()
    } else {
        format!("**/{core}")
    };

    if directory_trailing && anchored && !basename_directory {
        if !glob.ends_with('/') {
            glob.push('/');
        }
        glob.push_str("**");
    }
    (glob, core, leading_anchor)
}

/// Translate GitHub CODEOWNERS path patterns into `globset` expressions (gitignore rules).
pub(crate) fn github_pattern_globs(pattern: &str) -> Vec<String> {
    let (primary, core, _leading_anchor) = github_pattern_to_primary_glob(pattern);
    if primary.is_empty() {
        return Vec::new();
    }
    if pattern_has_wildcard(&core) || primary.ends_with("/**") {
        return vec![primary];
    }
    let descendant = format!("{primary}/**");
    vec![primary, descendant]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern_matches(pattern: &str, path: &str) -> Result<bool, String> {
        Ok(compile_github_matchers(pattern)?
            .iter()
            .any(|matcher| matcher.is_match(path)))
    }

    #[test]
    fn ownership_codeowners_github_path_mapping() -> Result<(), String> {
        assert!(
            pattern_matches("*.rs", "src/lib.rs")?,
            "unanchored *.rs matches any depth"
        );
        assert!(pattern_matches("docs/*", "docs/guide.md")?);
        assert!(
            !pattern_matches("docs/*", "src/docs/guide.md")?,
            "docs/* is repository-root anchored"
        );
        assert!(pattern_matches("crates/**", "crates/runtime/lib.rs")?);
        assert!(
            !pattern_matches("crates/**", "vendor/crates/x.rs")?,
            "crates/** does not match under vendor/"
        );
        assert!(pattern_matches("apps/", "src/apps/x.rs")?);
        assert!(pattern_matches("docs/", "sub/docs/guide.md")?);
        assert!(pattern_matches("/apps/github", "apps/github/src/lib.rs")?);
        assert!(pattern_matches("/src/lib.rs", "src/lib.rs")?);
        assert!(pattern_matches("/docs/", "docs/guide.md")?);
        assert!(!pattern_matches("/docs/", "vendor/docs/guide.md")?);
        assert!(!pattern_matches("/apps/", "src/apps/x.rs")?);
        assert!(pattern_matches("/docs/v1.2", "docs/v1.2/intro.md")?);
        assert!(pattern_matches("/foo.d", "foo.d/bar")?);
        assert!(pattern_matches("Makefile", "Makefile")?);
        assert!(pattern_matches("Makefile", "src/Makefile")?);
        assert!(pattern_matches("LICENSE", "LICENSE")?);
        assert!(pattern_matches("/Dockerfile", "Dockerfile")?);
        assert!(pattern_matches(".github", ".github/workflows/ci.yml")?);
        Ok(())
    }

    #[test]
    fn ownership_codeowners_literal_patterns_own_path_and_directory_children() -> Result<(), String>
    {
        let parsed = parse_codeowners_text(
            "Makefile @a\n\
             LICENSE @b\n\
             /Dockerfile @c\n\
             .github @d\n",
        );
        for (path, owner) in [
            ("Makefile", "@a"),
            ("src/Makefile", "@a"),
            ("LICENSE", "@b"),
            ("Dockerfile", "@c"),
            (".github/workflows/ci.yml", "@d"),
        ] {
            let matches = matching_rules(&parsed.rules, path);
            let (_, last) = matches
                .last()
                .ok_or_else(|| format!("expected match for {path}"))?;
            assert_eq!(
                last.owner_tokens,
                vec![owner.to_string()],
                "last owner for {path}"
            );
        }
        Ok(())
    }

    #[test]
    fn ownership_codeowners_root_anchored_directory_trailing_slash() -> Result<(), String> {
        let parsed = parse_codeowners_text(
            "/docs/ @root-docs\n\
             /apps/ @root-apps\n",
        );
        assert_owner_last(&parsed, "docs/guide.md", Some("@root-docs"))?;
        assert_owner_last(&parsed, "vendor/docs/guide.md", None)?;
        assert_owner_last(&parsed, "src/apps/x.rs", None)?;
        Ok(())
    }

    #[test]
    fn ownership_codeowners_dotted_literal_path_covers_descendants() -> Result<(), String> {
        let parsed = parse_codeowners_text(
            "/docs/v1.2 @a\n\
             /foo.d @b\n\
             /src/lib.rs @c\n",
        );
        assert_owner_last(&parsed, "docs/v1.2/intro.md", Some("@a"))?;
        assert_owner_last(&parsed, "foo.d/bar", Some("@b"))?;
        assert_owner_last(&parsed, "src/lib.rs", Some("@c"))?;
        Ok(())
    }

    fn assert_owner_last(
        parsed: &ParsedCodeowners,
        path: &str,
        expected: Option<&str>,
    ) -> Result<(), String> {
        let matches = matching_rules(&parsed.rules, path);
        match expected {
            Some(owner) => {
                let (_, last) = matches
                    .last()
                    .ok_or_else(|| format!("expected match for {path}"))?;
                assert_eq!(
                    last.owner_tokens,
                    vec![owner.to_string()],
                    "last owner for {path}"
                );
            }
            None => assert!(
                matches.is_empty(),
                "expected no rule match for {path}, got {}",
                matches.len()
            ),
        }
        Ok(())
    }

    #[test]
    fn ownership_codeowners_directory_name_inherits_descendants() -> Result<(), String> {
        let parsed = parse_codeowners_text(
            "/apps/ @default\n\
             /apps/github @specific\n",
        );
        let matches = matching_rules(&parsed.rules, "apps/github/src/lib.rs");
        let (_, last) = matches
            .last()
            .ok_or_else(|| "expected last match".to_string())?;
        assert_eq!(last.owner_tokens, vec!["@specific".to_string()]);
        Ok(())
    }

    #[test]
    fn ownership_codeowners_last_rule_matching_keeps_file_order() -> Result<(), String> {
        let parsed = parse_codeowners_text(
            "* @global\n\
             crates/runtime/** @runtime\n\
             crates/runtime/core/ @core\n",
        );
        let path = "crates/runtime/core/src/lib.rs";
        let matches = matching_rules(&parsed.rules, path);
        assert_eq!(matches.len(), 3);
        let (_, last) = matches
            .last()
            .ok_or_else(|| "expected a last match".to_string())?;
        assert_eq!(last.owner_tokens, vec!["@core".to_string()]);
        Ok(())
    }

    #[test]
    fn ownership_codeowners_bang_prefix_is_literal_not_github_negation() -> Result<(), String> {
        let parsed = parse_codeowners_text(
            "* @fallback\n\
             !vendor/** @ignored-syntax\n",
        );
        let resolved = matching_rules(&parsed.rules, "vendor/lib.rs");
        let (_, last) = resolved
            .last()
            .ok_or_else(|| "expected last match".to_string())?;
        assert_eq!(
            last.owner_tokens,
            vec!["@fallback".to_string()],
            "GitHub does not apply ! negation; only * matches vendor/lib.rs"
        );
        assert!(parsed.skipped_lines.is_empty());
        Ok(())
    }

    #[test]
    fn ownership_codeowners_skips_invalid_line_and_keeps_valid_rules() -> Result<(), String> {
        let parsed = parse_codeowners_text("valid/ @ok\n[bogus\nstill/* @still\n");
        assert_eq!(parsed.rules.len(), 2);
        assert_eq!(parsed.skipped_lines.len(), 1);
        assert!(parsed.skipped_lines[0].code == "codeowners_line_skipped");
        Ok(())
    }

    #[test]
    fn ownership_codeowners_file_precedence_prefers_dot_github() -> Result<(), String> {
        let root = std::env::temp_dir().join(format!(
            "unsafe-review-co-precedence-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".github")).map_err(|err| err.to_string())?;
        std::fs::write(root.join(".github/CODEOWNERS"), "src/** @from-dot-github\n")
            .map_err(|err| err.to_string())?;
        std::fs::write(root.join("CODEOWNERS"), "src/** @from-root\n")
            .map_err(|err| err.to_string())?;
        let load = load_codeowners_from_repo(&root)?;
        let CodeownersLoad::Present { path, rules, .. } = load else {
            return Err("expected CODEOWNERS present".to_string());
        };
        assert!(
            path.ends_with(".github/CODEOWNERS"),
            "first existing file in GitHub order must win"
        );
        let matches = matching_rules(&rules, "src/lib.rs");
        let match_last = matches.last().ok_or_else(|| "expected match".to_string())?;
        assert_eq!(
            match_last.1.owner_tokens,
            vec!["@from-dot-github".to_string()]
        );
        Ok(())
    }
}
