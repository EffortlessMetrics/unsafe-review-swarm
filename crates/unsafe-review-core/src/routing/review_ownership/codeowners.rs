use globset::{GlobBuilder, GlobMatcher};
use std::path::Path;

/// One CODEOWNERS rule in file order (index drives last-match semantics).
#[derive(Clone, Debug)]
pub struct CodeownersRule {
    pub line_number: usize,
    pub pattern: String,
    pub negated: bool,
    pub owner_tokens: Vec<String>,
    matcher: GlobMatcher,
}

impl CodeownersRule {
    pub fn matches(&self, rel_path: &str) -> bool {
        self.matcher.is_match(rel_path)
    }
}

pub fn parse_codeowners_text(text: &str) -> Result<Vec<CodeownersRule>, String> {
    let mut rules = Vec::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line_number = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let pattern = parts
            .next()
            .ok_or_else(|| format!("CODEOWNERS line {line_number}: missing pattern"))?;
        let mut negated = false;
        let mut pattern_text = pattern.to_string();
        if let Some(rest) = pattern_text.strip_prefix('!') {
            negated = true;
            pattern_text = rest.to_string();
            if pattern_text.is_empty() {
                return Err(format!(
                    "CODEOWNERS line {line_number}: negation pattern is empty"
                ));
            }
        }
        let owner_tokens: Vec<String> = parts.map(str::to_string).collect();
        let matcher = compile_github_pattern(&pattern_text).map_err(|detail| {
            format!("CODEOWNERS line {line_number}: pattern `{pattern_text}`: {detail}")
        })?;
        rules.push(CodeownersRule {
            line_number,
            pattern: if negated {
                format!("!{pattern_text}")
            } else {
                pattern_text
            },
            negated,
            owner_tokens,
            matcher,
        });
    }
    Ok(rules)
}

pub fn discover_codeowners_path(repo_root: &Path) -> Option<std::path::PathBuf> {
    const CANDIDATES: &[&str] = &[".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"];
    for candidate in CANDIDATES {
        let path = repo_root.join(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

pub fn load_codeowners_from_repo(
    repo_root: &Path,
) -> Result<(std::path::PathBuf, Vec<CodeownersRule>), String> {
    let path = discover_codeowners_path(repo_root)
        .ok_or_else(|| "no CODEOWNERS file in .github/, root, or docs/".to_string())?;
    let text =
        std::fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let rules = parse_codeowners_text(&text)?;
    Ok((path, rules))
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

pub(crate) fn compile_github_pattern(pattern: &str) -> Result<GlobMatcher, String> {
    let glob_expr = github_pattern_to_glob(pattern);
    GlobBuilder::new(&glob_expr)
        .literal_separator(true)
        .build()
        .map_err(|err| err.to_string())
        .map(|glob| glob.compile_matcher())
}

/// Translate GitHub CODEOWNERS path patterns into `globset` expressions.
fn github_pattern_to_glob(pattern: &str) -> String {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return String::new();
    }
    let anchored = pattern.strip_prefix('/');
    let core = anchored.unwrap_or(pattern);
    let mut glob = if anchored.is_some() {
        core.to_string()
    } else {
        format!("**/{core}")
    };
    if glob.ends_with('/') {
        glob.push_str("**");
    }
    glob
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_codeowners_github_path_mapping() -> Result<(), String> {
        let rule = compile_github_pattern("*.rs")
            .map(|matcher| matcher.is_match("src/lib.rs"))
            .map_err(|err| err.to_string())?;
        assert!(rule);
        let rule_root = compile_github_pattern("/docs/*").map_err(|err| err.to_string())?;
        assert!(rule_root.is_match("docs/guide.md"));
        assert!(!rule_root.is_match("src/docs/guide.md"));
        Ok(())
    }

    #[test]
    fn ownership_codeowners_last_rule_matching_keeps_file_order() -> Result<(), String> {
        let rules = parse_codeowners_text(
            "* @global\n\
             crates/runtime/** @runtime\n\
             crates/runtime/core/ @core\n",
        )?;
        let path = "crates/runtime/core/src/lib.rs";
        let matches = matching_rules(&rules, path);
        assert_eq!(matches.len(), 3);
        let (_, last) = matches
            .last()
            .ok_or_else(|| "expected a last match".to_string())?;
        assert_eq!(last.owner_tokens, vec!["@core".to_string()]);
        Ok(())
    }
}
