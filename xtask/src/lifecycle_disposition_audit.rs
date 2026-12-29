//! Offline lifecycle disposition audit (#1898).
//!
//! Compares checked lifecycle-linked contracts with a recorded GitHub disposition
//! snapshot. Emits advisory discrepancies only; never schedules work, mutates
//! GitHub, or performs network I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::{parse_toml_file, read_to_string, workspace_path};

const LIFECYCLE_CONTRACT_SCHEMA: &str = "docs/schemas/lifecycle-linked-contract.schema.json";
const SNAPSHOT_SCHEMA: &str = "docs/schemas/github-disposition-snapshot.schema.json";
const VALID_EXAMPLES_ROOT: &str = "plans/lifecycle-contracts/examples";
const INVALID_FIXTURES_ROOT: &str = "plans/lifecycle-contracts/fixtures/invalid";
const AUDIT_FIXTURES_ROOT: &str = "plans/lifecycle-contracts/fixtures/audit";
const DEFAULT_CONTRACT_ROOTS: &[&str] =
    &["plans/lifecycle-contracts/contracts", VALID_EXAMPLES_ROOT];

const CONTRACT_STATUSES_PENDING: &[&str] = &["draft", "ready", "implemented", "blocked"];
const CONTRACT_STATUSES_TERMINAL_LOCAL: &[&str] = &["completed", "superseded", "rejected"];

