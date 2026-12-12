use crate::api::AnalyzeOutput;
use crate::candidate::{
    ManualCandidate, ManualCandidateOracleMap, ManualCandidateProofMode, load_manual_candidates,
};
use crate::domain::{
    CardId, ReachEvidence, ReceiptCardIdKind, ReviewCard, SubjectApplicability, SubjectBinding,
    WitnessEvidence, WitnessReceipt, WitnessRoute, parse_command_line,
};
use crate::util::path_display;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const AUDIT_TRUST_BOUNDARY: &str = "Static receipt audit only; this checks saved receipt metadata against current ReviewCards and manual candidates, does not execute witnesses or external tests, does not independently prove site reach, is not memory-safety proof, not UB-free status, not Miri-clean status, and does not make policy decisions.";

#[derive(Clone, Debug, Default)]
pub(crate) struct ReceiptIndex {
    by_card_id: BTreeMap<String, ImportedReceipt>,
    reach_by_card_id: BTreeMap<String, ImportedReachReceipt>,
    metadata_by_card_id: BTreeMap<String, Vec<ReceiptMetadata>>,
    audit_date: Option<String>,
}

#[derive(Clone, Debug)]
struct ImportedReceipt {
    tool: String,
    strength: String,
    evidence: WitnessEvidence,
    subject: Option<SubjectBinding>,
}

#[derive(Clone, Debug)]
struct ImportedReachReceipt {
    evidence: ReachEvidence,
    subject: Option<SubjectBinding>,
    strength: String,
}

#[derive(Clone, Debug)]
struct ReceiptMetadata {
    tool: String,
    strength: String,
    expires_at: String,
}

impl ReceiptIndex {
    pub(crate) fn load(root: &Path) -> Result<Self, String> {
        let audit_date = current_utc_date()?;
        Self::load_with_date(root, &audit_date)
    }

