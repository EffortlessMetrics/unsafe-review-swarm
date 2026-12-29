use serde::{Deserialize, Serialize};

/// Stable subject identity for routing (path-level audit in PR 1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSubject {
    pub path: String,
}

/// Human or team review owner candidate — not the Rust item `owner` field on cards.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewOwner {
    pub identity: String,
    pub kind: OwnerKind,
    pub scope: OwnerScope,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwnerKind {
    User,
    Team,
    Role,
    LocalAlias,
    Email,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwnerScope {
    Repository,
}

/// Provenance for the selected owner list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwnershipSource {
    ExplicitUnsafeReviewConfig,
    Codeowners,
    ManifestOrModulePolicy,
    ApplicableReviewDecision,
    Imported,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwnershipApplicability {
    Active,
    Superseded { by: OwnershipSource },
    NotConfigured,
}

/// Escalation routing evidence — not approval to merge or edit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EscalationState {
    HumanReviewRequired { reason: String },
    Unowned { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipLimitation {
    pub code: String,
    pub detail: String,
}

/// One matched rule retained for audit (including superseded CODEOWNERS matches).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnershipRuleMatch {
    pub source: OwnershipSource,
    pub pattern: String,
    pub line_number: usize,
    pub owners: Vec<String>,
    pub selected: bool,
    pub negated: bool,
}

/// Canonical read-only ownership projection for one repository path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewOwnership {
    pub subject: ReviewSubject,
    pub owners: Vec<ReviewOwner>,
    pub source: OwnershipSource,
    pub applicability: OwnershipApplicability,
    pub escalation: EscalationState,
    pub limitations: Vec<OwnershipLimitation>,
    pub audit_trail: Vec<OwnershipRuleMatch>,
}

pub(crate) fn normalize_subject_path(path: &str) -> String {
    path.trim()
        .trim_start_matches("./")
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_string()
}

pub(crate) fn parse_owner_token(token: &str) -> Result<ReviewOwner, String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err("empty owner token".to_string());
    }
    if trimmed.len() > 256 {
        return Err("owner token exceeds 256 characters".to_string());
    }
    let (kind, identity) =
        if trimmed.contains('@') && trimmed.contains('.') && !trimmed.starts_with('@') {
            (OwnerKind::Email, trimmed.to_string())
        } else if let Some(rest) = trimmed.strip_prefix('@') {
            if rest.is_empty() {
                return Err("bare @ is not a valid owner".to_string());
            }
            let kind = if rest.contains('/') {
                OwnerKind::Team
            } else {
                OwnerKind::User
            };
            (kind, trimmed.to_string())
        } else if let Some(alias) = trimmed.strip_prefix('%') {
            if alias.is_empty() {
                return Err("bare % is not a valid local alias".to_string());
            }
            (OwnerKind::LocalAlias, alias.to_string())
        } else if trimmed.starts_with(':') {
            (OwnerKind::Role, trimmed.to_string())
        } else {
            (OwnerKind::LocalAlias, trimmed.to_string())
        };
    if identity.chars().any(|ch| ch.is_control()) {
        return Err("owner token contains control characters".to_string());
    }
    Ok(ReviewOwner {
        identity,
        kind,
        scope: OwnerScope::Repository,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_owner_token;

    #[test]
    fn ownership_rejects_bare_percent_owner_token() {
        match parse_owner_token("%") {
            Ok(_) => panic!("bare % must be rejected"),
            Err(err) => assert!(err.contains("bare %")),
        }
    }
}
