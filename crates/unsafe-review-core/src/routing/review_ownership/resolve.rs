use super::OwnershipCatalog;
use super::codeowners::{self, CodeownersRule};
use super::policy::{self, PolicyRule};
use super::types::{
    EscalationState, OwnershipApplicability, OwnershipLimitation, OwnershipRuleMatch,
    OwnershipSource, ReviewOwner, ReviewOwnership, ReviewSubject, normalize_subject_path,
    parse_owner_token,
};
use std::path::Path;

pub fn load_ownership_catalog(repo_root: &Path) -> Result<OwnershipCatalog, String> {
    let mut catalog = OwnershipCatalog::default();
    if let Some((path, rules)) = policy::load_policy_from_repo(repo_root)? {
        catalog.policy_path = Some(path);
        catalog.policy_rules = rules;
    }
    if let Ok((path, rules)) = codeowners::load_codeowners_from_repo(repo_root) {
        catalog.codeowners_path = Some(path);
        catalog.codeowners_rules = rules;
    }
    Ok(catalog)
}

pub fn resolve_path_review_ownership(
    catalog: &OwnershipCatalog,
    rel_path: &str,
) -> Result<ReviewOwnership, String> {
    let path = normalize_subject_path(rel_path);
    if path.is_empty() {
        return Err("path is empty".to_string());
    }

    let policy_matches = policy::matching_policy_rules(&catalog.policy_rules, &path);
    let codeowners_matches = codeowners::matching_rules(&catalog.codeowners_rules, &path);

    let mut audit_trail = Vec::new();
    let mut limitations = Vec::new();

    if !policy_matches.is_empty() {
        append_audit(
            &mut audit_trail,
            OwnershipSource::ExplicitUnsafeReviewConfig,
            &policy_matches,
            None,
        );
        if let Some((_, rule)) = policy_matches.last().copied() {
            return finish_resolution(
                &path,
                OwnershipSource::ExplicitUnsafeReviewConfig,
                RuleView::from(rule),
                &codeowners_matches,
                &mut audit_trail,
                std::mem::take(&mut limitations),
            );
        }
    }

    if !codeowners_matches.is_empty() {
        append_audit(
            &mut audit_trail,
            OwnershipSource::Codeowners,
            &[],
            Some(&codeowners_matches),
        );
        if let Some((_, rule)) = codeowners_matches.last().copied() {
            return finish_resolution(
                &path,
                OwnershipSource::Codeowners,
                rule_from_codeowners(rule),
                &[],
                &mut audit_trail,
                std::mem::take(&mut limitations),
            );
        }
    }

    limitations.push(OwnershipLimitation {
        code: "no_review_owner_configured".to_string(),
        detail: "No explicit policy or CODEOWNERS rule matched this path".to_string(),
    });
    Ok(ReviewOwnership {
        subject: ReviewSubject { path },
        owners: Vec::new(),
        source: OwnershipSource::Unknown,
        applicability: OwnershipApplicability::NotConfigured,
        escalation: EscalationState::Unowned {
            reason: "Human review required — no review owner is configured for this seam"
                .to_string(),
        },
        limitations,
        audit_trail,
    })
}

struct RuleView<'a> {
    line_number: usize,
    pattern: &'a str,
    negated: bool,
    owner_tokens: &'a [String],
}

fn rule_from_codeowners(rule: &CodeownersRule) -> RuleView<'_> {
    RuleView {
        line_number: rule.line_number,
        pattern: &rule.pattern,
        negated: rule.negated,
        owner_tokens: &rule.owner_tokens,
    }
}