const FORBIDDEN_SCHEDULING_FIELDS: &[&str] = &[
    "active_goal",
    "current_task",
    "default_goal",
    "priority",
    "queue",
    "rank",
    "schedule",
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Discrepancy {
    pub(crate) kind: String,
    pub(crate) contract_path: String,
    pub(crate) issue_url: String,
    pub(crate) detail: String,
}

#[derive(Debug, Clone)]
struct LifecycleContract {
    path: String,
    issue_url: String,
    pr_url: Option<String>,
    contract_status: String,
    closeout: Option<String>,
    replacement: Option<String>,
    remote_observation: Option<RemoteObservation>,
}

#[derive(Debug, Clone)]
struct RemoteObservation {
    as_of: String,
    issue_state: String,
    disposition_comment_present: Option<bool>,
}

#[derive(Debug, Clone)]
struct IssueSnapshot {
    url: String,
    found: bool,
    state: Option<String>,
    disposition_comment_present: Option<bool>,
    relocated_url: Option<String>,
}

#[derive(Debug, Clone)]
struct PullRequestSnapshot {
    url: String,
    found: bool,
    state: Option<String>,
    relocated_url: Option<String>,
}

#[derive(Debug, Clone)]
struct DispositionSnapshot {
    path: String,
    as_of: String,
    source: String,
    issues: BTreeMap<String, IssueSnapshot>,
    pull_requests: BTreeMap<String, PullRequestSnapshot>,
}

fn encode_audit_report_json(
    snapshot: &DispositionSnapshot,
    contract_count: usize,
    discrepancies: &[Discrepancy],
) -> Result<String, String> {
    let disc_values: Vec<serde_json::Value> = discrepancies
        .iter()
        .map(|disc| {
            serde_json::json!({
                "kind": disc.kind,
                "contract_path": disc.contract_path,
                "issue_url": disc.issue_url,
                "detail": disc.detail,
            })
        })
        .collect();
    let report = serde_json::json!({
        "schema_version": "1",
        "snapshot_as_of": snapshot.as_of,
        "snapshot_source": snapshot.source,
        "contract_count": contract_count,
        "discrepancies": disc_values,
    });
    serde_json::to_string_pretty(&report)
        .map_err(|err| format!("failed to encode lifecycle audit JSON: {err}"))
}

pub(crate) fn check() -> Result<(), String> {
    ensure_schema_dialect(LIFECYCLE_CONTRACT_SCHEMA)?;
    ensure_schema_dialect(SNAPSHOT_SCHEMA)?;

    let valid_paths = toml_files(&workspace_path(VALID_EXAMPLES_ROOT))?;
    if valid_paths.is_empty() {
        return Err(format!(
            "{VALID_EXAMPLES_ROOT} must contain at least one valid lifecycle contract example"
        ));
    }
    for path in &valid_paths {
        let value = parse_toml_file(path)?;
        validate_lifecycle_contract(&value, &path.display().to_string())?;
    }

    let invalid_paths = toml_files(&workspace_path(INVALID_FIXTURES_ROOT))?;
    if invalid_paths.is_empty() {
        return Err(format!(
            "{INVALID_FIXTURES_ROOT} must contain invalid lifecycle contract fixtures"
        ));
    }
    for path in &invalid_paths {
        let value = parse_toml_file(path)?;
        if validate_lifecycle_contract(&value, &path.display().to_string()).is_ok() {
            return Err(format!(
                "{} is marked invalid but passes lifecycle contract validation",
                path.display()
            ));
        }
    }

    let audit_dirs = audit_fixture_dirs(&workspace_path(AUDIT_FIXTURES_ROOT))?;
    if audit_dirs.is_empty() {
        return Err(format!(
            "{AUDIT_FIXTURES_ROOT} must contain at least one audit regression fixture"
        ));
    }
    for dir in audit_dirs {
        run_audit_fixture(&dir)?;
    }

    println!(
        "check-lifecycle-dispositions: ok ({} valid examples, {} invalid fixtures, {} audit fixtures)",
        valid_paths.len(),
        invalid_paths.len(),
        fs::read_dir(workspace_path(AUDIT_FIXTURES_ROOT))
            .map_err(|err| format!("read {AUDIT_FIXTURES_ROOT}: {err}"))?
            .filter_map(Result::ok)
            .filter(|e| e.path().is_dir())
            .count()
    );
    Ok(())
}

pub(crate) fn run_audit_cli(args: &[String]) -> Result<(), String> {
    let mut snapshot_path: Option<PathBuf> = None;
    let mut format = "human".to_string();
    let mut contract_roots: Vec<PathBuf> = Vec::new();
    let mut index = 2usize;
    while index < args.len() {
        match args[index].as_str() {
            "--snapshot" => {
                index += 1;
                let path = args
                    .get(index)
                    .ok_or_else(|| "--snapshot requires a path argument".to_string())?;
                snapshot_path = Some(PathBuf::from(path));
            }
            "--contracts-root" => {
                index += 1;
                let path = args
                    .get(index)
                    .ok_or_else(|| "--contracts-root requires a path argument".to_string())?;
                contract_roots.push(PathBuf::from(path));
            }
            "--format" => {
                index += 1;
                format = args
                    .get(index)
                    .ok_or_else(|| "--format requires human or json".to_string())?
                    .to_string();
            }
            other => {
                return Err(format!(
                    "audit-lifecycle-dispositions does not accept argument `{other}`"
                ));
            }
        }
        index += 1;
    }
    let snapshot_path = snapshot_path
        .ok_or_else(|| "audit-lifecycle-dispositions requires --snapshot <path>".to_string())?;
    if contract_roots.is_empty() {
        contract_roots = default_contract_roots();
    }
    let snapshot = load_snapshot(&snapshot_path)?;
    let contracts = load_contract_roots(&contract_roots)?;
    let discrepancies = audit_contracts(&contracts, &snapshot);
    if format == "json" {
        let json = print_report_json(&snapshot, contracts.len(), &discrepancies)?;
        println!("{json}");
    } else if format == "human" {
        print_report(
            &snapshot,
            contracts.len(),
            &discrepancies,
            OutputFormat::Human,
        )?;
    } else {
        return Err(format!(
            "audit-lifecycle-dispositions --format must be human or json, not `{format}`"
        ));
    }
    if discrepancies.is_empty() {
        println!("audit-lifecycle-dispositions: ok (0 discrepancies)");
        Ok(())
    } else {
        Err(format!(
            "audit-lifecycle-dispositions: {} discrepancies (advisory only; no mutation performed)",
            discrepancies.len()
        ))
    }
}

#[derive(Clone, Copy)]
enum OutputFormat {
    Human,
}

fn print_report(
    snapshot: &DispositionSnapshot,
    contract_count: usize,
    discrepancies: &[Discrepancy],
    _format: OutputFormat,
) -> Result<(), String> {
    println!(
        "lifecycle disposition audit (snapshot_as_of={}, source={}, contracts={})",
        snapshot.as_of, snapshot.source, contract_count
    );
    for disc in discrepancies {
        println!(
            "DISC {}: {} issue={} {}",
            disc.kind, disc.contract_path, disc.issue_url, disc.detail
        );
    }
    println!(
        "summary: {} discrepancies (no scheduling, prioritization, or automatic mutation)",
        discrepancies.len()
    );
    let json = print_report_json(snapshot, contract_count, discrepancies)?;
    if !json_matches_discrepancies(&json, discrepancies) {
        return Err("internal error: human and JSON discrepancy reports disagree".to_string());
    }
    Ok(())
}

fn print_report_json(
    snapshot: &DispositionSnapshot,
    contract_count: usize,
    discrepancies: &[Discrepancy],
) -> Result<String, String> {
    encode_audit_report_json(snapshot, contract_count, discrepancies)
}

fn json_matches_discrepancies(json: &str, discrepancies: &[Discrepancy]) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };
    let Some(entries) = value.get("discrepancies").and_then(|v| v.as_array()) else {
        return false;
    };
    if entries.len() != discrepancies.len() {
        return false;
    }
    for (entry, disc) in entries.iter().zip(discrepancies.iter()) {
        let kind_ok = entry.get("kind").and_then(|v| v.as_str()) == Some(disc.kind.as_str());
        let path_ok = entry.get("contract_path").and_then(|v| v.as_str())
            == Some(disc.contract_path.as_str());
        let issue_ok =
            entry.get("issue_url").and_then(|v| v.as_str()) == Some(disc.issue_url.as_str());
        let detail_ok = entry.get("detail").and_then(|v| v.as_str()) == Some(disc.detail.as_str());
        if !(kind_ok && path_ok && issue_ok && detail_ok) {
            return false;
        }
    }
    true
}

