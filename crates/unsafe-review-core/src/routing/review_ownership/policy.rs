//! Repository-local review-ownership overlay (beats CODEOWNERS per #2320).
//!
//! Negation via `!pattern` or `negate = true` is supported here only; GitHub CODEOWNERS
//! does not implement `!` negation.

use globset::GlobMatcher;
use serde::Deserialize;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct PolicyRule {
    pub line_number: usize,
    pub pattern: String,
    pub negated: bool,
    pub owner_tokens: Vec<String>,
    matchers: Vec<GlobMatcher>,
}

impl PolicyRule {
    pub fn matches(&self, rel_path: &str) -> bool {
        self.matchers
            .iter()
            .any(|matcher| matcher.is_match(rel_path))
    }
}

#[derive(Debug, Deserialize)]
struct PolicyFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    path_rules: Vec<PolicyPathRule>,
}

#[derive(Debug, Deserialize)]
struct PolicyPathRule {
    pattern: String,
    #[serde(default)]
    owners: Vec<String>,
    #[serde(default)]
    negate: bool,
}

pub fn policy_file_path(repo_root: &Path) -> std::path::PathBuf {
    repo_root.join(".unsafe-review/review-ownership.toml")
}

pub fn load_policy_from_repo(
    repo_root: &Path,
) -> Result<Option<(std::path::PathBuf, Vec<PolicyRule>)>, String> {
    let path = policy_file_path(repo_root);
    if !path.is_file() {
        return Ok(None);
    }
    let text =
        std::fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let file: PolicyFile = toml::from_str(&text)
        .map_err(|err| format!("parse {} as review-ownership policy: {err}", path.display()))?;
    if file.schema_version > 1 {
        return Err(format!(
            "unsupported review-ownership schema_version {}",
            file.schema_version
        ));
    }
    let mut rules = Vec::new();
    for (idx, entry) in file.path_rules.into_iter().enumerate() {
        let line_number = idx + 1;
        let mut negated = entry.negate;
        let mut pattern_text = entry.pattern.trim().to_string();
        if let Some(rest) = pattern_text.strip_prefix('!') {
            negated = true;
            pattern_text = rest.to_string();
        }
        if pattern_text.is_empty() {
            return Err(format!("policy path_rules[{line_number}]: empty pattern"));
        }
        let matchers = super::codeowners::compile_github_matchers(&pattern_text)?;
        rules.push(PolicyRule {
            line_number,
            pattern: if negated {
                format!("!{pattern_text}")
            } else {
                pattern_text
            },
            negated,
            owner_tokens: entry.owners,
            matchers,
        });
    }
    Ok(Some((path, rules)))
}

pub fn matching_policy_rules<'a>(
    rules: &'a [PolicyRule],
    rel_path: &str,
) -> Vec<(usize, &'a PolicyRule)> {
    rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.matches(rel_path))
        .collect()
}
