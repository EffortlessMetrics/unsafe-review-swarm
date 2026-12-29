//! Offline discovery of human review owners (CODEOWNERS + explicit policy).
//!
//! Optional [`.unsafe-review/review-ownership.toml`] is part of PR 1 because issue #2320
//! precedence requires explicit unsafe-review ownership policy to beat CODEOWNERS. This file
//! is a minimal path→owner overlay only; richer module/family mappings remain the PR 3 seam.

mod codeowners;
mod policy;
mod resolve;
mod types;

pub use resolve::{load_ownership_catalog, resolve_path_review_ownership};
pub use types::*;

use codeowners::CodeownersRule;
use policy::PolicyRule;
use std::path::{Path, PathBuf};

/// Parsed repository inputs for offline routing.
#[derive(Clone, Debug, Default)]
pub struct OwnershipCatalog {
    policy_path: Option<PathBuf>,
    policy_rules: Vec<PolicyRule>,
    codeowners_path: Option<PathBuf>,
    codeowners_rules: Vec<CodeownersRule>,
    pub limitations: Vec<OwnershipLimitation>,
}

impl OwnershipCatalog {
    pub fn limitations(&self) -> &[OwnershipLimitation] {
        &self.limitations
    }

    pub fn codeowners_path(&self) -> Option<&Path> {
        self.codeowners_path.as_deref()
    }

    pub fn policy_path(&self) -> Option<&Path> {
        self.policy_path.as_deref()
    }

    pub(crate) fn policy_rules(&self) -> &[PolicyRule] {
        &self.policy_rules
    }

    pub(crate) fn codeowners_rules(&self) -> &[CodeownersRule] {
        &self.codeowners_rules
    }

    pub(crate) fn set_policy(&mut self, path: PathBuf, rules: Vec<PolicyRule>) {
        self.policy_path = Some(path);
        self.policy_rules = rules;
    }

    pub(crate) fn set_codeowners(&mut self, path: PathBuf, rules: Vec<CodeownersRule>) {
        self.codeowners_path = Some(path);
        self.codeowners_rules = rules;
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn write_file(path: PathBuf, contents: &str) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        fs::write(&path, contents).map_err(|err| err.to_string())
    }

    fn disposable_repo(
        name: &str,
        codeowners: &str,
        policy: Option<&str>,
    ) -> Result<PathBuf, String> {
        let root = std::env::temp_dir().join(format!(
            "unsafe-review-ownership-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).map_err(|err| err.to_string())?;
        write_file(root.join(".github/CODEOWNERS"), codeowners)?;
        if let Some(policy_text) = policy {
            write_file(
                root.join(".unsafe-review/review-ownership.toml"),
                policy_text,
            )?;
        }
        Ok(root)
    }

    #[test]
    fn ownership_last_match_wins_over_earlier_global_rule() -> Result<(), String> {
        let root = disposable_repo(
            "last-match",
            "* @global-team\n\
             crates/runtime/** @runtime\n",
            None,
        )?;
        let catalog = load_ownership_catalog(&root)?;
        let resolved = resolve_path_review_ownership(&catalog, "crates/runtime/core/src/lib.rs")?;
        assert_eq!(resolved.source, OwnershipSource::Codeowners);
        assert_eq!(
            resolved
                .owners
                .iter()
                .map(|owner| owner.identity.as_str())
                .collect::<Vec<_>>(),
            vec!["@runtime"]
        );
        let selected = resolved
            .audit_trail
            .iter()
            .filter(|entry| entry.selected)
            .collect::<Vec<_>>();
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].pattern, "crates/runtime/**");
        Ok(())
    }