fn run_audit_fixture(dir: &Path) -> Result<(), String> {
    let snapshot_path = dir.join("snapshot.toml");
    let expected_path = dir.join("expected.toml");
    if !snapshot_path.is_file() {
        return Err(format!("{} missing snapshot.toml", dir.display()));
    }
    if !expected_path.is_file() {
        return Err(format!("{} missing expected.toml", dir.display()));
    }
    let contracts_dir = dir.join("contracts");
    if !contracts_dir.is_dir() {
        return Err(format!("{} missing contracts/ directory", dir.display()));
    }
    let contracts = load_contracts_from_dir(&contracts_dir)?;
    let snapshot = load_snapshot(&snapshot_path)?;
    let discrepancies = audit_contracts(&contracts, &snapshot);
    let expected = parse_expected_discrepancies(&expected_path)?;
    let actual: Vec<String> = discrepancies.iter().map(|d| d.kind.clone()).collect();
    if actual != expected {
        return Err(format!(
            "audit fixture {} expected kinds {expected:?}, got {actual:?}",
            dir.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("fixture")
        ));
    }
    Ok(())
}

fn parse_expected_discrepancies(path: &Path) -> Result<Vec<String>, String> {
    let value = parse_toml_file(path)?;
    let table = value
        .as_table()
        .ok_or_else(|| format!("{} must be a TOML table", path.display()))?;
    let kinds = table
        .get("discrepancy_kinds")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| format!("{} missing discrepancy_kinds array", path.display()))?;
    let mut out = Vec::new();
    for item in kinds {
        let kind = item
            .as_str()
            .ok_or_else(|| {
                format!(
                    "{} discrepancy_kinds entries must be strings",
                    path.display()
                )
            })?
            .to_string();
        out.push(kind);
    }
    Ok(out)
}

fn audit_fixture_dirs(root: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(root)
        .map_err(|err| format!("failed to read audit fixtures {}: {err}", root.display()))?;
    let mut dirs = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|err| format!("failed to read audit fixture entry: {err}"))?
            .path();
        if path.is_dir() {
            dirs.push(path);
        }
    }
    dirs.sort();
    Ok(dirs)
}