fn finish_resolution(
    path: &str,
    source: OwnershipSource,
    rule: RuleView<'_>,
    superseded_codeowners: &[(usize, &CodeownersRule)],
    audit_trail: &mut Vec<OwnershipRuleMatch>,
    mut limitations: Vec<OwnershipLimitation>,
) -> Result<ReviewOwnership, String> {
    mark_selected(audit_trail, source, rule.line_number);

    if source == OwnershipSource::ExplicitUnsafeReviewConfig && !superseded_codeowners.is_empty() {
        for (_, co_rule) in superseded_codeowners {
            limitations.push(OwnershipLimitation {
                code: "codeowners_superseded".to_string(),
                detail: format!(
                    "CODEOWNERS rule `{}` (line {}) also matched but explicit review-ownership policy takes precedence",
                    co_rule.pattern, co_rule.line_number
                ),
            });
            audit_trail.push(OwnershipRuleMatch {
                source: OwnershipSource::Codeowners,
                pattern: co_rule.pattern.clone(),
                line_number: co_rule.line_number,
                owners: co_rule.owner_tokens.clone(),
                selected: false,
                negated: co_rule.negated,
            });
        }
    }

    if rule.negated {
        limitations.push(OwnershipLimitation {
            code: "negated_path_rule".to_string(),
            detail: format!(
                "Last matching rule `{}` is a negation; review owners are not inherited from earlier rules",
                rule.pattern
            ),
        });
        return Ok(ReviewOwnership {
            subject: ReviewSubject {
                path: path.to_string(),
            },
            owners: Vec::new(),
            source,
            applicability: OwnershipApplicability::Active,
            escalation: EscalationState::Unowned {
                reason: "Human review required — ownership is explicitly negated for this path"
                    .to_string(),
            },
            limitations,
            audit_trail: audit_trail.clone(),
        });
    }

    let owners = owners_from_tokens(rule.owner_tokens)?;
    if owners.is_empty() {
        limitations.push(OwnershipLimitation {
            code: "matched_rule_without_owners".to_string(),
            detail: format!(
                "Last matching rule `{}` (line {}) lists no review owners",
                rule.pattern, rule.line_number
            ),
        });
        return Ok(ReviewOwnership {
            subject: ReviewSubject {
                path: path.to_string(),
            },
            owners,
            source,
            applicability: OwnershipApplicability::Active,
            escalation: EscalationState::Unowned {
                reason: "Human review required — matched rule lists no review owners".to_string(),
            },
            limitations,
            audit_trail: audit_trail.clone(),
        });
    }

    let escalation = EscalationState::HumanReviewRequired {
        reason:
            "Human review required — unresolved safety obligations need a configured review owner"
                .to_string(),
    };
    Ok(ReviewOwnership {
        subject: ReviewSubject {
            path: path.to_string(),
        },
        owners,
        source,
        applicability: OwnershipApplicability::Active,
        escalation,
        limitations,
        audit_trail: audit_trail.clone(),
    })
}

fn owners_from_tokens(tokens: &[String]) -> Result<Vec<ReviewOwner>, String> {
    let mut owners = Vec::new();
    for token in tokens {
        owners.push(parse_owner_token(token)?);
    }
    Ok(owners)
}

fn mark_selected(
    audit_trail: &mut [OwnershipRuleMatch],
    source: OwnershipSource,
    line_number: usize,
) {
    for entry in audit_trail.iter_mut() {
        if entry.source == source && entry.line_number == line_number {
            entry.selected = true;
        }
    }
}

fn append_audit(
    audit_trail: &mut Vec<OwnershipRuleMatch>,
    source: OwnershipSource,
    policy_matches: &[(usize, &PolicyRule)],
    codeowners_matches: Option<&[(usize, &CodeownersRule)]>,
) {
    for (_, rule) in policy_matches {
        audit_trail.push(OwnershipRuleMatch {
            source,
            pattern: rule.pattern.clone(),
            line_number: rule.line_number,
            owners: rule.owner_tokens.clone(),
            selected: false,
            negated: rule.negated,
        });
    }
    if let Some(matches) = codeowners_matches {
        for (_, rule) in matches {
            audit_trail.push(OwnershipRuleMatch {
                source: OwnershipSource::Codeowners,
                pattern: rule.pattern.clone(),
                line_number: rule.line_number,
                owners: rule.owner_tokens.clone(),
                selected: false,
                negated: rule.negated,
            });
        }
    }
}

impl RuleView<'_> {
    fn from_policy(rule: &PolicyRule) -> RuleView<'_> {
        RuleView {
            line_number: rule.line_number,
            pattern: &rule.pattern,
            negated: rule.negated,
            owner_tokens: &rule.owner_tokens,
        }
    }
}

// Policy branch uses PolicyRule directly in resolve — fix finish_resolution call for policy:
impl<'a> From<&'a PolicyRule> for RuleView<'a> {
    fn from(rule: &'a PolicyRule) -> Self {
        RuleView::from_policy(rule)
    }
}