    #[test]
    fn ownership_policy_negation_last_match_clears_inherited_owners() -> Result<(), String> {
        let root = disposable_repo(
            "policy-negation",
            "* @fallback\n",
            Some(
                "schema_version = 1\n\n\
                 [[path_rules]]\n\
                 pattern = \"vendor/**\"\n\
                 owners = [\"@vendor\"]\n\n\
                 [[path_rules]]\n\
                 pattern = \"!vendor/generated/**\"\n\
                 owners = []\n",
            ),
        )?;
        let catalog = load_ownership_catalog(&root)?;
        let blocked = resolve_path_review_ownership(&catalog, "vendor/generated/foo.rs")?;
        assert!(blocked.owners.is_empty());
        assert_eq!(blocked.source, OwnershipSource::ExplicitUnsafeReviewConfig);
        assert!(
            blocked
                .limitations
                .iter()
                .any(|item| item.code == "negated_path_rule")
        );

        let sibling = resolve_path_review_ownership(&catalog, "vendor/lib.rs")?;
        assert_eq!(sibling.owners[0].identity, "@vendor");
        Ok(())
    }

    #[test]
    fn ownership_absent_owners_on_last_match_is_actionable_unowned() -> Result<(), String> {
        let root = disposable_repo(
            "absent",
            "* @named\n\
             docs/\n",
            None,
        )?;
        let catalog = load_ownership_catalog(&root)?;
        let resolved = resolve_path_review_ownership(&catalog, "docs/guide.md")?;
        assert!(resolved.owners.is_empty());
        assert!(matches!(
            resolved.escalation,
            EscalationState::Unowned { .. }
        ));
        assert!(
            resolved
                .limitations
                .iter()
                .any(|item| item.code == "matched_rule_without_owners")
        );
        Ok(())
    }

    #[test]
    fn ownership_nested_paths_match_without_collapsing_owners() -> Result<(), String> {
        let root = disposable_repo(
            "nested",
            "crates/** @crate-owners\n\
             crates/nested/deep/** @deep @second\n",
            None,
        )?;
        let catalog = load_ownership_catalog(&root)?;
        let resolved = resolve_path_review_ownership(&catalog, "crates/nested/deep/src/module.rs")?;
        let names = resolved
            .owners
            .iter()
            .map(|owner| owner.identity.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["@deep", "@second"]);
        Ok(())
    }

    #[test]
    fn ownership_explicit_policy_beats_codeowners_and_stays_visible() -> Result<(), String> {
        let root = disposable_repo(
            "policy-precedence",
            "crates/** @codeowners-team\n",
            Some(
                "schema_version = 1\n\n\
                 [[path_rules]]\n\
                 pattern = \"crates/secret/**\"\n\
                 owners = [\"@policy-security\"]\n",
            ),
        )?;
        let catalog = load_ownership_catalog(&root)?;
        let resolved = resolve_path_review_ownership(&catalog, "crates/secret/src/lib.rs")?;
        assert_eq!(resolved.source, OwnershipSource::ExplicitUnsafeReviewConfig);
        assert_eq!(resolved.owners[0].identity, "@policy-security");
        assert!(
            resolved
                .limitations
                .iter()
                .any(|item| item.code == "codeowners_superseded")
        );
        Ok(())
    }

    #[test]
    fn ownership_unmatched_path_is_unknown_and_unowned() -> Result<(), String> {
        let root = disposable_repo("empty-rules", "# comment only\n", None)?;
        let catalog = load_ownership_catalog(&root)?;
        let resolved = resolve_path_review_ownership(&catalog, "src/lib.rs")?;
        assert_eq!(resolved.source, OwnershipSource::Unknown);
        assert_eq!(
            resolved.applicability,
            OwnershipApplicability::NotConfigured
        );
        assert!(resolved.owners.is_empty());
        Ok(())
    }

    #[test]
    fn ownership_load_surfaces_skipped_codeowners_lines() -> Result<(), String> {
        let root = disposable_repo("skipped-line", "good/ @ok\n[invalid-line\n", None)?;
        let catalog = load_ownership_catalog(&root)?;
        assert_eq!(catalog.limitations().len(), 1);
        assert_eq!(catalog.limitations()[0].code, "codeowners_line_skipped");
        let resolved = resolve_path_review_ownership(&catalog, "good/file.rs")?;
        assert_eq!(resolved.owners[0].identity, "@ok");
        Ok(())
    }
}