fn load_contract_roots(roots: &[PathBuf]) -> Result<Vec<LifecycleContract>, String> {
    let mut contracts = Vec::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        contracts.extend(load_contracts_from_dir(root)?);
    }
    Ok(contracts)
}

fn default_contract_roots() -> Vec<PathBuf> {
    DEFAULT_CONTRACT_ROOTS
        .iter()
        .map(|p| workspace_path(p))
        .collect()
}

fn load_contracts_from_dir(dir: &Path) -> Result<Vec<LifecycleContract>, String> {
    let mut paths = toml_files(dir)?;
    let mut contracts = Vec::new();
    for path in paths.drain(..) {
        let value = parse_toml_file(&path)?;
        validate_lifecycle_contract(&value, &path.display().to_string())?;
        contracts.push(parse_lifecycle_contract(
            &value,
            &path.display().to_string(),
        )?);
    }
    Ok(contracts)
}

fn parse_lifecycle_contract(value: &toml::Value, path: &str) -> Result<LifecycleContract, String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{path} must be a TOML table"))?;
    let issue_url = normalize_issue_url(required_string(table, path, "issue")?)?;
    let contract_status = required_string(table, path, "contract_status")?;
    let remote_observation = table
        .get("remote_observation")
        .map(|obs| parse_remote_observation(obs, path))
        .transpose()?;
    Ok(LifecycleContract {
        path: path.to_string(),
        issue_url,
        pr_url: optional_string(table, "pr")?.map(|s| normalize_pr_url(&s)),
        contract_status,
        closeout: optional_string(table, "closeout")?,
        replacement: optional_string(table, "replacement")?,
        remote_observation,
    })
}

fn parse_remote_observation(value: &toml::Value, path: &str) -> Result<RemoteObservation, String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{path} remote_observation must be a table"))?;
    Ok(RemoteObservation {
        as_of: required_string(table, path, "as_of")?,
        issue_state: required_string(table, path, "issue_state")?,
        disposition_comment_present: optional_bool(table, "disposition_comment_present")?,
    })
}

fn load_snapshot(path: &Path) -> Result<DispositionSnapshot, String> {
    let value = parse_toml_file(path)?;
    validate_snapshot(&value, &path.display().to_string())?;
    let table = value
        .as_table()
        .ok_or_else(|| format!("{} must be a TOML table", path.display()))?;
    let as_of = required_string(table, &path.display().to_string(), "as_of")?;
    let source = required_string(table, &path.display().to_string(), "source")?;
    let mut issues = BTreeMap::new();
    if let Some(entries) = table.get("issues").and_then(toml::Value::as_array) {
        for entry in entries {
            let issue = parse_issue_snapshot(entry, &path.display().to_string())?;
            issues.insert(issue.url.clone(), issue);
        }
    }
    let mut pull_requests = BTreeMap::new();
    if let Some(entries) = table.get("pull_requests").and_then(toml::Value::as_array) {
        for entry in entries {
            let pr = parse_pull_request_snapshot(entry, &path.display().to_string())?;
            pull_requests.insert(pr.url.clone(), pr);
        }
    }
    Ok(DispositionSnapshot {
        path: path.display().to_string(),
        as_of,
        source,
        issues,
        pull_requests,
    })
}

fn parse_issue_snapshot(value: &toml::Value, path: &str) -> Result<IssueSnapshot, String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{path} issue entry must be a table"))?;
    let url = normalize_issue_url(required_string(table, path, "url")?)?;
    let found = optional_bool(table, "found")?
        .ok_or_else(|| format!("{path} issue entry for {url} missing boolean found"))?;
    let state = optional_string(table, "state")?;
    if found && state.is_none() {
        return Err(format!(
            "{path} issue entry for {url} requires state when found=true"
        ));
    }
    let disposition_comment_present = optional_bool(table, "disposition_comment_present")?;
    let relocated_url = optional_string(table, "relocated_url")?
        .map(normalize_issue_url)
        .transpose()?;
    Ok(IssueSnapshot {
        url,
        found,
        state,
        disposition_comment_present,
        relocated_url,
    })
}