    fn load_with_date(root: &Path, audit_date: &str) -> Result<Self, String> {
        let dir = root.join(".unsafe-review").join("receipts");
        if !dir.is_dir() {
            return Ok(Self::default());
        }
        let mut by_card_id = BTreeMap::new();
        let mut reach_by_card_id = BTreeMap::new();
        let mut metadata_by_card_id = BTreeMap::new();
        let entries =
            fs::read_dir(&dir).map_err(|err| format!("read {} failed: {err}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|err| format!("read_dir entry failed: {err}"))?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let receipt = parse_receipt_file(&path)?;
            metadata_by_card_id
                .entry(receipt.card_id.clone())
                .or_insert_with(Vec::new)
                .push(ReceiptMetadata {
                    tool: receipt.tool.clone(),
                    strength: receipt.strength.clone(),
                    expires_at: receipt.expires_at.clone(),
                });
            if receipt.expires_at.as_str() < audit_date {
                continue;
            }
            if imports_witness_evidence(&receipt.tool, &receipt.strength)
                && by_card_id
                    .insert(
                        receipt.card_id.clone(),
                        ImportedReceipt {
                            tool: receipt.tool.clone(),
                            strength: receipt.strength.clone(),
                            evidence: receipt.evidence.clone(),
                            subject: receipt.subject.clone(),
                        },
                    )
                    .is_some()
            {
                return Err(format!(
                    "{} imports duplicate witness receipt for card_id `{}`",
                    path.display(),
                    receipt.card_id
                ));
            }
            if imports_reach_evidence(&receipt.tool, &receipt.strength)
                && reach_by_card_id
                    .insert(
                        receipt.card_id.clone(),
                        ImportedReachReceipt {
                            evidence: ReachEvidence {
                                state: "external_reached".to_string(),
                                summary: format!(
                                    "External integration reach receipt imported: {}",
                                    receipt.evidence.summary
                                ),
                            },
                            subject: receipt.subject.clone(),
                            strength: receipt.strength.clone(),
                        },
                    )
                    .is_some()
            {
                return Err(format!(
                    "{} imports duplicate reach receipt for card_id `{}`",
                    path.display(),
                    receipt.card_id
                ));
            }
        }
        Ok(Self {
            by_card_id,
            reach_by_card_id,
            metadata_by_card_id,
            audit_date: Some(audit_date.to_string()),
        })
    }

    /// Every parsed receipt has metadata, including expired and weak
    /// entries whose explanation must survive even when nothing imports.
    pub(crate) fn contains(&self, id: &CardId) -> bool {
        self.metadata_by_card_id.contains_key(&id.0)
    }

    /// Only active subject-bound receipts compare the checkout identity.
    pub(crate) fn needs_tree_facts(&self) -> bool {
        self.by_card_id
            .values()
            .any(|receipt| receipt.subject.is_some())
            || self
                .reach_by_card_id
                .values()
                .any(|receipt| receipt.subject.is_some())
    }

    pub(crate) fn reach_evidence_for(
        &self,
        id: &CardId,
        static_reach: ReachEvidence,
        current: &SubjectBinding,
    ) -> ReachEvidence {
        if static_reach.state != "unreached" {
            return static_reach;
        }
        let Some(receipt) = self.reach_by_card_id.get(&id.0) else {
            return static_reach;
        };
        // A stale or inapplicable reach receipt never upgrades reach: the
        // static finding stands and the audit surface carries the reason.
        if inapplicable_reason(
            "external-integration-test",
            &receipt.strength,
            receipt.subject.as_ref(),
            current,
        )
        .is_some()
        {
            return static_reach;
        }
        receipt.evidence.clone()
    }

    /// Returns `true` when an imported receipt exists for `id` but its tool
    /// does not match any of the routed witness tools — a tool mismatch.
    ///
    /// This is distinct from "no receipt at all" (`by_card_id` has no entry).
    pub(crate) fn has_tool_mismatch_for(&self, id: &CardId, routes: &[WitnessRoute]) -> bool {
        let Some(receipt) = self.by_card_id.get(&id.0) else {
            return false;
        };
        !routes
            .iter()
            .any(|route| route.kind.as_str() == receipt.tool)
    }

    pub(crate) fn witness_evidence_for(
        &self,
        id: &CardId,
        routes: &[WitnessRoute],
        current: &SubjectBinding,
    ) -> WitnessEvidence {
        if let Some(receipt) = self.by_card_id.get(&id.0) {
            if routes
                .iter()
                .any(|route| route.kind.as_str() == receipt.tool)
            {
                // A stale or inapplicable receipt never upgrades witness
                // coverage: report the reason as missing evidence so the card
                // keeps its urgency and the explanation names the cause.
                if let Some(reason) = inapplicable_reason(
                    &receipt.tool,
                    &receipt.strength,
                    receipt.subject.as_ref(),
                    current,
                ) {
                    return WitnessEvidence::missing_with(reason);
                }
                return receipt.evidence.clone();
            }
            return WitnessEvidence::missing_with(format!(
                "Saved `{}` receipt for this card does not match routed witness tools: {}",
                receipt.tool,
                routes
                    .iter()
                    .map(|route| route.kind.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        let Some(metadata_entries) = self.metadata_by_card_id.get(&id.0) else {
            return WitnessEvidence::missing();
        };
        let Some(metadata) = metadata_entries
            .iter()
            .find(|metadata| !imports_reach_evidence(&metadata.tool, &metadata.strength))
            .or_else(|| metadata_entries.first())
        else {
            return WitnessEvidence::missing();
        };
        if self.audit_date.as_deref().is_some_and(|audit_date| {
            metadata.expires_at.as_str() < audit_date
                && !metadata_entries.iter().any(|item| {
                    !imports_reach_evidence(&item.tool, &item.strength)
                        && item.expires_at.as_str() >= audit_date
                })
        }) {
            return WitnessEvidence::missing_with(format!(
                "Saved `{}` receipt for this card is expired; attach a current matching witness receipt",
                metadata.tool
            ));
        }
        if !imports_witness_evidence(&metadata.tool, &metadata.strength) {
            return WitnessEvidence::missing_with(format!(
                "Saved `{}` receipt for this card has `{}` strength; attach a matching saved witness or review receipt",
                metadata.tool, metadata.strength
            ));
        }
        WitnessEvidence::missing()
    }
}

/// Current-tree facts for receipt subject comparison, probed once per
/// analysis or audit.
///
/// `None` facts carry no clean-tree or revision evidence, so bound receipts
/// compare Unknown rather than inventing applicability.
#[derive(Clone, Debug)]
pub(crate) struct CurrentTreeFacts {
    pub scope: String,
    pub head_commit: Option<String>,
    pub repo_dirty: Option<bool>,
}

/// Build the current subject binding for a card from the same canonical
/// facts the `confirm` capture path records.
///
/// The expected invocation digest is re-derived by parsing the card's
/// currently-routed witness command with the shared command grammar (first
/// route carrying a command wins, the same rule `confirm` uses to select
/// the executed route). A card with no routable command, or an unparseable
/// one, yields no invocation identity and therefore never compares
/// applicable. Capture completeness, output digest, workdir, and tool
/// version are properties of a recording, not of the current tree, so the
/// consumer leaves them empty.
pub(crate) fn current_binding_for_parts(
    card_id: &str,
    family: &str,
    owner: Option<&str>,
    file: &std::path::Path,
    snippet: &str,
    routes: &[WitnessRoute],
    facts: &CurrentTreeFacts,
) -> SubjectBinding {
    SubjectBinding {
        subject_digest: SubjectBinding::digest_subject_for(
            card_id,
            family,
            owner.unwrap_or(""),
            &SubjectBinding::subject_file_display(file),
            snippet,
        ),
        invocation_digest: first_routed_command(routes)
            .and_then(|command| parse_command_line(command).ok())
            .map(|invocation| invocation.digest()),
        scope: Some(facts.scope.clone()),
        head_commit: facts.head_commit.clone(),
        repo_dirty: facts.repo_dirty,
        workdir: None,
        output_digest: None,
        captured_complete: None,
        tool_version: None,
    }
}

fn first_routed_command(routes: &[WitnessRoute]) -> Option<&str> {
    routes.iter().find_map(|route| route.command.as_deref())
}

/// Returns the stale/unknown reason when a recorded binding does not apply
/// to the current subject, or `None` when the receipt may contribute
/// evidence.
fn inapplicable_reason(
    tool: &str,
    strength: &str,
    recorded: Option<&SubjectBinding>,
    current: &SubjectBinding,
) -> Option<String> {
    let applicability = applicability_for_receipt(tool, strength, recorded, current);
    match applicability {
        SubjectApplicability::Applicable => None,
        SubjectApplicability::Stale { reason } => Some(format!(
            "Saved `{tool}` receipt is stale for the current subject: {reason}; attach a current matching receipt"
        )),
        SubjectApplicability::Unknown { reason } => Some(format!(
            "Saved `{tool}` receipt cannot be shown to apply to the current subject: {reason}; attach a current matching receipt"
        )),
    }
}

/// Whether a receipt kind carries no executable invocation identity, so the
/// consumer gates it on every applicability leg except invocation comparison.
/// Exactly the hand-authored shapes: `human-deep-review` at `reviewed`
/// strength and `external-integration-test` reach receipts. An executed
/// shape (`human-deep-review` with `ran`/`test_targeted`/`site_reached`,
/// which no import adapter produces) must still establish its invocation
/// identity through the full comparison, so it compares Unknown rather than
/// importing. One shared rule for the loader, the card builder, and the
/// audit surface so the three can never disagree on what "applicable" means.
fn skips_invocation_check(tool: &str, strength: &str) -> bool {
    (tool == "human-deep-review" && strength == "reviewed")
        || imports_reach_evidence(tool, strength)
}

/// Decide whether a receipt may contribute evidence to the current subject.
fn applicability_for_receipt(
    tool: &str,
    strength: &str,
    recorded: Option<&SubjectBinding>,
    current: &SubjectBinding,
) -> SubjectApplicability {
    if skips_invocation_check(tool, strength) {
        SubjectBinding::applicability_without_invocation(recorded, current)
    } else {
        SubjectBinding::applicability(recorded, current)
    }
}

pub(crate) fn validate_receipts(root: &Path) -> Result<usize, String> {
    let dir = root.join(".unsafe-review").join("receipts");
    if !dir.is_dir() {
        return Ok(0);
    }
    let mut count = 0;
    let mut import_keys = BTreeSet::new();
    for path in receipt_files(&dir)? {
        let receipt = parse_receipt_file(&path)?;
        if let Some(key) = receipt_import_key(&receipt)
            && !import_keys.insert(key)
        {
            return Err(format!(
                "{} imports duplicate {} receipt for card_id `{}`",
                path.display(),
                receipt_import_kind(&receipt).unwrap_or("evidence"),
                receipt.card_id
            ));
        }
        count += 1;
    }
    Ok(count)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReceiptAuditReport {
    pub schema_version: String,
    pub tool: String,
    pub mode: String,
    pub policy: String,
    pub audit_date: String,
    pub trust_boundary: String,
    pub limitations: Vec<String>,
    pub summary: ReceiptAuditSummary,
    pub receipts: Vec<ReceiptAuditEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ReceiptAuditSummary {
    pub receipts: usize,
    pub matched: usize,
    pub unmatched: usize,
    pub expired: usize,
    pub stale: usize,
    pub wrong_identity: usize,
    pub wrong_tool: usize,
    pub weaker_than_required: usize,
    pub command_hash_mismatch: usize,
    pub duplicate: usize,
    pub invalid: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReceiptAuditEntry {
    pub path: String,
    pub card_id: Option<String>,
    pub receipt_tool: Option<String>,
    pub strength: Option<String>,
    /// Structured receipt verdict when the saved receipt recorded one;
    /// "not_reproduced" is a single-run observation, not a safety claim.
    pub verdict: Option<String>,
    pub summary: Option<String>,
    pub author: Option<String>,
    pub recorded_at: Option<String>,
    pub expires_at: Option<String>,
    pub command_hash: Option<String>,
    pub limitations: Vec<String>,
    pub statuses: Vec<String>,
    pub issues: Vec<String>,
    pub matched_card: Option<ReceiptAuditCard>,
    pub matched_manual_candidate: Option<ReceiptAuditManualCandidate>,
    pub route_tools: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReceiptAuditCard {
    pub id: String,
    #[serde(rename = "class")]
    pub class_name: String,
    pub operation: String,
    pub operation_family: String,
    pub proof_path: String,
    /// Derived per-card confirmation state (see
    /// `WitnessEvidence::confirmation_state`); "not_reproduced" is a
    /// single-run observation, not a safety claim.
    pub confirmation_state: String,
    pub missing_count: usize,
    pub next_action: String,
    pub source: String,
    pub manual_candidate: bool,
    pub analyzer_discovered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReceiptAuditManualCandidate {
    pub id: String,
    pub title: String,
    pub location: String,
    pub operation: String,
    pub operation_family: String,
    pub safe_caller: String,
    pub invariant: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oracle_map: Option<ManualCandidateOracleMap>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof_mode: Option<ManualCandidateProofMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_boundary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_aperture: Option<String>,
    pub evidence: Vec<ReceiptAuditManualCandidateEvidence>,
    pub fix_options: Vec<String>,
    pub test_targets: Vec<String>,
    pub do_not_touch: Vec<String>,
    pub next_action: String,
    pub trust_boundary: String,
    pub source: String,
    pub manual_candidate: bool,
    pub analyzer_discovered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReceiptAuditManualCandidateEvidence {
    pub kind: String,
    pub path: Option<String>,
    pub summary: Option<String>,
    pub command: Option<String>,
    pub limitation: Option<String>,
}

pub(crate) fn audit_receipts(output: &AnalyzeOutput) -> Result<ReceiptAuditReport, String> {
    let audit_date = current_utc_date()?;
    audit_receipts_with_date(output, &audit_date)
}

fn audit_receipts_with_date(
    output: &AnalyzeOutput,
    audit_date: &str,
) -> Result<ReceiptAuditReport, String> {
    let cards = output
        .cards
        .iter()
        .map(|card| (card.id.0.clone(), card))
        .collect::<BTreeMap<_, _>>();
    let manual_candidates = load_manual_candidates(&output.root)?.into_iter().try_fold(
        BTreeMap::new(),
        |mut candidates, candidate| {
            if candidates.insert(candidate.id.clone(), candidate).is_some() {
                return Err("duplicate manual candidate id".to_string());
            }
            Ok(candidates)
        },
    )?;
    let records = audit_receipt_records(&output.root)?;
    let mut summary = ReceiptAuditSummary {
        receipts: records.len(),
        ..ReceiptAuditSummary::default()
    };
    let duplicate_import_keys = duplicate_receipt_import_keys(&records);
    // Current-tree facts for subject comparison, probed once per audit.
    // Fail soft to `None` outside a git work tree or when a probe fails:
    // missing facts carry no clean-tree or revision evidence, so bound
    // receipts compare Unknown instead of inventing applicability.
    let tree_facts = match crate::input::scope_git::discover_repo(&output.root) {
        Ok(facts) => CurrentTreeFacts {
            scope: output.scope.as_str().to_string(),
            head_commit: facts.head_commit,
            repo_dirty: crate::input::scope_git::worktree_dirty(&facts.toplevel),
        },
        Err(_) => CurrentTreeFacts {
            scope: output.scope.as_str().to_string(),
            head_commit: None,
            repo_dirty: None,
        },
    };
    let mut receipts = Vec::new();

    for record in records {
        let entry = audit_receipt_record(
            record,
            &cards,
            &manual_candidates,
            audit_date,
            &duplicate_import_keys,
            &tree_facts,
        );
        count_statuses(&mut summary, &entry.statuses);
        receipts.push(entry);
    }

    Ok(ReceiptAuditReport {
        schema_version: "0.1".to_string(),
        tool: "unsafe-review".to_string(),
        mode: "receipt-audit".to_string(),
        policy: "advisory".to_string(),
        audit_date: audit_date.to_string(),
        trust_boundary: AUDIT_TRUST_BOUNDARY.to_string(),
        limitations: vec![
            "audits saved receipt metadata only".to_string(),
            "does not execute Miri, cargo-careful, sanitizers, Loom, Shuttle, Kani, Crux, or external integration tests"
                .to_string(),
            "does not independently prove site reach, memory safety, UB-free status, or repo safety"
                .to_string(),
            "matched witness receipts improve witness evidence only and do not erase missing contracts, guards, or reach evidence"
                .to_string(),
            "matched external integration reach receipts improve reach evidence only and do not erase missing contracts, guards, or witness evidence"
                .to_string(),
            "manual candidate receipts attach external evidence to that manual candidate only and do not make it analyzer-discovered"
                .to_string(),
        ],
        summary,
        receipts,
    })
}

fn duplicate_receipt_import_keys(records: &[AuditReceiptRecord]) -> BTreeSet<(String, String)> {
    let mut counts = BTreeMap::<(String, String), usize>::new();
    for record in records {
        if let Some(receipt) = &record.receipt
            && let Some(key) = receipt_import_key_from_witness_receipt(receipt)
        {
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .filter_map(|(key, count)| (count > 1).then_some(key))
        .collect()
}

struct AuditReceiptRecord {
    path: PathBuf,
    receipt: Option<WitnessReceipt>,
    parse_error: Option<String>,
    validation_error: Option<String>,
}

struct ParsedReceipt {
    card_id: String,
    evidence: WitnessEvidence,
    expires_at: String,
    strength: String,
    tool: String,
    subject: Option<SubjectBinding>,
}

fn parse_receipt_file(path: &Path) -> Result<ParsedReceipt, String> {
    let text =
        fs::read_to_string(path).map_err(|err| format!("read {} failed: {err}", path.display()))?;
    let receipt: WitnessReceipt = serde_json::from_str(&text)
        .map_err(|err| format!("{} is not valid receipt JSON: {err}", path.display()))?;
    receipt
        .validate()
        .map_err(|err| format!("{} {err}", path.display()))?;
    Ok(ParsedReceipt {
        card_id: receipt.card_id.clone(),
        evidence: WitnessEvidence::present(receipt.evidence_summary())
            .with_runtime_executed(records_runtime_execution(&receipt.tool, &receipt.strength))
            .with_verdict(receipt.verdict.clone()),
        expires_at: receipt.expires_at.clone().unwrap_or_default(),
        strength: receipt.strength.clone(),
        tool: receipt.tool.clone(),
        subject: receipt.subject.clone(),
    })
}

/// A receipt records runtime execution only when a runtime witness tool
/// actually ran; human review receipts do not count as execution.
fn records_runtime_execution(tool: &str, strength: &str) -> bool {
    tool != "human-deep-review" && matches!(strength, "ran" | "test_targeted" | "site_reached")
}

fn imports_witness_evidence(tool: &str, strength: &str) -> bool {
    (tool != "external-integration-test"
        && matches!(strength, "ran" | "test_targeted" | "site_reached"))
        || (tool == "human-deep-review" && strength == "reviewed")
}

fn imports_reach_evidence(tool: &str, strength: &str) -> bool {
    tool == "external-integration-test" && strength == "site_reached"
}

fn receipt_import_key(receipt: &ParsedReceipt) -> Option<(String, String)> {
    receipt_import_kind(receipt).map(|kind| (receipt.card_id.clone(), kind.to_string()))
}

fn receipt_import_kind(receipt: &ParsedReceipt) -> Option<&'static str> {
    if imports_witness_evidence(&receipt.tool, &receipt.strength) {
        Some("witness")
    } else if imports_reach_evidence(&receipt.tool, &receipt.strength) {
        Some("reach")
    } else {
        None
    }
}

fn receipt_import_key_from_witness_receipt(receipt: &WitnessReceipt) -> Option<(String, String)> {
    receipt_import_kind_from_witness_receipt(receipt)
        .map(|kind| (receipt.card_id.clone(), kind.to_string()))
}

fn receipt_import_kind_from_witness_receipt(receipt: &WitnessReceipt) -> Option<&'static str> {
    if imports_witness_evidence(&receipt.tool, &receipt.strength) {
        Some("witness")
    } else if imports_reach_evidence(&receipt.tool, &receipt.strength) {
        Some("reach")
    } else {
        None
    }
}

fn audit_receipt_records(root: &Path) -> Result<Vec<AuditReceiptRecord>, String> {
    let dir = root.join(".unsafe-review").join("receipts");
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut records = Vec::new();
    for path in receipt_files(&dir)? {
        let text = fs::read_to_string(&path)
            .map_err(|err| format!("read {} failed: {err}", path.display()))?;
        match serde_json::from_str::<WitnessReceipt>(&text) {
            Ok(receipt) => {
                let validation_error = receipt.validate().err();
                records.push(AuditReceiptRecord {
                    path,
                    receipt: Some(receipt),
                    parse_error: None,
                    validation_error,
                });
            }
            Err(err) => records.push(AuditReceiptRecord {
                path,
                receipt: None,
                parse_error: Some(format!("not valid receipt JSON: {err}")),
                validation_error: None,
            }),
        }
    }
    Ok(records)
}

fn receipt_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries =
        fs::read_dir(dir).map_err(|err| format!("read {} failed: {err}", dir.display()))?;
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("read_dir entry failed: {err}"))?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn audit_receipt_record(
    record: AuditReceiptRecord,
    cards: &BTreeMap<String, &ReviewCard>,
    manual_candidates: &BTreeMap<String, ManualCandidate>,
    audit_date: &str,
    duplicate_import_keys: &BTreeSet<(String, String)>,
    tree_facts: &CurrentTreeFacts,
) -> ReceiptAuditEntry {
    let mut statuses = BTreeSet::new();
    let mut issues = Vec::new();
    let path = path_display(&record.path);

    if let Some(err) = record.parse_error {
        statuses.insert("invalid".to_string());
        issues.push(err);
        return ReceiptAuditEntry {
            path,
            card_id: None,
            receipt_tool: None,
            strength: None,
            verdict: None,
            summary: None,
            author: None,
            recorded_at: None,
            expires_at: None,
            command_hash: None,
            limitations: Vec::new(),
            statuses: statuses.into_iter().collect(),
            issues,
            matched_card: None,
            matched_manual_candidate: None,
            route_tools: Vec::new(),
        };
    }

    let Some(receipt) = record.receipt else {
        statuses.insert("invalid".to_string());
        issues.push("receipt could not be parsed".to_string());
        return ReceiptAuditEntry {
            path,
            card_id: None,
            receipt_tool: None,
            strength: None,
            verdict: None,
            summary: None,
            author: None,
            recorded_at: None,
            expires_at: None,
            command_hash: None,
            limitations: Vec::new(),
            statuses: statuses.into_iter().collect(),
            issues,
            matched_card: None,
            matched_manual_candidate: None,
            route_tools: Vec::new(),
        };
    };

    if receipt_import_key_from_witness_receipt(&receipt)
        .is_some_and(|key| duplicate_import_keys.contains(&key))
    {
        statuses.insert("duplicate".to_string());
        issues.push(format!(
            "more than one receipt file imports {} evidence for this card_id",
            receipt_import_kind_from_witness_receipt(&receipt).unwrap_or("the same")
        ));
    }

    if let Some(err) = record.validation_error {
        statuses.insert("invalid".to_string());
        issues.push(err.clone());
        if err.contains("card_id") {
            statuses.insert("wrong_identity".to_string());
        }
        if err.contains("unknown receipt tool") {
            statuses.insert("wrong_tool".to_string());
        }
        if err.contains("command_hash") {
            statuses.insert("command_hash_mismatch".to_string());
        }
    }

    let matched_review_card = cards.get(&receipt.card_id).copied();
    let matched_manual_candidate = matched_review_card
        .is_none()
        .then(|| manual_candidates.get(&receipt.card_id))
        .flatten();
    let route_tools = matched_review_card
        .map(route_tools)
        .unwrap_or_default()
        .into_iter()
        .collect::<Vec<_>>();

    if let Some(card) = matched_review_card {
        statuses.insert("matched".to_string());
        if !imports_reach_evidence(&receipt.tool, &receipt.strength)
            && !route_tools.iter().any(|tool| tool == &receipt.tool)
        {
            statuses.insert("wrong_tool".to_string());
            issues.push(format!(
                "receipt tool `{}` is not one of this card's routed witness tools: {}",
                receipt.tool,
                route_tools.join(", ")
            ));
        }
        if is_weaker_than_required(&receipt, card) {
            statuses.insert("weaker_than_required".to_string());
            issues.push(format!(
                "receipt strength `{}` is weaker than the minimum importable strength for a required witness route",
                receipt.strength
            ));
        }
        // Subject applicability gates imports exactly as the card builder
        // gates them: stale or unknown receipts stay visible with the reason
        // but never count as current evidence.
        let current = current_binding_for_parts(
            &card.id.0,
            card.operation.family.as_str(),
            card.site.owner.as_deref(),
            &card.site.location.file,
            &card.site.snippet,
            &card.routes,
            tree_facts,
        );
        match applicability_for_receipt(
            &receipt.tool,
            &receipt.strength,
            receipt.subject.as_ref(),
            &current,
        ) {
            SubjectApplicability::Applicable => {}
            SubjectApplicability::Stale { reason } => {
                statuses.insert("stale".to_string());
                issues.push(format!(
                    "receipt is stale for the current subject: {reason}"
                ));
            }
            SubjectApplicability::Unknown { reason } => {
                statuses.insert("unknown_subject".to_string());
                issues.push(format!(
                    "receipt cannot be shown to apply to the current subject: {reason}"
                ));
            }
        }
    } else if let Some(_candidate) = matched_manual_candidate {
        statuses.insert("manual_candidate".to_string());
        statuses.insert("matched".to_string());
    } else if matches!(
        WitnessReceipt::card_id_kind(&receipt.card_id),
        Some(ReceiptCardIdKind::AnalyzerReviewCard)
    ) {
        statuses.insert("unmatched".to_string());
        statuses.insert("stale".to_string());
        issues.push("receipt card_id is not present in the current ReviewCard set".to_string());
    } else if matches!(
        WitnessReceipt::card_id_kind(&receipt.card_id),
        Some(ReceiptCardIdKind::ManualCandidate)
    ) {
        statuses.insert("unmatched".to_string());
        statuses.insert("stale".to_string());
        issues
            .push("receipt card_id is not present in the current manual candidate set".to_string());
    } else {
        statuses.insert("wrong_identity".to_string());
        issues.push("receipt card_id is not an exact counted ReviewCard identity or a path-safe manual candidate id".to_string());
    }

    if let Some(expires_at) = receipt.expires_at.as_deref()
        && expires_at < audit_date
    {
        statuses.insert("expired".to_string());
        issues.push(format!(
            "receipt expired on {expires_at}; audit date is {audit_date}"
        ));
    }

    let applicable = !statuses.contains("stale") && !statuses.contains("unknown_subject");
    if receipt_imports_current_witness_evidence(&receipt, &statuses, &route_tools, applicable) {
        statuses.insert("imports_witness_evidence".to_string());
    }
    if receipt_imports_current_reach_evidence(&receipt, &statuses, applicable) {
        statuses.insert("imports_reach_evidence".to_string());
    }

    ReceiptAuditEntry {
        path,
        card_id: Some(receipt.card_id),
        receipt_tool: Some(receipt.tool),
        strength: Some(receipt.strength),
        verdict: receipt.verdict,
        summary: receipt.summary,
        author: receipt.author,
        recorded_at: receipt.recorded_at,
        expires_at: receipt.expires_at,
        command_hash: receipt.command_hash,
        limitations: receipt.limitations.unwrap_or_default(),
        statuses: statuses.into_iter().collect(),
        issues,
        matched_card: matched_review_card.map(receipt_audit_card_from_review_card),
        matched_manual_candidate: matched_manual_candidate
            .map(receipt_audit_manual_candidate_from_manual_candidate),
        route_tools,
    }
}

fn receipt_imports_current_witness_evidence(
    receipt: &WitnessReceipt,
    statuses: &BTreeSet<String>,
    route_tools: &[String],
    applicable: bool,
) -> bool {
    applicable
        && statuses.contains("matched")
        && !statuses.contains("manual_candidate")
        && !statuses.contains("invalid")
        && !statuses.contains("expired")
        && !statuses.contains("duplicate")
        && route_tools.iter().any(|tool| tool == &receipt.tool)
        && imports_witness_evidence(&receipt.tool, &receipt.strength)
}

fn receipt_imports_current_reach_evidence(
    receipt: &WitnessReceipt,
    statuses: &BTreeSet<String>,
    applicable: bool,
) -> bool {
    applicable
        && statuses.contains("matched")
        && !statuses.contains("manual_candidate")
        && !statuses.contains("invalid")
        && !statuses.contains("expired")
        && !statuses.contains("duplicate")
        && imports_reach_evidence(&receipt.tool, &receipt.strength)
}

fn receipt_audit_card_from_review_card(card: &ReviewCard) -> ReceiptAuditCard {
    ReceiptAuditCard {
        id: card.id.0.clone(),
        class_name: card.class.as_str().to_string(),
        operation: card.operation.expression.clone(),
        operation_family: card.operation.family.as_str().to_string(),
        proof_path: card.proof_path.as_str().to_string(),
        confirmation_state: card.witness.confirmation_state().to_string(),
        missing_count: card.missing.len(),
        next_action: card.next_action.summary.clone(),
        source: "analyzer".to_string(),
        manual_candidate: false,
        analyzer_discovered: true,
    }
}

fn receipt_audit_manual_candidate_from_manual_candidate(
    candidate: &ManualCandidate,
) -> ReceiptAuditManualCandidate {
    ReceiptAuditManualCandidate {
        id: candidate.id.clone(),
        title: candidate.title.clone(),
        location: format!(
            "{}:{}",
            candidate.location.file.display(),
            candidate.location.line
        ),
        operation: candidate.unsafe_operation.clone(),
        operation_family: candidate.operation_family.clone(),
        safe_caller: candidate.safe_caller.clone(),
        invariant: candidate.invariant.clone(),
        oracle_map: candidate.oracle_map.clone(),
        proof_mode: candidate.proof_mode.clone(),
        fix_boundary: candidate.fix_boundary.clone(),
        pr_aperture: candidate.pr_aperture.clone(),
        evidence: candidate
            .evidence
            .iter()
            .map(|evidence| ReceiptAuditManualCandidateEvidence {
                kind: evidence.kind.clone(),
                path: evidence
                    .path
                    .as_ref()
                    .map(|path| path.display().to_string()),
                summary: evidence.summary.clone(),
                command: evidence.command.clone(),
                limitation: evidence.limitation.clone(),
            })
            .collect(),
        fix_options: candidate.fix_options.clone(),
        test_targets: candidate.test_targets.clone(),
        do_not_touch: candidate.do_not_touch.clone(),
        next_action:
            "Review the manual candidate and preserve receipts as external evidence for this manual ID"
                .to_string(),
        trust_boundary: candidate.trust_boundary.clone(),
        source: "manual".to_string(),
        manual_candidate: true,
        analyzer_discovered: false,
    }
}

fn route_tools(card: &ReviewCard) -> BTreeSet<String> {
    card.routes
        .iter()
        .map(|route| route.kind.as_str().to_string())
        .collect()
}

fn is_weaker_than_required(receipt: &WitnessReceipt, card: &ReviewCard) -> bool {
    if !card.routes.iter().any(|route| route.required)
        && !card.missing.iter().any(|missing| missing.kind == "witness")
    {
        return false;
    }
    strength_rank(&receipt.strength).is_some_and(|rank| rank < strength_rank("ran").unwrap_or(1))
}

fn strength_rank(value: &str) -> Option<u8> {
    match value {
        "configured" => Some(0),
        "ran" => Some(1),
        "reviewed" => Some(1),
        "test_targeted" => Some(2),
        "site_reached" => Some(3),
        _ => None,
    }
}

fn count_statuses(summary: &mut ReceiptAuditSummary, statuses: &[String]) {
    for status in statuses {
        match status.as_str() {
            "matched" => summary.matched += 1,
            "unmatched" => summary.unmatched += 1,
            "expired" => summary.expired += 1,
            "stale" => summary.stale += 1,
            "wrong_identity" => summary.wrong_identity += 1,
            "wrong_tool" => summary.wrong_tool += 1,
            "weaker_than_required" => summary.weaker_than_required += 1,
            "command_hash_mismatch" => summary.command_hash_mismatch += 1,
            "duplicate" => summary.duplicate += 1,
            "invalid" => summary.invalid += 1,
            _ => {}
        }
    }
}

fn current_utc_date() -> Result<String, String> {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| format!("system clock before UNIX_EPOCH: {err}"))?
        .as_secs()
        / 86_400;
    let (year, month, day) = civil_from_days(days as i64);
    Ok(format!("{year:04}-{month:02}-{day:02}"))
}

fn civil_from_days(days_since_epoch: i64) -> (i32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(month <= 2);
    (year as i32, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::pipeline;
    use crate::api::{AnalysisMode, AnalyzeInput, DiffSource, PolicyMode, Scope};
    use crate::domain::WitnessKind;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn receipt_index_loads_exact_card_receipts() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-receipt-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        let command = "cargo +nightly miri test read_header";
        let mut recorded = bound_subject();
        recorded.invocation_digest = Some(parse_command_line(command)?.digest());
        write_bound_receipt(
            &receipts,
            "miri.json",
            card_id,
            BoundReceiptFixture {
                tool: "miri",
                strength: "ran",
                expires_at: "2099-12-31",
                command,
                subject: Some(&recorded),
                verdict: None,
            },
        )?;

        let index = ReceiptIndex::load(&root)?;
        assert!(index.contains(&CardId(card_id.to_string())));
        assert!(index.needs_tree_facts());

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_with_command(WitnessKind::Miri, command),
            &current_for_command(command)?,
        );
        assert!(evidence.present);
        assert!(evidence.summary.contains("miri"));
        assert!(evidence.summary.contains("core/fixtures"));
        assert!(evidence.summary.contains("fixture only"));
        assert!(evidence.runtime_executed);
        Ok(())
    }

    #[test]
    fn receipt_index_treats_unbound_legacy_receipts_as_unknown() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-legacy-receipt-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        let command = "cargo +nightly miri test read_header";
        write_receipt(&receipts, "miri.json", card_id, "miri", "ran", "2099-12-31")?;

        let index = ReceiptIndex::load(&root)?;
        assert!(index.contains(&CardId(card_id.to_string())));
        assert!(!index.needs_tree_facts());

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        // A legacy receipt with no subject binding stays readable in audit
        // but never imports as current evidence, even when every other leg
        // would match.
        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_with_command(WitnessKind::Miri, command),
            &current_for_command(command)?,
        );
        assert!(!evidence.present);
        assert!(
            evidence.summary.contains("unbound legacy receipt"),
            "unexpected summary: {}",
            evidence.summary
        );
        Ok(())
    }

    #[test]
    fn receipt_index_carries_receipt_verdict_into_witness_evidence() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-verdict-receipt-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        let command = "cargo +nightly miri test read_header";
        let mut recorded = bound_subject();
        recorded.invocation_digest = Some(parse_command_line(command)?.digest());
        write_bound_receipt(
            &receipts,
            "miri.json",
            card_id,
            BoundReceiptFixture {
                tool: "miri",
                strength: "ran",
                expires_at: "2026-08-18",
                command,
                subject: Some(&recorded),
                verdict: Some("not_reproduced"),
            },
        )?;

        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_with_command(WitnessKind::Miri, command),
            &current_for_command(command)?,
        );
        assert!(evidence.present);
        assert!(evidence.runtime_executed);
        assert_eq!(evidence.verdict.as_deref(), Some("not_reproduced"));
        assert_eq!(evidence.confirmation_state(), "not_reproduced");
        Ok(())
    }

    #[test]
    fn receipt_index_rejects_unknown_receipt_verdict() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-bad-verdict-receipt")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        fs::write(
            receipts.join("bad.json"),
            r#"{
  "schema_version": "0.1",
  "card_id": "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
  "tool": "miri",
  "strength": "ran",
  "author": "core/fixtures",
  "recorded_at": "2025-12-18T00:00:00Z",
  "expires_at": "2026-08-18",
  "verdict": "proved-safe"
}"#,
        )
        .map_err(|err| format!("write receipt failed: {err}"))?;

        let result = ReceiptIndex::load(&root);

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert!(
            result
                .err()
                .unwrap_or_default()
                .contains("unknown receipt verdict")
        );
        Ok(())
    }

    #[test]
    fn records_runtime_execution_requires_an_executed_runtime_tool() {
        assert!(records_runtime_execution("miri", "ran"));
        assert!(records_runtime_execution("asan", "test_targeted"));
        assert!(records_runtime_execution("cargo-careful", "site_reached"));
        assert!(!records_runtime_execution("miri", "configured"));
        assert!(!records_runtime_execution("human-deep-review", "reviewed"));
        assert!(!records_runtime_execution("human-deep-review", "ran"));
    }

    #[test]
    fn receipt_index_skips_expired_receipts_for_witness_evidence() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-expired-receipt-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        write_receipt(
            &receipts,
            "expired.json",
            card_id,
            "miri",
            "ran",
            "2026-05-17",
        )?;

        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;
        assert!(index.contains(&CardId(card_id.to_string())));
        assert!(!index.needs_tree_facts());
        let validated = validate_receipts(&root)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(validated, 1);
        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_for(WitnessKind::Miri),
            &current_subject(),
        );
        assert!(!evidence.present);
        assert!(evidence.summary.contains("expired"));
        Ok(())
    }

    #[test]
    fn receipt_index_skips_configured_receipts_for_witness_evidence() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-configured-receipt-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        write_receipt(
            &receipts,
            "configured.json",
            card_id,
            "miri",
            "configured",
            "2026-08-18",
        )?;

        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;
        let validated = validate_receipts(&root)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(validated, 1);
        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_for(WitnessKind::Miri),
            &current_subject(),
        );
        assert!(!evidence.present);
        assert!(evidence.summary.contains("configured"));
        Ok(())
    }

    #[test]
    fn receipt_index_skips_unrouted_tools_for_witness_evidence() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-unrouted-receipt-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        write_receipt(&receipts, "loom.json", card_id, "loom", "ran", "2026-08-18")?;

        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;
        let validated = validate_receipts(&root)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(validated, 1);
        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_for(WitnessKind::Miri),
            &current_subject(),
        );
        assert!(!evidence.present);
        assert!(
            evidence
                .summary
                .contains("does not match routed witness tools")
        );
        assert!(evidence.summary.contains("loom"));
        Ok(())
    }

    #[test]
    fn receipt_index_imports_external_integration_reach_evidence_only() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-external-reach-receipt")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        let mut recorded = bound_subject();
        recorded.invocation_digest = None;
        write_bound_receipt(
            &receipts,
            "external-reach.json",
            card_id,
            BoundReceiptFixture {
                tool: "external-integration-test",
                strength: "site_reached",
                expires_at: "2026-08-18",
                command: "bun test test/js/sab-copy-to-unshared.test.ts",
                subject: Some(&recorded),
                verdict: None,
            },
        )?;

        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;
        assert!(index.contains(&CardId(card_id.to_string())));
        assert!(index.needs_tree_facts());
        let validated = validate_receipts(&root)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(validated, 1);
        // Reach receipts attest site reach through an external harness, so
        // no invocation identity is compared; every other leg still gates.
        let mut current = current_subject();
        current.invocation_digest = None;
        let reach = index.reach_evidence_for(
            &CardId(card_id.to_string()),
            ReachEvidence {
                state: "unreached".to_string(),
                summary: "No static test mention of owner `read` was found".to_string(),
            },
            &current,
        );
        assert_eq!(reach.state, "external_reached");
        assert!(reach.summary.contains("external-integration-test"));
        assert!(reach.summary.contains("site_reached"));

        let witness = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_for(WitnessKind::Miri),
            &current,
        );
        assert!(!witness.present);
        assert!(witness.summary.contains("external-integration-test"));
        Ok(())
    }

    #[test]
    fn receipt_index_allows_witness_and_reach_receipts_for_same_card() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-witness-and-reach-receipts")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        let command = "cargo +nightly miri test read_header";
        let mut miri_recorded = bound_subject();
        miri_recorded.invocation_digest = Some(parse_command_line(command)?.digest());
        write_bound_receipt(
            &receipts,
            "miri.json",
            card_id,
            BoundReceiptFixture {
                tool: "miri",
                strength: "ran",
                expires_at: "2026-08-18",
                command,
                subject: Some(&miri_recorded),
                verdict: None,
            },
        )?;
        let mut reach_recorded = bound_subject();
        reach_recorded.invocation_digest = None;
        write_bound_receipt(
            &receipts,
            "external-reach.json",
            card_id,
            BoundReceiptFixture {
                tool: "external-integration-test",
                strength: "site_reached",
                expires_at: "2026-08-18",
                command: "bun test test/js/sab-copy-to-unshared.test.ts",
                subject: Some(&reach_recorded),
                verdict: None,
            },
        )?;

        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;
        let validated = validate_receipts(&root)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(validated, 2);
        let mut witness_current = current_subject();
        witness_current.invocation_digest = Some(parse_command_line(command)?.digest());
        let witness = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_with_command(WitnessKind::Miri, command),
            &witness_current,
        );
        assert!(witness.present);
        assert!(witness.summary.contains("miri"));
        let mut reach_current = current_subject();
        reach_current.invocation_digest = None;
        let reach = index.reach_evidence_for(
            &CardId(card_id.to_string()),
            ReachEvidence {
                state: "unreached".to_string(),
                summary: "No static test mention of owner `read` was found".to_string(),
            },
            &reach_current,
        );
        assert_eq!(reach.state, "external_reached");
        Ok(())
    }

    #[test]
    fn receipt_index_rejects_unknown_strength() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-bad-receipt")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        fs::write(
            receipts.join("bad.json"),
            r#"{
  "schema_version": "0.1",
  "card_id": "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
  "tool": "miri",
  "strength": "proved"
}"#,
        )
        .map_err(|err| format!("write receipt failed: {err}"))?;

        let result = ReceiptIndex::load(&root);

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert!(
            result
                .err()
                .unwrap_or_default()
                .contains("unknown receipt strength")
        );
        Ok(())
    }

    #[test]
    fn receipt_index_rejects_unknown_tool() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-bad-tool-receipt")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        fs::write(
            receipts.join("bad.json"),
            r#"{
  "schema_version": "0.1",
  "card_id": "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
  "tool": "proof-bot",
  "strength": "ran",
  "author": "core/fixtures",
  "recorded_at": "2025-12-18T00:00:00Z",
  "expires_at": "2026-08-18"
}"#,
        )
        .map_err(|err| format!("write receipt failed: {err}"))?;

        let result = ReceiptIndex::load(&root);

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert!(
            result
                .err()
                .unwrap_or_default()
                .contains("unknown receipt tool")
        );
        Ok(())
    }

    #[test]
    fn receipt_index_rejects_uncounted_card_identity() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-uncounted-receipt")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        fs::write(
            receipts.join("bad.json"),
            r#"{
  "schema_version": "0.1",
  "card_id": "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment",
  "tool": "miri",
  "strength": "ran"
}"#,
        )
        .map_err(|err| format!("write receipt failed: {err}"))?;

        let result = ReceiptIndex::load(&root);

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert!(
            result
                .err()
                .unwrap_or_default()
                .contains("exact counted UR-* identity")
        );
        Ok(())
    }

    #[test]
    fn receipt_index_rejects_missing_author() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-missing-author-receipt")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        fs::write(
            receipts.join("bad.json"),
            r#"{
  "schema_version": "0.1",
  "card_id": "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
  "tool": "miri",
  "strength": "ran",
  "recorded_at": "2026-05-18T00:00:00Z",
  "expires_at": "2026-08-18"
}"#,
        )
        .map_err(|err| format!("write receipt failed: {err}"))?;

        let result = ReceiptIndex::load(&root);

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert!(
            result
                .err()
                .unwrap_or_default()
                .contains("`author` is required")
        );
        Ok(())
    }

    #[test]
    fn receipt_index_rejects_invalid_recorded_at_timestamp() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-invalid-recorded-at-receipt")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        fs::write(
            receipts.join("bad.json"),
            r#"{
  "schema_version": "0.1",
  "card_id": "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
  "tool": "miri",
  "strength": "ran",
  "author": "core/fixtures",
  "recorded_at": "2026-05-18",
  "expires_at": "2026-08-18"
}"#,
        )
        .map_err(|err| format!("write receipt failed: {err}"))?;

        let result = ReceiptIndex::load(&root);

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert!(
            result
                .err()
                .unwrap_or_default()
                .contains("UTC timestamp format")
        );
        Ok(())
    }

    #[test]
    fn receipt_index_rejects_expiry_before_recorded_date() -> Result<(), String> {
        let root = unique_temp_dir("unsafe-review-expired-receipt")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        fs::write(
            receipts.join("bad.json"),
            r#"{
  "schema_version": "0.1",
  "card_id": "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
  "tool": "miri",
  "strength": "ran",
  "author": "core/fixtures",
  "recorded_at": "2026-05-18T00:00:00Z",
  "expires_at": "2026-05-17"
}"#,
        )
        .map_err(|err| format!("write receipt failed: {err}"))?;

        let result = ReceiptIndex::load(&root);

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert!(
            result
                .err()
                .unwrap_or_default()
                .contains("on or after the `recorded_at` date")
        );
        Ok(())
    }

    #[test]
    fn receipt_audit_reports_match_and_problem_statuses() -> Result<(), String> {
        let root = copy_fixture_to_temp(
            "raw_pointer_alignment",
            "unsafe-review-receipt-audit-problems",
        )?;
        let output = analyze_fixture_root(&root)?;
        let card_id = output
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?
            .id
            .0
            .clone();
        let receipt_dir = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipt_dir)
            .map_err(|err| format!("create receipt dir failed: {err}"))?;
        write_receipt(
            &receipt_dir,
            "matched.json",
            &card_id,
            "miri",
            "ran",
            "2026-08-18",
        )?;
        write_receipt(
            &receipt_dir,
            "wrong-tool.json",
            &card_id,
            "loom",
            "ran",
            "2026-08-18",
        )?;
        write_receipt(
            &receipt_dir,
            "weak.json",
            &card_id,
            "miri",
            "configured",
            "2026-08-18",
        )?;
        write_receipt(
            &receipt_dir,
            "expired.json",
            &card_id,
            "miri",
            "ran",
            "2026-05-17",
        )?;
        write_receipt(
            &receipt_dir,
            "stale.json",
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1",
            "miri",
            "ran",
            "2026-08-18",
        )?;
        write_receipt(
            &receipt_dir,
            "wrong-identity.json",
            "UR-not-counted",
            "miri",
            "ran",
            "2026-08-18",
        )?;
        write_receipt(
            &receipt_dir,
            "duplicate.json",
            &card_id,
            "miri",
            "ran",
            "2026-08-18",
        )?;

        let report = audit_receipts_with_date(&output, "2026-05-18")?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(report.summary.receipts, 7);
        assert_eq!(report.summary.matched, 5);
        assert_eq!(report.summary.unmatched, 1);
        // Only the card-less stale.json counts as stale: the matched
        // receipts carry no subject binding, so they compare
        // unknown_subject rather than importing.
        assert_eq!(report.summary.stale, 1);
        assert_eq!(report.summary.expired, 1);
        assert_eq!(report.summary.wrong_identity, 1);
        assert_eq!(report.summary.wrong_tool, 1);
        assert_eq!(report.summary.weaker_than_required, 1);
        assert_eq!(report.summary.command_hash_mismatch, 0);
        assert_eq!(report.summary.duplicate, 4);
        assert_eq!(report.summary.invalid, 1);
        assert_eq!(report.limitations.len(), 6);
        assert!(
            report
                .limitations
                .iter()
                .any(|limitation| limitation.contains("does not execute Miri"))
        );
        assert!(
            report
                .limitations
                .iter()
                .any(|limitation| limitation.contains("improve witness evidence only"))
        );
        assert!(
            report
                .limitations
                .iter()
                .any(|limitation| limitation.contains("improve reach evidence only"))
        );
        assert!(report.trust_boundary.contains("does not execute witnesses"));
        let matched_entry = report
            .receipts
            .iter()
            .find(|entry| entry.path.ends_with("matched.json"))
            .ok_or_else(|| "matched receipt entry missing".to_string())?;
        let matched_card = matched_entry
            .matched_card
            .as_ref()
            .ok_or_else(|| "matched receipt should include card context".to_string())?;
        assert_eq!(
            matched_card.operation,
            "unsafe { ptr.cast::<Header>().read() }"
        );
        assert_eq!(matched_card.operation_family, "raw_pointer_read");
        assert_eq!(matched_card.confirmation_state, "pending");
        assert_eq!(matched_card.missing_count, 2);
        assert!(matched_card.next_action.contains("Add or expose"));
        let expected_command_hash = WitnessReceipt::command_hash("cargo test");
        assert_eq!(
            matched_entry.command_hash.as_deref(),
            Some(expected_command_hash.as_str())
        );
        assert!(
            !matched_entry
                .statuses
                .iter()
                .any(|status| status == "imports_witness_evidence")
        );
        // The unbound matched receipt is visible but explicitly not
        // applicable: it must surface unknown_subject with the reason.
        assert!(
            matched_entry
                .statuses
                .iter()
                .any(|status| status == "unknown_subject")
        );
        assert!(
            matched_entry
                .issues
                .iter()
                .any(|issue| issue.contains("unbound legacy receipt"))
        );
        assert_eq!(
            matched_entry.recorded_at.as_deref(),
            Some("2025-12-18T00:00:00Z")
        );
        assert_eq!(matched_entry.summary.as_deref(), Some("focused witness"));
        assert_eq!(matched_entry.author.as_deref(), Some("core/fixtures"));
        assert_eq!(matched_entry.limitations, vec!["fixture only"]);
        let duplicate_entries = report
            .receipts
            .iter()
            .filter(|entry| entry.statuses.iter().any(|status| status == "duplicate"))
            .count();
        assert_eq!(duplicate_entries, 4);
        Ok(())
    }

    #[test]
    fn receipt_audit_marks_only_importable_current_witness_receipts() -> Result<(), String> {
        let (importable_root, importable_output, importable_card_id) = bound_audit_setup(
            "raw_pointer_alignment",
            "unsafe-review-receipt-audit-importable",
            "miri",
            "ran",
            None,
        )?;

        let importable_report = audit_receipts_with_date(&importable_output, "2026-05-18")?;
        let importable_entry = importable_report
            .receipts
            .first()
            .ok_or_else(|| "importable receipt entry missing".to_string())?;
        assert!(
            importable_entry
                .statuses
                .iter()
                .any(|status| status == "imports_witness_evidence")
        );
        assert_eq!(
            importable_entry
                .matched_card
                .as_ref()
                .map(|card| card.id.as_str()),
            Some(importable_card_id.as_str())
        );

        let configured_root = copy_fixture_to_temp(
            "raw_pointer_alignment",
            "unsafe-review-receipt-audit-configured",
        )?;
        let configured_output = analyze_fixture_root(&configured_root)?;
        let configured_card_id = configured_output
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?
            .id
            .0
            .clone();
        let configured_dir = configured_root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&configured_dir)
            .map_err(|err| format!("create receipt dir failed: {err}"))?;
        write_receipt(
            &configured_dir,
            "miri-configured.json",
            &configured_card_id,
            "miri",
            "configured",
            "2026-08-18",
        )?;

        let configured_report = audit_receipts_with_date(&configured_output, "2026-05-18")?;
        let configured_entry = configured_report
            .receipts
            .first()
            .ok_or_else(|| "configured receipt entry missing".to_string())?;
        assert!(
            configured_entry
                .statuses
                .iter()
                .any(|status| status == "matched")
        );
        assert!(
            configured_entry
                .statuses
                .iter()
                .any(|status| status == "weaker_than_required")
        );
        assert!(
            !configured_entry
                .statuses
                .iter()
                .any(|status| status == "imports_witness_evidence")
        );

        let wrong_tool_root = copy_fixture_to_temp(
            "raw_pointer_alignment",
            "unsafe-review-receipt-audit-wrong-tool-importability",
        )?;
        let wrong_tool_output = analyze_fixture_root(&wrong_tool_root)?;
        let wrong_tool_card_id = wrong_tool_output
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?
            .id
            .0
            .clone();
        let wrong_tool_dir = wrong_tool_root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&wrong_tool_dir)
            .map_err(|err| format!("create receipt dir failed: {err}"))?;
        write_receipt(
            &wrong_tool_dir,
            "loom-ran.json",
            &wrong_tool_card_id,
            "loom",
            "ran",
            "2026-08-18",
        )?;

        let wrong_tool_report = audit_receipts_with_date(&wrong_tool_output, "2026-05-18")?;
        let wrong_tool_entry = wrong_tool_report
            .receipts
            .first()
            .ok_or_else(|| "wrong-tool receipt entry missing".to_string())?;
        assert!(
            wrong_tool_entry
                .statuses
                .iter()
                .any(|status| status == "matched")
        );
        assert!(
            wrong_tool_entry
                .statuses
                .iter()
                .any(|status| status == "wrong_tool")
        );
        assert!(
            !wrong_tool_entry
                .statuses
                .iter()
                .any(|status| status == "imports_witness_evidence")
        );

        fs::remove_dir_all(&importable_root)
            .map_err(|err| format!("remove importable temp root failed: {err}"))?;
        fs::remove_dir_all(&configured_root)
            .map_err(|err| format!("remove configured temp root failed: {err}"))?;
        fs::remove_dir_all(&wrong_tool_root)
            .map_err(|err| format!("remove wrong-tool temp root failed: {err}"))?;
        Ok(())
    }

    #[test]
    fn receipt_audit_marks_external_integration_reach_receipts() -> Result<(), String> {
        let (root, output, card_id) = bound_audit_setup(
            "ffi_missing_boundary_contract",
            "unsafe-review-receipt-audit-external-reach",
            "external-integration-test",
            "site_reached",
            None,
        )?;

        let report = audit_receipts_with_date(&output, "2026-05-18")?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(report.summary.receipts, 1);
        assert_eq!(report.summary.matched, 1);
        assert_eq!(report.summary.wrong_tool, 0);
        let entry = report
            .receipts
            .first()
            .ok_or_else(|| "external reach receipt entry missing".to_string())?;
        assert!(entry.statuses.iter().any(|status| status == "matched"));
        assert!(
            entry
                .statuses
                .iter()
                .any(|status| status == "imports_reach_evidence")
        );
        assert!(
            !entry
                .statuses
                .iter()
                .any(|status| status == "imports_witness_evidence")
        );
        assert!(!entry.statuses.iter().any(|status| status == "wrong_tool"));
        assert!(
            !entry
                .statuses
                .iter()
                .any(|status| status == "unknown_subject")
        );
        assert_eq!(
            entry.receipt_tool.as_deref(),
            Some("external-integration-test")
        );
        assert_eq!(
            entry.matched_card.as_ref().map(|card| card.id.as_str()),
            Some(card_id.as_str())
        );
        Ok(())
    }

    #[test]
    fn receipt_audit_matches_manual_candidate_receipts_preserving_manual_marker()
    -> Result<(), String> {
        let root = copy_fixture_to_temp(
            "raw_pointer_alignment",
            "unsafe-review-receipt-audit-manual-candidate",
        )?;
        let candidate_dir = root.join(".unsafe-review").join("candidates");
        fs::create_dir_all(&candidate_dir)
            .map_err(|err| format!("create candidate dir failed: {err}"))?;
        fs::write(
            candidate_dir.join("R4R2-S001.json"),
            manual_candidate_json(),
        )
        .map_err(|err| format!("write manual candidate failed: {err}"))?;
        let receipt_dir = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipt_dir)
            .map_err(|err| format!("create receipt dir failed: {err}"))?;
        write_receipt(
            &receipt_dir,
            "manual-candidate.json",
            "R4R2-S001",
            "human-deep-review",
            "test_targeted",
            "2026-08-18",
        )?;
        let output = analyze_fixture_root(&root)?;

        let report = audit_receipts_with_date(&output, "2026-05-18")?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(report.summary.receipts, 1);
        assert_eq!(report.summary.matched, 1);
        assert_eq!(report.summary.unmatched, 0);
        assert_eq!(report.summary.wrong_identity, 0);
        assert_eq!(report.summary.invalid, 0);
        let entry = report
            .receipts
            .first()
            .ok_or_else(|| "manual candidate receipt entry missing".to_string())?;
        assert!(entry.statuses.iter().any(|status| status == "matched"));
        assert!(
            entry
                .statuses
                .iter()
                .any(|status| status == "manual_candidate")
        );
        assert!(
            !entry
                .statuses
                .iter()
                .any(|status| status == "imports_witness_evidence")
        );
        assert!(entry.route_tools.is_empty());
        assert!(entry.matched_card.is_none());
        let matched = entry.matched_manual_candidate.as_ref().ok_or_else(|| {
            "manual candidate receipt should include candidate context".to_string()
        })?;
        assert_eq!(matched.id, "R4R2-S001");
        assert_eq!(matched.source, "manual");
        assert!(matched.manual_candidate);
        assert!(!matched.analyzer_discovered);
        assert_eq!(
            matched.title,
            "TextDecoder SharedArrayBuffer decode creates &[u8] over shared bytes"
        );
        assert_eq!(matched.location, "src/runtime/webcore/TextDecoder.rs:237");
        assert_eq!(matched.operation_family, "raw_pointer_read");
        assert_eq!(matched.operation, "core::slice::from_raw_parts");
        assert_eq!(
            matched.safe_caller,
            "new TextDecoder().decode(new Uint8Array(new SharedArrayBuffer(...)))"
        );
        assert_eq!(
            matched.invariant,
            "&[u8] memory must not be concurrently mutated"
        );
        assert_eq!(
            matched.proof_mode.as_ref().map(|mode| mode.kind.as_str()),
            Some("mutation-plus-miri")
        );
        assert_eq!(
            matched.fix_boundary.as_deref(),
            Some("Snapshot shared/growable/resizable bytes before Rust receives &[u8]")
        );
        assert!(
            matched
                .pr_aperture
                .as_deref()
                .unwrap_or("")
                .contains("do not patch S3")
        );
        assert_eq!(matched.evidence.len(), 1);
        assert_eq!(
            matched.evidence[0].command.as_deref(),
            Some("bun test test/js/webcore/textdecoder-sharedarraybuffer.test.ts")
        );
        assert!(
            matched.evidence[0]
                .limitation
                .as_deref()
                .unwrap_or("")
                .contains("not memory-safety proof")
        );
        assert!(
            matched.fix_options[0].contains("Copy SharedArrayBuffer-backed bytes"),
            "{:?}",
            matched.fix_options
        );
        assert_eq!(
            matched.test_targets[0],
            "test/js/webcore/textdecoder-sharedarraybuffer.test.ts"
        );
        assert!(
            matched.do_not_touch[0].contains("unrelated TextDecoder"),
            "{:?}",
            matched.do_not_touch
        );
        assert!(
            matched
                .next_action
                .contains("external evidence for this manual ID")
        );
        Ok(())
    }

    #[test]
    fn receipt_audit_does_not_require_valid_receipts_for_card_scan() -> Result<(), String> {
        let root = copy_fixture_to_temp(
            "raw_pointer_alignment",
            "unsafe-review-receipt-audit-invalid",
        )?;
        let receipt_dir = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipt_dir)
            .map_err(|err| format!("create receipt dir failed: {err}"))?;
        fs::write(
            receipt_dir.join("invalid.json"),
            r#"{"schema_version":"0.1","card_id":"UR-not-counted","tool":"proof-bot","strength":"ran"}"#,
        )
        .map_err(|err| format!("write invalid receipt failed: {err}"))?;

        let output = pipeline::analyze_without_receipts(analyze_input(&root))?;
        let report = audit_receipts_with_date(&output, "2026-05-18")?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(report.summary.invalid, 1);
        assert_eq!(report.summary.wrong_identity, 1);
        assert_eq!(report.summary.wrong_tool, 1);
        assert_eq!(report.summary.receipts, 1);
        Ok(())
    }

    #[test]
    fn receipt_audit_reports_command_hash_mismatch_without_losing_card_context()
    -> Result<(), String> {
        let root = copy_fixture_to_temp(
            "raw_pointer_alignment",
            "unsafe-review-receipt-audit-command-hash-mismatch",
        )?;
        let output = analyze_fixture_root(&root)?;
        let card_id = output
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?
            .id
            .0
            .clone();
        let receipt_dir = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipt_dir)
            .map_err(|err| format!("create receipt dir failed: {err}"))?;
        fs::write(
            receipt_dir.join("bad-command-hash.json"),
            format!(
                r#"{{
  "schema_version": "0.1",
  "card_id": "{card_id}",
  "tool": "miri",
  "strength": "ran",
  "author": "core/fixtures",
  "recorded_at": "2025-12-18T00:00:00Z",
  "expires_at": "2026-08-18",
  "summary": "focused witness",
  "command": "cargo test",
  "command_hash": "0000000000000000",
  "limitations": ["fixture only"]
}}"#
            ),
        )
        .map_err(|err| format!("write receipt failed: {err}"))?;

        let report = audit_receipts_with_date(&output, "2026-05-18")?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        assert_eq!(report.summary.receipts, 1);
        assert_eq!(report.summary.matched, 1);
        assert_eq!(report.summary.command_hash_mismatch, 1);
        assert_eq!(report.summary.invalid, 1);
        let entry = report
            .receipts
            .first()
            .ok_or_else(|| "receipt audit entry missing".to_string())?;
        assert_eq!(entry.command_hash.as_deref(), Some("0000000000000000"));
        assert!(entry.statuses.iter().any(|status| status == "matched"));
        assert!(entry.statuses.iter().any(|status| status == "invalid"));
        assert!(
            entry
                .statuses
                .iter()
                .any(|status| status == "command_hash_mismatch")
        );
        assert!(entry.matched_card.is_some());
        assert!(
            entry
                .issues
                .iter()
                .any(|issue| issue.contains("command_hash"))
        );
        Ok(())
    }

    fn unique_temp_dir(prefix: &str) -> Result<PathBuf, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|err| format!("system clock before UNIX_EPOCH: {err}"))?
            .as_nanos();
        Ok(std::env::temp_dir().join(format!("{prefix}-{nanos}")))
    }

    fn copy_fixture_to_temp(fixture: &str, prefix: &str) -> Result<PathBuf, String> {
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures")
            .join(fixture);
        let dst = unique_temp_dir(prefix)?;
        copy_dir(&src, &dst)?;
        Ok(dst)
    }

    fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
        fs::create_dir_all(dst).map_err(|err| format!("create {} failed: {err}", dst.display()))?;
        for entry in
            fs::read_dir(src).map_err(|err| format!("read {} failed: {err}", src.display()))?
        {
            let entry = entry.map_err(|err| format!("read_dir entry failed: {err}"))?;
            let src_path = entry.path();
            let dst_path = dst.join(entry.file_name());
            if src_path.is_dir() {
                copy_dir(&src_path, &dst_path)?;
            } else {
                fs::copy(&src_path, &dst_path).map_err(|err| {
                    format!(
                        "copy {} to {} failed: {err}",
                        src_path.display(),
                        dst_path.display()
                    )
                })?;
            }
        }
        Ok(())
    }

    fn analyze_fixture_root(root: &Path) -> Result<crate::api::AnalyzeOutput, String> {
        pipeline::analyze_without_receipts(analyze_input(root))
    }

    fn analyze_input(root: &Path) -> AnalyzeInput {
        AnalyzeInput {
            root: root.to_path_buf(),
            scope: Scope::Diff,
            diff: DiffSource::File(root.join("change.diff")),
            mode: AnalysisMode::Draft,
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: None,
        }
    }

    fn write_receipt(
        dir: &Path,
        name: &str,
        card_id: &str,
        tool: &str,
        strength: &str,
        expires_at: &str,
    ) -> Result<(), String> {
        write_bound_receipt(
            dir,
            name,
            card_id,
            BoundReceiptFixture {
                tool,
                strength,
                expires_at,
                command: if tool == "external-integration-test" {
                    "bun test test/js/sab-copy-to-unshared.test.ts"
                } else {
                    "cargo test"
                },
                subject: None,
                verdict: None,
            },
        )
    }

    /// Fixture receipt fields: the store identity plus the tool claim.
    /// One struct keeps the test-only writer under the argument-count lint.
    struct BoundReceiptFixture<'a> {
        tool: &'a str,
        strength: &'a str,
        expires_at: &'a str,
        command: &'a str,
        subject: Option<&'a SubjectBinding>,
        verdict: Option<&'a str>,
    }

    /// Write a receipt file, optionally bound to a subject and verdict.
    ///
    /// `None` subject preserves the legacy unbound shape; bound receipts
    /// serialize the full subject binding for applicability gating. The
    /// command is explicit so bound fixtures can carry the routed command
    /// their invocation digest was derived from.
    fn write_bound_receipt(
        dir: &Path,
        name: &str,
        card_id: &str,
        receipt: BoundReceiptFixture,
    ) -> Result<(), String> {
        let command_hash = WitnessReceipt::command_hash(receipt.command);
        let receipt = serde_json::json!({
            "schema_version": "0.1",
            "card_id": card_id,
            "tool": receipt.tool,
            "strength": receipt.strength,
            "author": "core/fixtures",
            "recorded_at": "2025-12-18T00:00:00Z",
            "expires_at": receipt.expires_at,
            "summary": "focused witness",
            "command": receipt.command,
            "command_hash": command_hash,
            "limitations": ["fixture only"],
            "verdict": receipt.verdict,
            "subject": receipt.subject,
        });
        let text = serde_json::to_string_pretty(&receipt)
            .map_err(|err| format!("serialize bound receipt failed: {err}"))?;
        fs::write(dir.join(name), text).map_err(|err| format!("write receipt {name} failed: {err}"))
    }

    /// Fully bound subject: every identity leg established.
    fn bound_subject() -> SubjectBinding {
        SubjectBinding {
            subject_digest: "test-subject".to_string(),
            invocation_digest: Some("test-invocation".to_string()),
            scope: Some("repo".to_string()),
            head_commit: Some("abc123".to_string()),
            repo_dirty: Some(false),
            workdir: Some(".".to_string()),
            output_digest: Some("test-output".to_string()),
            captured_complete: Some(true),
            tool_version: Some("0.5.0".to_string()),
        }
    }

    /// Current-tree side of a comparison: capture-only facts are honestly
    /// empty, so only the tree-side legs are established.
    fn current_subject() -> SubjectBinding {
        let mut current = bound_subject();
        current.workdir = None;
        current.output_digest = None;
        current.captured_complete = None;
        current.tool_version = None;
        current
    }

    /// Current binding whose invocation matches `command` under the shared
    /// command grammar — the same digest the consumer re-derives from a
    /// routed witness command.
    fn current_for_command(command: &str) -> Result<SubjectBinding, String> {
        let mut current = current_subject();
        let invocation = parse_command_line(command)?;
        current.invocation_digest = Some(invocation.digest());
        Ok(current)
    }

    /// Initialize a git work tree in `root` with its current contents
    /// committed and the receipt store ignored, returning the HEAD sha.
    ///
    /// The `.unsafe-review/` ignore keeps saved receipts from dirtying the
    /// tree they evidence; any other untracked or modified file still
    /// reports dirty, failing closed to Unknown applicability.
    fn git_init_commit(root: &Path) -> Result<String, String> {
        run_git(root, &["init", "-q"])?;
        run_git(root, &["config", "user.name", "receipt test"])?;
        run_git(root, &["config", "user.email", "receipt@example.test"])?;
        fs::write(root.join(".gitignore"), ".unsafe-review/\n")
            .map_err(|err| format!("write test gitignore failed: {err}"))?;
        run_git(root, &["add", "-A"])?;
        run_git(root, &["commit", "-qm", "fixture base"])?;
        let output = run_git(root, &["rev-parse", "HEAD"])?;
        Ok(output.trim().to_string())
    }

    fn run_git(root: &Path, args: &[&str]) -> Result<String, String> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .map_err(|err| format!("run git {args:?} failed: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        String::from_utf8(output.stdout)
            .map_err(|err| format!("git {args:?} output is not UTF-8: {err}"))
    }

    /// Copy `fixture` to a temp dir, initialize a git work tree there, and
    /// analyze it without receipts. The returned output supplies the card
    /// facts a bound receipt must mirror.
    fn git_analyzed_root(
        fixture: &str,
        prefix: &str,
    ) -> Result<(PathBuf, crate::api::AnalyzeOutput), String> {
        let root = copy_fixture_to_temp(fixture, prefix)?;
        git_init_commit(&root)?;
        let output = analyze_fixture_root(&root)?;
        Ok((root, output))
    }

    /// Copy `fixture` to a git work tree, analyze it, and write a bound
    /// receipt for its first card. Returns the root, the analysis output,
    /// and the card id. The binding mirrors the analyzed card, so the audit
    /// and loader import it as applicable on the clean tree.
    fn bound_audit_setup(
        fixture: &str,
        prefix: &str,
        tool: &str,
        strength: &str,
        verdict: Option<&str>,
    ) -> Result<(PathBuf, crate::api::AnalyzeOutput, String), String> {
        let (root, output) = git_analyzed_root(fixture, prefix)?;
        let card_id = output
            .cards
            .first()
            .map(|card| card.id.0.clone())
            .ok_or_else(|| "fixture produced no card".to_string())?;
        let card = output
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?;
        let command = card
            .routes
            .iter()
            .find_map(|route| route.command.clone())
            .ok_or_else(|| format!("card {} has no routable command", card.id.0))?;
        let head = run_git(&root, &["rev-parse", "HEAD"])?;
        let facts = CurrentTreeFacts {
            scope: output.scope.as_str().to_string(),
            head_commit: Some(head.trim().to_string()),
            repo_dirty: Some(false),
        };
        let mut recorded = current_binding_for_parts(
            &card.id.0,
            card.operation.family.as_str(),
            card.site.owner.as_deref(),
            &card.site.location.file,
            &card.site.snippet,
            &card.routes,
            &facts,
        );
        recorded.captured_complete = Some(true);
        let receipt_dir = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipt_dir)
            .map_err(|err| format!("create receipt dir failed: {err}"))?;
        write_bound_receipt(
            &receipt_dir,
            &format!("{tool}.json"),
            &card_id,
            BoundReceiptFixture {
                tool,
                strength,
                expires_at: "2026-08-18",
                command: &command,
                subject: Some(&recorded),
                verdict,
            },
        )?;
        Ok((root, output, card_id))
    }

    /// Write a bound receipt for the first card of `output` into `root` and
    /// return its card id.
    ///
    /// The binding mirrors the analyzed card through
    /// `current_binding_for_parts` — the same constructor the card builder
    /// uses at import time — with capture completeness established on the
    /// recorded side, so the receipt imports as applicable on a clean tree
    /// at the same revision.
    fn write_bound_receipt_for_first_card(
        root: &Path,
        output: &crate::api::AnalyzeOutput,
        tool: &str,
        verdict: Option<&str>,
    ) -> Result<String, String> {
        let card = output
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?;
        let command = card
            .routes
            .iter()
            .find_map(|route| route.command.clone())
            .ok_or_else(|| format!("card {} has no routable command", card.id.0))?;
        let facts = match crate::input::scope_git::discover_repo(root) {
            Ok(facts) => CurrentTreeFacts {
                scope: output.scope.as_str().to_string(),
                head_commit: facts.head_commit,
                repo_dirty: crate::input::scope_git::worktree_dirty(&facts.toplevel),
            },
            Err(_) => CurrentTreeFacts {
                scope: output.scope.as_str().to_string(),
                head_commit: None,
                repo_dirty: None,
            },
        };
        let mut recorded = current_binding_for_parts(
            &card.id.0,
            card.operation.family.as_str(),
            card.site.owner.as_deref(),
            &card.site.location.file,
            &card.site.snippet,
            &card.routes,
            &facts,
        );
        recorded.captured_complete = Some(true);
        let receipt_dir = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipt_dir)
            .map_err(|err| format!("create receipt dir failed: {err}"))?;
        write_bound_receipt(
            &receipt_dir,
            &format!("{tool}.json"),
            &card.id.0,
            BoundReceiptFixture {
                tool,
                strength: "ran",
                expires_at: "2099-12-31",
                command: &command,
                subject: Some(&recorded),
                verdict,
            },
        )?;
        Ok(card.id.0.clone())
    }

    fn manual_candidate_json() -> &'static str {
        r#"{
  "schema_version": "manual-candidate/v1",
  "id": "R4R2-S001",
  "title": "TextDecoder SharedArrayBuffer decode creates &[u8] over shared bytes",
  "location": {
    "file": "src/runtime/webcore/TextDecoder.rs",
    "line": 237
  },
  "operation_family": "raw_pointer_read",
  "unsafe_operation": "core::slice::from_raw_parts",
  "invariant": "&[u8] memory must not be concurrently mutated",
  "safe_caller": "new TextDecoder().decode(new Uint8Array(new SharedArrayBuffer(...)))",
  "proof_mode": {
    "kind": "mutation-plus-miri",
    "system_bun_expected": "nondiscriminating",
    "mutation_required": true,
    "miri_required": true
  },
  "fix_boundary": "Snapshot shared/growable/resizable bytes before Rust receives &[u8]",
  "pr_aperture": "TextDecoder shared-byte snapshot only; do not patch S3, fs, writev, or unrelated encodings",
  "evidence": [
    {
      "kind": "runtime_witness",
      "path": "target/unsafe-scout/textdecoder-shared-race-route.out",
      "command": "bun test test/js/webcore/textdecoder-sharedarraybuffer.test.ts",
      "limitation": "runtime route evidence only; not memory-safety proof and not analyzer-discovered"
    }
  ],
  "fix_options": [
    "Copy SharedArrayBuffer-backed bytes into stable owned storage before creating a Rust slice"
  ],
  "test_targets": [
    "test/js/webcore/textdecoder-sharedarraybuffer.test.ts"
  ],
  "do_not_touch": [
    "Do not rewrite unrelated TextDecoder encoding paths"
  ],
  "trust_boundary": "manual candidate; not analyzer-discovered; not witness execution; not proof of memory safety; not UB-free status; not Miri-clean status; not site-execution proof; not policy readiness"
}"#
    }

    // ── Receipt result-semantics integration tests ────────────────────────────

    #[test]
    fn receipt_index_carries_confirmed_verdict_into_witness_evidence() -> Result<(), String> {
        // A sanitizer receipt with verdict="confirmed" (failure observed at site)
        // must be carried through the ReceiptIndex into WitnessEvidence so every
        // downstream surface can distinguish "site witnessed + failure" from
        // "site witnessed + no signal".
        let root = unique_temp_dir("unsafe-review-confirmed-receipt-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        let command = "cargo test";
        let mut recorded = bound_subject();
        recorded.invocation_digest = Some(parse_command_line(command)?.digest());
        write_bound_receipt(
            &receipts,
            "asan.json",
            card_id,
            BoundReceiptFixture {
                tool: "asan",
                strength: "ran",
                expires_at: "2026-08-18",
                command: "cargo test",
                subject: Some(&recorded),
                verdict: Some("confirmed"),
            },
        )?;

        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;

        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_with_command(WitnessKind::AddressSanitizer, command),
            &current_for_command(command)?,
        );
        // A `confirmed` sanitizer receipt satisfies witness coverage: the site
        // was reached and the sanitizer fired. It does NOT clear the safety
        // obligation; it increases urgency.
        assert!(
            evidence.present,
            "confirmed sanitizer receipt must satisfy witness coverage (present=true)"
        );
        assert!(evidence.runtime_executed);
        assert_eq!(
            evidence.verdict.as_deref(),
            Some("confirmed"),
            "confirmed verdict must be preserved in WitnessEvidence"
        );
        assert_eq!(
            evidence.confirmation_state(),
            "confirmed",
            "confirmation_state must reflect the confirmed verdict"
        );
        Ok(())
    }

    #[test]
    fn receipt_index_carries_not_reproduced_verdict_from_sanitizer_pass() -> Result<(), String> {
        // A clean sanitizer run must produce `not_reproduced` and satisfy
        // witness coverage. `not_reproduced` is a single-run observation,
        // not a safety claim.
        let root = unique_temp_dir("unsafe-review-not-reproduced-sanitizer")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        let command = "cargo test";
        let mut recorded = bound_subject();
        recorded.invocation_digest = Some(parse_command_line(command)?.digest());
        write_bound_receipt(
            &receipts,
            "tsan.json",
            card_id,
            BoundReceiptFixture {
                tool: "tsan",
                strength: "ran",
                expires_at: "2026-08-18",
                command: "cargo test",
                subject: Some(&recorded),
                verdict: Some("not_reproduced"),
            },
        )?;

        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;

        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_with_command(WitnessKind::ThreadSanitizer, command),
            &current_for_command(command)?,
        );
        // A `not_reproduced` receipt satisfies witness coverage. It is a
        // single-run observation, not a safety claim.
        assert!(
            evidence.present,
            "not_reproduced sanitizer receipt must satisfy witness coverage"
        );
        assert!(evidence.runtime_executed);
        assert_eq!(evidence.verdict.as_deref(), Some("not_reproduced"));
        assert_eq!(evidence.confirmation_state(), "not_reproduced");
        Ok(())
    }

    #[test]
    fn hand_authored_formal_tool_site_reached_is_rejected_at_load() -> Result<(), String> {
        // A hand-authored loom receipt claiming site_reached must be rejected
        // at load time: the import adapters only produce `ran`, so `site_reached`
        // for loom/shuttle/kani/crux cannot carry verifiable tool provenance.
        for tool in ["loom", "shuttle", "kani", "crux"] {
            let root = unique_temp_dir(&format!("unsafe-review-formal-tool-site-reached-{tool}"))?;
            let receipts_dir = root.join(".unsafe-review").join("receipts");
            fs::create_dir_all(&receipts_dir)
                .map_err(|err| format!("create receipt dir failed: {err}"))?;
            let card_id = "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
            fs::write(
                receipts_dir.join("formal.json"),
                format!(
                    r#"{{
  "schema_version": "0.1",
  "card_id": "{card_id}",
  "tool": "{tool}",
  "strength": "site_reached",
  "author": "core/fixtures",
  "recorded_at": "2026-05-18T00:00:00Z",
  "expires_at": "2026-08-18"
}}"#
                ),
            )
            .map_err(|err| format!("write {tool} site_reached receipt failed: {err}"))?;

            let result = ReceiptIndex::load(&root);
            fs::remove_dir_all(&root)
                .map_err(|err| format!("remove temp root for {tool} failed: {err}"))?;

            let err = result.err().unwrap_or_default();
            assert!(
                err.contains(tool) && err.contains("site_reached"),
                "expected rejection of {tool}+site_reached at load time, got: {err}"
            );
            assert!(
                err.contains("verifiable tool provenance"),
                "{tool}+site_reached rejection must mention verifiable tool provenance: {err}"
            );
        }
        Ok(())
    }

    #[test]
    fn tool_provenance_formal_tool_ran_is_accepted_at_load() -> Result<(), String> {
        // A receipt with loom/shuttle/kani/crux at `ran` strength (the only
        // strength the import adapters produce) must be accepted at load time.
        for tool in ["loom", "shuttle", "kani", "crux"] {
            let root = unique_temp_dir(&format!("unsafe-review-formal-tool-ran-accepted-{tool}"))?;
            let receipts_dir = root.join(".unsafe-review").join("receipts");
            fs::create_dir_all(&receipts_dir)
                .map_err(|err| format!("create receipt dir failed: {err}"))?;
            let card_id = "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
            fs::write(
                receipts_dir.join("formal.json"),
                format!(
                    r#"{{
  "schema_version": "0.1",
  "card_id": "{card_id}",
  "tool": "{tool}",
  "strength": "ran",
  "author": "core/fixtures",
  "recorded_at": "2026-05-18T00:00:00Z",
  "expires_at": "2026-08-18"
}}"#
                ),
            )
            .map_err(|err| format!("write {tool} ran receipt failed: {err}"))?;

            let result = ReceiptIndex::load(&root);
            fs::remove_dir_all(&root)
                .map_err(|err| format!("remove temp root for {tool} failed: {err}"))?;

            result.map_err(|err| format!("unexpected rejection of {tool}+ran: {err}"))?;
        }
        Ok(())
    }

    #[test]
    fn confirmed_verdict_receipt_keeps_witness_work_open() -> Result<(), String> {
        // A `confirmed` receipt: the runtime witness observed a failure at the
        // site. The observation is retained, but the witness work must NOT be
        // retired: the card stays `guarded_unwitnessed` (actionable) with its
        // hazard-derived priority intact, because a reproduced failure still
        // requires attention. The safety obligation is NOT cleared.
        let (root, output) = git_analyzed_root(
            "box_from_raw_box_origin",
            "unsafe-review-confirmed-receipt-priority",
        )?;
        let card = output
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card".to_string())?;
        // Confirm the baseline: without a receipt, the card is guarded_unwitnessed
        // with medium priority.
        assert_eq!(
            card.class.as_str(),
            "guarded_unwitnessed",
            "baseline class must be guarded_unwitnessed"
        );
        assert_eq!(
            card.priority.as_str(),
            "medium",
            "baseline priority must be medium"
        );

        // Write a bound miri receipt with `confirmed` verdict for this card.
        write_bound_receipt_for_first_card(&root, &output, "miri", Some("confirmed"))?;

        // Analyze WITH the receipt loaded.
        let output_with_receipt = pipeline::analyze(analyze_input(&root))?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;

        let card_with_receipt = output_with_receipt
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card after receipt import".to_string())?;
        // The card must NOT retire: a reproduced failure keeps the witness
        // work open.
        assert_eq!(
            card_with_receipt.class.as_str(),
            "guarded_unwitnessed",
            "confirmed receipt must keep card guarded_unwitnessed"
        );
        assert!(
            card_with_receipt.class.is_actionable(),
            "confirmed card must stay actionable"
        );
        // Priority must NOT be lowered: a `confirmed` verdict means the hazard
        // reproduced and the safety obligation is not cleared.
        assert_eq!(
            card_with_receipt.priority.as_str(),
            "medium",
            "confirmed receipt must preserve priority (not lower to low)"
        );
        // Class-derived projections must agree: still a note, still a hint,
        // never silently successful.
        assert_eq!(card_with_receipt.class.sarif_level(), "note");
        // The witness evidence must carry the `confirmed` verdict through.
        assert_eq!(
            card_with_receipt.witness.verdict.as_deref(),
            Some("confirmed"),
            "confirmed verdict must be present in card witness evidence"
        );
        assert_eq!(
            card_with_receipt.witness.confirmation_state(),
            "confirmed",
            "confirmation_state must be 'confirmed'"
        );
        // The next action must address the observed failure, not ask for
        // another receipt as if none existed.
        assert!(
            card_with_receipt
                .next_action
                .summary
                .contains("reproduced the hazard"),
            "confirmed next action must name the observed failure: {}",
            card_with_receipt.next_action.summary
        );
        Ok(())
    }

    #[test]
    fn not_reproduced_verdict_receipt_keeps_witness_work_open() -> Result<(), String> {
        // A `not_reproduced` receipt: one run did not reproduce the hazard.
        // That single observation is not a safety claim, so the witness work
        // stays open with the hazard-derived priority intact — no urgency
        // reduction as though verification succeeded.
        let (root, output) = git_analyzed_root(
            "box_from_raw_box_origin",
            "unsafe-review-not-reproduced-priority",
        )?;

        write_bound_receipt_for_first_card(&root, &output, "miri", Some("not_reproduced"))?;

        let output_with_receipt = pipeline::analyze(analyze_input(&root))?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;

        let card = output_with_receipt
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card after receipt import".to_string())?;
        assert_eq!(
            card.class.as_str(),
            "guarded_unwitnessed",
            "not_reproduced receipt must keep card guarded_unwitnessed"
        );
        assert!(
            card.class.is_actionable(),
            "not_reproduced card must stay actionable"
        );
        // Priority is NOT lowered: a single non-reproduction is a bounded
        // observation, not verification success.
        assert_eq!(
            card.priority.as_str(),
            "medium",
            "not_reproduced receipt must preserve priority (not lower to low)"
        );
        assert_eq!(card.witness.verdict.as_deref(), Some("not_reproduced"));
        assert_eq!(
            card.witness.confirmation_state(),
            "not_reproduced",
            "confirmation_state must be 'not_reproduced'"
        );
        assert!(
            card.next_action.summary.contains("not a safety claim"),
            "not_reproduced next action must bound the observation: {}",
            card.next_action.summary
        );
        Ok(())
    }

    #[test]
    fn inconclusive_verdict_receipt_keeps_witness_work_open() -> Result<(), String> {
        // An `inconclusive` receipt: the run settled nothing. Adequacy stays
        // unresolved and urgency must not drop as though verification
        // succeeded: the card stays open with its hazard-derived priority.
        let (root, output) = git_analyzed_root(
            "box_from_raw_box_origin",
            "unsafe-review-inconclusive-keeps-open",
        )?;

        write_bound_receipt_for_first_card(&root, &output, "miri", Some("inconclusive"))?;

        let output_with_receipt = pipeline::analyze(analyze_input(&root))?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;

        let card = output_with_receipt
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card after receipt import".to_string())?;
        assert_eq!(
            card.class.as_str(),
            "guarded_unwitnessed",
            "inconclusive receipt must keep card guarded_unwitnessed"
        );
        assert!(
            card.class.is_actionable(),
            "inconclusive card must stay actionable"
        );
        assert_eq!(
            card.priority.as_str(),
            "medium",
            "inconclusive receipt must preserve priority (not lower to low)"
        );
        assert_eq!(card.witness.verdict.as_deref(), Some("inconclusive"));
        assert_eq!(
            card.witness.confirmation_state(),
            "inconclusive",
            "confirmation_state must be 'inconclusive'"
        );
        assert!(
            card.next_action.summary.contains("was inconclusive"),
            "inconclusive next action must require a re-run: {}",
            card.next_action.summary
        );
        Ok(())
    }

    #[test]
    fn stale_receipt_never_upgrades_card_coverage() -> Result<(), String> {
        // A receipt bound to an older revision must not upgrade coverage
        // after the source moves: the card keeps missing witness evidence
        // naming the stale reason, with urgency and class untouched, while
        // the recorded verdict stays visible in the audit surface.
        let (root, output) =
            git_analyzed_root("box_from_raw_box_origin", "unsafe-review-stale-keeps-open")?;
        write_bound_receipt_for_first_card(&root, &output, "miri", Some("not_reproduced"))?;

        // Move the revision under the receipt with an unrelated commit; the
        // card identity is unaffected but the subject revision changed.
        fs::write(root.join("README.md"), "unrelated context change\n")
            .map_err(|err| format!("write context change failed: {err}"))?;
        run_git(&root, &["add", "-A"])?;
        run_git(&root, &["commit", "-qm", "context change"])?;

        let output_with_receipt = pipeline::analyze(analyze_input(&root))?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;

        let card = output_with_receipt
            .cards
            .first()
            .ok_or_else(|| "fixture produced no card after receipt import".to_string())?;
        assert_eq!(
            card.class.as_str(),
            "guarded_unwitnessed",
            "stale receipt must keep card guarded_unwitnessed"
        );
        assert_eq!(
            card.priority.as_str(),
            "medium",
            "stale receipt must preserve priority (not lower to low)"
        );
        assert!(
            !card.witness.present,
            "stale receipt must not satisfy witness coverage"
        );
        assert!(
            card.witness.summary.contains("stale")
                && card.witness.summary.contains("source revision changed"),
            "stale witness summary must name the reason: {}",
            card.witness.summary
        );
        assert_eq!(card.witness.verdict, None);
        Ok(())
    }

    #[test]
    fn human_review_skips_invocation_check_only_at_reviewed_strength() -> Result<(), String> {
        // `human-deep-review` at `reviewed` strength is the intended
        // hand-authored shape: no invocation identity exists on either side,
        // yet the receipt imports when every other leg matches.
        let root = unique_temp_dir("unsafe-review-human-reviewed-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        let mut reviewed_recorded = bound_subject();
        reviewed_recorded.invocation_digest = None;
        write_bound_receipt(
            &receipts,
            "human.json",
            card_id,
            BoundReceiptFixture {
                tool: "human-deep-review",
                strength: "reviewed",
                expires_at: "2026-08-18",
                command: "cargo test",
                subject: Some(&reviewed_recorded),
                verdict: None,
            },
        )?;
        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        let mut reviewed_current = current_subject();
        reviewed_current.invocation_digest = None;
        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_for(WitnessKind::HumanDeepReview),
            &reviewed_current,
        );
        assert!(
            evidence.present,
            "bound human-deep-review/reviewed receipt must import"
        );

        // An executed shape (`human-deep-review` at `ran`, which no import
        // adapter produces) must still establish its invocation identity: a
        // mismatched invocation never imports.
        let root = unique_temp_dir("unsafe-review-human-ran-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let command = "cargo test";
        let mut ran_recorded = bound_subject();
        ran_recorded.invocation_digest = Some("COMPLETELY-DIFFERENT-INVOCATION".to_string());
        write_bound_receipt(
            &receipts,
            "human.json",
            card_id,
            BoundReceiptFixture {
                tool: "human-deep-review",
                strength: "ran",
                expires_at: "2026-08-18",
                command,
                subject: Some(&ran_recorded),
                verdict: None,
            },
        )?;
        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_with_command(WitnessKind::HumanDeepReview, command),
            &current_for_command(command)?,
        );
        assert!(!evidence.present);
        assert!(
            evidence.summary.contains("invocation identity"),
            "unexpected summary: {}",
            evidence.summary
        );
        Ok(())
    }

    fn routes_for(kind: WitnessKind) -> Vec<WitnessRoute> {
        vec![WitnessRoute {
            kind,
            reason: "fixture route".to_string(),
            command: None,
            required: false,
        }]
    }

    fn routes_with_command(kind: WitnessKind, command: &str) -> Vec<WitnessRoute> {
        vec![WitnessRoute {
            kind,
            reason: "fixture route".to_string(),
            command: Some(command.to_string()),
            required: false,
        }]
    }

    /// Load one bound `miri ran` receipt and query it against `current`,
    /// returning the witness summary. The routes share one command whose
    /// digest the current side always carries, so only the recorded legs
    /// under test can block the import.
    fn gated_witness_summary(
        recorded: &SubjectBinding,
        current: &SubjectBinding,
    ) -> Result<(bool, String), String> {
        let root = unique_temp_dir("unsafe-review-gated-receipt-index")?;
        let receipts = root.join(".unsafe-review").join("receipts");
        fs::create_dir_all(&receipts).map_err(|err| format!("create receipt dir failed: {err}"))?;
        let card_id =
            "UR-crate-src-lib-rs-owner-operation-raw_pointer_read-read-deadbeef1234-alignment-c1";
        let command = "cargo +nightly miri test read_header";
        write_bound_receipt(
            &receipts,
            "miri.json",
            card_id,
            BoundReceiptFixture {
                tool: "miri",
                strength: "ran",
                expires_at: "2026-08-18",
                command,
                subject: Some(recorded),
                verdict: None,
            },
        )?;
        let index = ReceiptIndex::load_with_date(&root, "2026-05-18")?;
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp root failed: {err}"))?;
        let mut gated_current = current.clone();
        gated_current.invocation_digest = Some(parse_command_line(command)?.digest());
        let evidence = index.witness_evidence_for(
            &CardId(card_id.to_string()),
            &routes_with_command(WitnessKind::Miri, command),
            &gated_current,
        );
        Ok((evidence.present, evidence.summary))
    }

    /// Recorded binding whose invocation matches `command` under the shared
    /// grammar — the applicable side of the gating matrix.
    fn recorded_for_command(command: &str) -> Result<SubjectBinding, String> {
        let mut recorded = bound_subject();
        recorded.invocation_digest = Some(parse_command_line(command)?.digest());
        Ok(recorded)
    }

    #[test]
    fn receipt_index_gates_imports_on_subject_applicability() -> Result<(), String> {
        let command = "cargo +nightly miri test read_header";
        // Identical bindings import.
        let (present, _) =
            gated_witness_summary(&recorded_for_command(command)?, &current_subject())?;
        assert!(present, "identical bindings must import as applicable");

        // A changed subject, scope, or revision is stale, never importing.
        let mut changed = recorded_for_command(command)?;
        changed.subject_digest = "changed-subject".to_string();
        let (present, summary) = gated_witness_summary(&changed, &current_subject())?;
        assert!(!present);
        assert!(summary.contains("reviewed subject changed"), "{summary}");

        let mut rescoped = recorded_for_command(command)?;
        rescoped.scope = Some("diff".to_string());
        let (present, summary) = gated_witness_summary(&rescoped, &current_subject())?;
        assert!(!present);
        assert!(summary.contains("analysis scope changed"), "{summary}");

        let mut revised = recorded_for_command(command)?;
        revised.head_commit = Some("def456".to_string());
        let (present, summary) = gated_witness_summary(&revised, &current_subject())?;
        assert!(!present);
        assert!(summary.contains("source revision changed"), "{summary}");

        // A changed invocation, a missing invocation, a dirty tree, or an
        // incomplete capture is unknown, never importing.
        let mut reinvoked = recorded_for_command(command)?;
        reinvoked.invocation_digest = Some("other-invocation".to_string());
        let (present, summary) = gated_witness_summary(&reinvoked, &current_subject())?;
        assert!(!present);
        assert!(summary.contains("invocation identity"), "{summary}");

        let mut uninvoked = recorded_for_command(command)?;
        uninvoked.invocation_digest = None;
        let (present, summary) = gated_witness_summary(&uninvoked, &current_subject())?;
        assert!(!present);
        assert!(summary.contains("invocation identity"), "{summary}");

        let mut dirty_recorded = recorded_for_command(command)?;
        dirty_recorded.repo_dirty = Some(true);
        let (present, summary) = gated_witness_summary(&dirty_recorded, &current_subject())?;
        assert!(!present);
        assert!(summary.contains("clean-tree provenance"), "{summary}");

        let mut dirty_current = current_subject();
        dirty_current.repo_dirty = Some(true);
        let (present, summary) =
            gated_witness_summary(&recorded_for_command(command)?, &dirty_current)?;
        assert!(!present);
        assert!(summary.contains("clean-tree provenance"), "{summary}");

        let mut partial = recorded_for_command(command)?;
        partial.captured_complete = Some(false);
        let (present, summary) = gated_witness_summary(&partial, &current_subject())?;
        assert!(!present);
        assert!(summary.contains("capture completeness"), "{summary}");

        // Revisionless bindings on both sides carry no revision identity.
        let mut revisionless_recorded = recorded_for_command(command)?;
        revisionless_recorded.head_commit = None;
        let mut revisionless_current = current_subject();
        revisionless_current.head_commit = None;
        let (present, summary) =
            gated_witness_summary(&revisionless_recorded, &revisionless_current)?;
        assert!(!present);
        assert!(summary.contains("source revision unavailable"), "{summary}");
        Ok(())
    }
}