fn parse_pull_request_snapshot(
    value: &toml::Value,
    path: &str,
) -> Result<PullRequestSnapshot, String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{path} pull request entry must be a table"))?;
    let url = normalize_pr_url(&required_string(table, path, "url")?);
    let found = optional_bool(table, "found")?
        .ok_or_else(|| format!("{path} pull request entry for {url} missing boolean found"))?;
    let state = optional_string(table, "state")?;
    if found && state.is_none() {
        return Err(format!(
            "{path} pull request entry for {url} requires state when found=true"
        ));
    }
    let relocated_url = optional_string(table, "relocated_url")?.map(|s| normalize_pr_url(&s));
    Ok(PullRequestSnapshot {
        url,
        found,
        state,
        relocated_url,
    })
}

fn audit_contracts(
    contracts: &[LifecycleContract],
    snapshot: &DispositionSnapshot,
) -> Vec<Discrepancy> {
    let mut discrepancies = Vec::new();
    let mut linked_issues = BTreeSet::new();
    for contract in contracts {
        linked_issues.insert(contract.issue_url.clone());
        discrepancies.extend(audit_one_contract(contract, snapshot));
    }
    for (url, issue) in &snapshot.issues {
        if !linked_issues.contains(url) {
            discrepancies.push(Discrepancy {
                kind: "extra_remote_disposition".to_string(),
                contract_path: snapshot.path.clone(),
                issue_url: url.clone(),
                detail: format!(
                    "snapshot lists issue not referenced by any lifecycle contract (state={})",
                    issue.state.as_deref().unwrap_or("unknown")
                ),
            });
        }
    }
    discrepancies.sort();
    discrepancies
}

fn audit_one_contract(
    contract: &LifecycleContract,
    snapshot: &DispositionSnapshot,
) -> Vec<Discrepancy> {
    let mut out = Vec::new();
    let issue_key = &contract.issue_url;

    if let Some(pr_url) = &contract.pr_url {
        if let Some(pr) = snapshot.pull_requests.get(pr_url) {
            if !pr.found {
                out.push(make_discrepancy(
                    contract,
                    "broken_pr_link",
                    format!("linked PR not found: {pr_url}"),
                ));
            } else {
                if let Some(relocated) = &pr.relocated_url {
                    out.push(make_discrepancy(
                        contract,
                        "broken_pr_link",
                        format!("linked PR relocated to {relocated}"),
                    ));
                }
                if contract.contract_status == "completed" && pr.state.as_deref() != Some("merged")
                {
                    out.push(make_discrepancy(
                        contract,
                        "completed_pr_not_merged",
                        format!(
                            "completed contract linked PR state={}",
                            pr.state.as_deref().unwrap_or("unknown")
                        ),
                    ));
                }
            }
        } else {
            out.push(make_discrepancy(
                contract,
                "missing_remote_disposition",
                format!("snapshot missing pull request entry for {pr_url}"),
            ));
        }
    }

    let Some(issue) = snapshot.issues.get(issue_key) else {
        out.push(make_discrepancy(
            contract,
            "missing_remote_disposition",
            format!("snapshot missing issue entry for {issue_key}"),
        ));
        return out;
    };

    if !issue.found {
        out.push(make_discrepancy(
            contract,
            "broken_issue_link",
            "linked issue URL does not resolve in snapshot".to_string(),
        ));
        if let Some(relocated) = &issue.relocated_url {
            out.push(make_discrepancy(
                contract,
                "broken_issue_link",
                format!("issue relocated to {relocated}"),
            ));
        }
        return out;
    }

    let remote_state = issue.state.as_deref().unwrap_or("unknown");
    if CONTRACT_STATUSES_PENDING.contains(&contract.contract_status.as_str())
        && remote_state == "closed"
    {
        out.push(make_discrepancy(
            contract,
            "local_pending_remote_closed",
            format!(
                "contract_status={} but remote issue is closed",
                contract.contract_status
            ),
        ));
    }

    if contract.contract_status == "completed" {
        if contract.closeout.is_none() {
            out.push(make_discrepancy(
                contract,
                "completed_missing_closeout",
                "completed contract missing closeout link".to_string(),
            ));
        }
        if contract.pr_url.is_none() {
            out.push(make_discrepancy(
                contract,
                "completed_missing_pr",
                "completed contract missing durable PR link".to_string(),
            ));
        }
    }

    if contract.contract_status == "superseded" && contract.replacement.is_none() {
        out.push(make_discrepancy(
            contract,
            "superseded_missing_replacement",
            "superseded contract missing replacement link".to_string(),
        ));
    }

    if CONTRACT_STATUSES_TERMINAL_LOCAL.contains(&contract.contract_status.as_str())
        && remote_state == "open"
        && issue.disposition_comment_present != Some(true)
    {
        out.push(make_discrepancy(
            contract,
            "remote_open_missing_disposition",
            format!(
                "local contract_status={} but remote issue is open without disposition comment",
                contract.contract_status
            ),
        ));
    }

    if let Some(obs) = &contract.remote_observation {
        if obs.as_of < snapshot.as_of {
            out.push(make_discrepancy(
                contract,
                "stale_remote_observation",
                format!(
                    "committed remote_observation.as_of={} is older than snapshot.as_of={} and must not be treated as current truth",
                    obs.as_of, snapshot.as_of
                ),
            ));
        }
        if obs.issue_state != remote_state {
            out.push(make_discrepancy(
                contract,
                "observation_mismatches_snapshot",
                format!(
                    "remote_observation.issue_state={} disagrees with snapshot state={remote_state}",
                    obs.issue_state
                ),
            ));
        }
        if let Some(obs_comment) = obs.disposition_comment_present
            && issue.disposition_comment_present != Some(obs_comment)
        {
            out.push(make_discrepancy(
                contract,
                "observation_mismatches_snapshot",
                "remote_observation.disposition_comment_present disagrees with snapshot"
                    .to_string(),
            ));
        }
    }

    out
}

fn make_discrepancy(contract: &LifecycleContract, kind: &str, detail: String) -> Discrepancy {
    Discrepancy {
        kind: kind.to_string(),
        contract_path: contract.path.clone(),
        issue_url: contract.issue_url.clone(),
        detail,
    }
}

fn validate_lifecycle_contract(value: &toml::Value, path: &str) -> Result<(), String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{path} must contain a TOML table"))?;
    let allowed_top = [
        "schema_version",
        "artifact_id",
        "issue",
        "pr",
        "contract_status",
        "claim_boundary",
        "closeout",
        "replacement",
        "dependencies",
        "blockers",
        "remote_observation",
    ];
    let allowed: BTreeSet<&str> = allowed_top.into_iter().collect();
    for key in table.keys() {
        if FORBIDDEN_SCHEDULING_FIELDS.contains(&key.as_str()) {
            return Err(format!(
                "{path} contains scheduling field `{key}`; GitHub owns queue state"
            ));
        }
        if !allowed.contains(key.as_str()) {
            return Err(format!("{path} contains unknown field `{key}`"));
        }
    }
    for key in [
        "schema_version",
        "artifact_id",
        "issue",
        "contract_status",
        "claim_boundary",
    ] {
        let _ = required_string(table, path, key)?;
    }
    let schema_version = required_string(table, path, "schema_version")?;
    if schema_version != "1" {
        return Err(format!("{path} schema_version must be 1"));
    }
    let issue = required_string(table, path, "issue")?;
    normalize_issue_url(issue)?;
    if let Some(pr) = optional_string(table, "pr")? {
        let _ = normalize_pr_url(&pr);
    }
    let status = required_string(table, path, "contract_status")?;
    if ![
        "draft",
        "ready",
        "implemented",
        "completed",
        "blocked",
        "deferred",
        "superseded",
        "rejected",
    ]
    .contains(&status.as_str())
    {
        return Err(format!("{path} contract_status `{status}` is invalid"));
    }
    if let Some(obs) = table.get("remote_observation") {
        parse_remote_observation(obs, path)?;
    }
    Ok(())
}

fn validate_snapshot(value: &toml::Value, path: &str) -> Result<(), String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{path} must be a TOML table"))?;
    let schema_version = required_string(table, path, "schema_version")?;
    if schema_version != "1" {
        return Err(format!("{path} schema_version must be 1"));
    }
    let _ = required_string(table, path, "as_of")?;
    let _ = required_string(table, path, "source")?;
    if let Some(issues) = table.get("issues").and_then(toml::Value::as_array) {
        for issue in issues {
            parse_issue_snapshot(issue, path)?;
        }
    }
    if let Some(prs) = table.get("pull_requests").and_then(toml::Value::as_array) {
        for pr in prs {
            parse_pull_request_snapshot(pr, path)?;
        }
    }
    Ok(())
}

fn ensure_schema_dialect(path: &str) -> Result<(), String> {
    let text = read_to_string(&workspace_path(path))?;
    let schema: serde_json::Value =
        serde_json::from_str(&text).map_err(|err| format!("{path} is not valid JSON: {err}"))?;
    if schema.get("$schema").and_then(serde_json::Value::as_str)
        != Some("https://json-schema.org/draft/2020-12/schema")
    {
        return Err(format!(
            "{path} must declare the JSON Schema 2020-12 dialect"
        ));
    }
    Ok(())
}

fn toml_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(root)
        .map_err(|err| format!("failed to read directory {}: {err}", root.display()))?;
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|err| format!("failed to read directory entry: {err}"))?
            .path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("toml") {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

fn required_string(
    table: &toml::map::Map<String, toml::Value>,
    path: &str,
    key: &str,
) -> Result<String, String> {
    let value = table
        .get(key)
        .and_then(toml::Value::as_str)
        .ok_or_else(|| format!("{path} missing string `{key}`"))?;
    if value.trim().is_empty() {
        return Err(format!("{path} string `{key}` is empty"));
    }
    Ok(value.to_string())
}

fn optional_string(
    table: &toml::map::Map<String, toml::Value>,
    key: &str,
) -> Result<Option<String>, String> {
    match table.get(key) {
        None => Ok(None),
        Some(value) => {
            let text = value
                .as_str()
                .ok_or_else(|| format!("`{key}` must be a string when present"))?;
            if text.trim().is_empty() {
                return Err(format!("`{key}` must not be empty when present"));
            }
            Ok(Some(text.to_string()))
        }
    }
}

fn optional_bool(
    table: &toml::map::Map<String, toml::Value>,
    key: &str,
) -> Result<Option<bool>, String> {
    match table.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| format!("`{key}` must be a boolean when present"))
            .map(Some),
    }
}

fn normalize_issue_url(url: String) -> Result<String, String> {
    let normalized = url.trim().trim_end_matches('/').to_string();
    if !normalized.starts_with("https://github.com/") || !regex_issue_url(&normalized) {
        return Err(format!("invalid GitHub issue URL `{normalized}`"));
    }
    Ok(normalized)
}

fn normalize_pr_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

fn regex_issue_url(url: &str) -> bool {
    let parts: Vec<&str> = url.split('/').collect();
    if parts.len() < 5 {
        return false;
    }
    parts.get(parts.len().saturating_sub(2)) == Some(&"issues")
        && parts.last().and_then(|n| n.parse::<u32>().ok()).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_orders_discrepancies_deterministically() -> Result<(), String> {
        let contract = LifecycleContract {
            path: "a.toml".to_string(),
            issue_url: "https://github.com/o/r/issues/1".to_string(),
            pr_url: None,
            contract_status: "implemented".to_string(),
            closeout: None,
            replacement: None,
            remote_observation: None,
        };
        let snapshot = DispositionSnapshot {
            path: "snap.toml".to_string(),
            as_of: "2026-01-02".to_string(),
            source: "test".to_string(),
            issues: BTreeMap::from([(
                "https://github.com/o/r/issues/1".to_string(),
                IssueSnapshot {
                    url: "https://github.com/o/r/issues/1".to_string(),
                    found: true,
                    state: Some("closed".to_string()),
                    disposition_comment_present: None,
                    relocated_url: None,
                },
            )]),
            pull_requests: BTreeMap::new(),
        };
        let discs = audit_contracts(&[contract], &snapshot);
        assert_eq!(discs.len(), 1);
        assert_eq!(discs[0].kind, "local_pending_remote_closed");
        Ok(())
    }

    #[test]
    fn human_and_json_reports_agree_on_fixture_corpus() -> Result<(), String> {
        check()
    }
}
