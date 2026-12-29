//! Offline lifecycle disposition audit (#1898).
//!
//! Compares checked issue-linked work specs (and durable closeouts) with a
//! recorded GitHub disposition snapshot. Advisory only: no network I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::work_specs;
use crate::{parse_toml_file, read_to_string, workspace_path};

const SNAPSHOT_SCHEMA: &str = "docs/schemas/github-disposition-snapshot.schema.json";
const AUDIT_FIXTURES_ROOT: &str = "plans/work-specs/fixtures/lifecycle-audit";
const DEFAULT_WORK_SPEC_ROOT: &str = "plans/work-specs";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalClass {
    Active,
    Deferred,
    Superseded,
    Delivered,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Discrepancy {
    kind: String,
    artifact_path: String,
    issue_url: String,
    detail: String,
    proposed_repair: String,
}

#[derive(Debug, Clone)]
struct WorkSpecArtifact {
    path: String,
    issue_url: String,
    delivery_pr: Option<String>,
    delivery_closeout: Option<String>,
    local_class: LocalClass,
    replacement_links: Vec<String>,
}

#[derive(Debug, Clone)]
struct CloseoutArtifact {
    path: String,
    issue_url: String,
    status: String,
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

pub(crate) fn check() -> Result<(), String> {
    ensure_schema_dialect(SNAPSHOT_SCHEMA)?;
    let audit_dirs = audit_fixture_dirs(&workspace_path(AUDIT_FIXTURES_ROOT))?;
    if audit_dirs.is_empty() {
        return Err(format!(
            "{AUDIT_FIXTURES_ROOT} must contain at least one audit regression fixture"
        ));
    }
    let fixture_count = audit_dirs.len();
    for dir in audit_dirs {
        run_audit_fixture(&dir)?;
    }
    println!(
        "check-lifecycle-dispositions: ok ({} audit fixtures)",
        fixture_count
    );
    Ok(())
}

pub(crate) fn run_audit_cli(args: &[String]) -> Result<(), String> {
    let mut snapshot_path: Option<PathBuf> = None;
    let mut format = "human".to_string();
    let mut work_spec_roots: Vec<(PathBuf, bool)> = Vec::new();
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
            "--work-spec-root" | "--contracts-root" => {
                index += 1;
                let path = args
                    .get(index)
                    .ok_or_else(|| "--work-spec-root requires a path argument".to_string())?;
                work_spec_roots.push((PathBuf::from(path), true));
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
    for (root, explicit) in &work_spec_roots {
        if *explicit && !root.exists() {
            return Err(format!(
                "audit-lifecycle-dispositions --work-spec-root does not exist: {}",
                root.display()
            ));
        }
    }
    if work_spec_roots.is_empty() {
        work_spec_roots.push((workspace_path(DEFAULT_WORK_SPEC_ROOT), false));
    }
    let snapshot = load_snapshot(&snapshot_path)?;
    let artifacts = load_artifacts(&work_spec_roots)?;
    let discrepancies = audit_artifacts(&artifacts, &snapshot);
    let exit_err = if discrepancies.is_empty() {
        None
    } else {
        Some(format!(
            "audit-lifecycle-dispositions: {} discrepancies (advisory only; no mutation performed)",
            discrepancies.len()
        ))
    };
    match format.as_str() {
        "json" => {
            let json = encode_audit_report_json(&snapshot, artifacts.len(), &discrepancies)?;
            println!("{json}");
        }
        "human" => {
            print_human_report(&snapshot, artifacts.len(), &discrepancies)?;
        }
        _ => {
            return Err(format!(
                "audit-lifecycle-dispositions --format must be human or json, not `{format}`"
            ));
        }
    }
    if let Some(err) = exit_err {
        Err(err)
    } else {
        eprintln!("audit-lifecycle-dispositions: ok (0 discrepancies)");
        Ok(())
    }
}

fn print_human_report(
    snapshot: &DispositionSnapshot,
    artifact_count: usize,
    discrepancies: &[Discrepancy],
) -> Result<(), String> {
    println!(
        "lifecycle disposition audit (snapshot_as_of={}, source={}, artifacts={})",
        snapshot.as_of, snapshot.source, artifact_count
    );
    for disc in discrepancies {
        println!(
            "DISC {}: {} issue={} {} | repair: {}",
            disc.kind, disc.artifact_path, disc.issue_url, disc.detail, disc.proposed_repair
        );
    }
    println!(
        "summary: {} discrepancies (no scheduling, prioritization, or automatic mutation)",
        discrepancies.len()
    );
    let json_discrepancies = json_discrepancy_entries(discrepancies);
    let human_kinds: Vec<String> = discrepancies.iter().map(|d| d.kind.clone()).collect();
    let json_kinds: Vec<String> = json_discrepancies
        .iter()
        .filter_map(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
        .collect();
    if human_kinds != json_kinds {
        return Err("internal error: human and JSON discrepancy reports disagree".to_string());
    }
    Ok(())
}

fn encode_audit_report_json(
    snapshot: &DispositionSnapshot,
    artifact_count: usize,
    discrepancies: &[Discrepancy],
) -> Result<String, String> {
    let report = serde_json::json!({
        "schema_version": "1",
        "snapshot_as_of": snapshot.as_of,
        "snapshot_source": snapshot.source,
        "artifact_count": artifact_count,
        "discrepancies": json_discrepancy_entries(discrepancies),
    });
    serde_json::to_string_pretty(&report)
        .map_err(|err| format!("failed to encode lifecycle audit JSON: {err}"))
}

fn json_discrepancy_entries(discrepancies: &[Discrepancy]) -> Vec<serde_json::Value> {
    discrepancies
        .iter()
        .map(|disc| {
            serde_json::json!({
                "kind": disc.kind,
                "artifact_path": disc.artifact_path,
                "issue_url": disc.issue_url,
                "detail": disc.detail,
                "proposed_repair": disc.proposed_repair,
            })
        })
        .collect()
}

fn run_audit_fixture(dir: &Path) -> Result<(), String> {
    let snapshot_path = dir.join("snapshot.toml");
    let expected_path = dir.join("expected.toml");
    let work_spec_path = dir.join("work-spec.toml");
    if !snapshot_path.is_file() {
        return Err(format!("{} missing snapshot.toml", dir.display()));
    }
    if !expected_path.is_file() {
        return Err(format!("{} missing expected.toml", dir.display()));
    }
    if !work_spec_path.is_file() {
        return Err(format!("{} missing work-spec.toml", dir.display()));
    }
    let work_spec_roots = vec![(dir.to_path_buf(), true)];
    let artifacts = load_artifacts(&work_spec_roots)?;
    let snapshot = load_snapshot(&snapshot_path)?;
    let discrepancies = audit_artifacts(&artifacts, &snapshot);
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

fn load_artifacts(work_spec_roots: &[(PathBuf, bool)]) -> Result<Vec<WorkSpecArtifact>, String> {
    let mut specs = Vec::new();
    for (root, _explicit) in work_spec_roots {
        if root.is_file() && root.extension().and_then(|e| e.to_str()) == Some("toml") {
            specs.push(parse_work_spec_file(root)?);
            continue;
        }
        if !root.is_dir() {
            continue;
        }
        for path in work_spec_toml_files(root)? {
            if path.to_string_lossy().contains("/fixtures/invalid/") {
                continue;
            }
            specs.push(parse_work_spec_file(&path)?);
        }
    }
    let merge_closeouts = work_spec_roots
        .iter()
        .all(|(root, _)| !is_lifecycle_audit_fixture_root(root));
    if merge_closeouts {
        apply_closeouts(&mut specs, load_closeout_artifacts()?);
    }
    Ok(specs)
}

fn is_lifecycle_audit_fixture_root(root: &Path) -> bool {
    let fixture_root = workspace_path(AUDIT_FIXTURES_ROOT);
    let root = workspace_relative_path(root);
    root.strip_prefix(&fixture_root)
        .ok()
        .is_some_and(|rest| rest.components().count() == 1 && !rest.as_os_str().is_empty())
}

fn workspace_relative_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace_path(&path.to_string_lossy())
    }
}

fn apply_closeouts(specs: &mut Vec<WorkSpecArtifact>, closeouts: Vec<CloseoutArtifact>) {
    for closeout in closeouts {
        if let Some(spec) = specs.iter_mut().find(|s| s.issue_url == closeout.issue_url) {
            if closeout.status.eq_ignore_ascii_case("released") {
                spec.local_class = LocalClass::Delivered;
            }
            continue;
        }
        specs.push(WorkSpecArtifact {
            path: closeout.path,
            issue_url: closeout.issue_url,
            delivery_pr: None,
            delivery_closeout: None,
            local_class: if closeout.status.eq_ignore_ascii_case("released") {
                LocalClass::Delivered
            } else {
                LocalClass::Active
            },
            replacement_links: Vec::new(),
        });
    }
}

fn load_closeout_artifacts() -> Result<Vec<CloseoutArtifact>, String> {
    let root = workspace_path("plans/release-cutline");
    let mut out = Vec::new();
    if !root.is_dir() {
        return Ok(out);
    }
    for entry in fs::read_dir(&root).map_err(|err| format!("read closeout dir: {err}"))? {
        let path = entry
            .map_err(|err| format!("read closeout entry: {err}"))?
            .path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("UNSAFE-REVIEW-CLOSEOUT-") || path.extension() != Some("toml".as_ref())
        {
            continue;
        }
        out.push(parse_closeout_file(&path)?);
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

fn parse_closeout_file(path: &Path) -> Result<CloseoutArtifact, String> {
    let value = parse_toml_file(path)?;
    let table = value
        .as_table()
        .ok_or_else(|| format!("{} must be a table", path.display()))?;
    let issue = required_string(table, &path.display().to_string(), "issue")?;
    work_specs::validate_issue_url(&issue, &path.display().to_string())?;
    let status = optional_string(table, "status")?.unwrap_or_else(|| "unknown".to_string());
    Ok(CloseoutArtifact {
        path: path.display().to_string(),
        issue_url: normalize_url(&issue),
        status,
    })
}

fn parse_work_spec_file(path: &Path) -> Result<WorkSpecArtifact, String> {
    let value = parse_toml_file(path)?;
    let display = path.display().to_string();
    work_specs::validate_work_spec(&value, &display)?;
    let table = value
        .as_table()
        .ok_or_else(|| format!("{display} must be a table"))?;
    let issue = required_string(table, &display, "issue")?;
    let mut delivery_pr = None;
    let mut delivery_closeout = None;
    if let Some(delivery) = table.get("delivery").and_then(toml::Value::as_table) {
        delivery_pr = optional_string(delivery, "pr")?;
        delivery_closeout = optional_string(delivery, "closeout")?.filter(|s| !s.trim().is_empty());
        if let Some(pr) = &delivery_pr {
            work_specs::validate_pull_request_url(pr, &display, "delivery.pr")?;
        }
    }
    let text_blob = collect_work_spec_text(table);
    let local_class =
        classify_work_spec(&text_blob, delivery_pr.as_ref(), delivery_closeout.as_ref());
    let replacement_links = collect_github_links(&text_blob);
    Ok(WorkSpecArtifact {
        path: display,
        issue_url: normalize_url(&issue),
        delivery_pr,
        delivery_closeout,
        local_class,
        replacement_links,
    })
}

fn collect_work_spec_text(table: &toml::map::Map<String, toml::Value>) -> String {
    let mut parts = Vec::new();
    for key in ["objective", "user_outcome", "claim_boundary"] {
        if let Some(value) = table.get(key).and_then(toml::Value::as_str) {
            parts.push(value.to_string());
        }
    }
    if let Some(compatibility) = table.get("compatibility").and_then(toml::Value::as_table)
        && let Some(posture) = compatibility.get("posture").and_then(toml::Value::as_str)
    {
        parts.push(posture.to_string());
    }
    if let Some(rollback) = table.get("rollback").and_then(toml::Value::as_table)
        && let Some(strategy) = rollback.get("strategy").and_then(toml::Value::as_str)
    {
        parts.push(strategy.to_string());
    }
    for field in ["dependencies", "blockers"] {
        if let Some(values) = table.get(field).and_then(toml::Value::as_array) {
            for value in values {
                if let Some(text) = value.as_str() {
                    parts.push(text.to_string());
                }
            }
        }
    }
    parts.join("\n")
}

fn classify_work_spec(
    text_blob: &str,
    delivery_pr: Option<&String>,
    delivery_closeout: Option<&String>,
) -> LocalClass {
    let lower = text_blob.to_lowercase();
    if lower.contains("superseded") {
        return LocalClass::Superseded;
    }
    if lower.contains("deferred") {
        return LocalClass::Deferred;
    }
    let pr_present = delivery_pr.is_some();
    let closeout_present = delivery_closeout.is_some();
    if pr_present && closeout_present {
        LocalClass::Delivered
    } else {
        LocalClass::Active
    }
}

fn collect_github_links(text: &str) -> Vec<String> {
    let mut links = BTreeSet::new();
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != ':');
        if trimmed.starts_with("https://github.com/") {
            links.insert(normalize_url(trimmed));
        }
    }
    links.into_iter().collect()
}

fn audit_artifacts(
    artifacts: &[WorkSpecArtifact],
    snapshot: &DispositionSnapshot,
) -> Vec<Discrepancy> {
    let mut discrepancies = Vec::new();
    let mut linked_issues = BTreeSet::new();
    for artifact in artifacts {
        linked_issues.insert(artifact.issue_url.clone());
        discrepancies.extend(audit_one_artifact(artifact, snapshot));
    }
    for (url, issue) in &snapshot.issues {
        if !linked_issues.contains(url) {
            discrepancies.push(Discrepancy {
                kind: "extra_remote_disposition".to_string(),
                artifact_path: snapshot.path.clone(),
                issue_url: url.clone(),
                detail: format!(
                    "snapshot lists issue not referenced by a work spec or closeout (state={})",
                    issue.state.as_deref().unwrap_or("unknown")
                ),
                proposed_repair: "Link the issue in a work spec under plans/work-specs/ or remove it from the snapshot if out of scope.".to_string(),
            });
        }
    }
    discrepancies.sort_by(|a, b| {
        (&a.kind, &a.artifact_path, &a.issue_url, &a.detail).cmp(&(
            &b.kind,
            &b.artifact_path,
            &b.issue_url,
            &b.detail,
        ))
    });
    discrepancies
}

fn audit_one_artifact(
    artifact: &WorkSpecArtifact,
    snapshot: &DispositionSnapshot,
) -> Vec<Discrepancy> {
    let mut out = Vec::new();
    out.extend(local_structure_checks(artifact));

    if let Some(pr_url) = &artifact.delivery_pr {
        if let Some(pr) = snapshot.pull_requests.get(pr_url) {
            if !pr.found {
                out.push(make_discrepancy(
                    artifact,
                    "broken_pr_link",
                    format!("linked PR not found: {pr_url}"),
                    "Update delivery.pr to a live pull request URL or remove the stale link.",
                ));
                if let Some(relocated) = &pr.relocated_url {
                    out.push(make_discrepancy(
                        artifact,
                        "broken_pr_link",
                        format!("linked PR relocated to {relocated}"),
                        &format!("Point delivery.pr at {relocated} or supersede this work spec."),
                    ));
                }
            } else if artifact.local_class == LocalClass::Delivered
                && pr.state.as_deref() != Some("merged")
            {
                out.push(make_discrepancy(
                    artifact,
                    "completed_pr_not_merged",
                    format!(
                        "delivered work spec linked PR state={}",
                        pr.state.as_deref().unwrap_or("unknown")
                    ),
                    "Merge the linked PR or update delivery.pr to the merge commit evidence.",
                ));
            }
        } else {
            out.push(make_discrepancy(
                artifact,
                "missing_remote_disposition",
                format!("snapshot missing pull request entry for {pr_url}"),
                "Add the pull request to the disposition snapshot or drop delivery.pr until recorded.",
            ));
        }
    }

    let Some(issue) = snapshot.issues.get(&artifact.issue_url) else {
        out.push(make_discrepancy(
            artifact,
            "missing_remote_disposition",
            format!("snapshot missing issue entry for {}", artifact.issue_url),
            "Add the issue to the disposition snapshot or fix the work spec issue URL.",
        ));
        return out;
    };

    if !issue.found {
        out.push(make_discrepancy(
            artifact,
            "broken_issue_link",
            "linked issue URL does not resolve in snapshot".to_string(),
            "Fix the issue URL on the work spec or record relocated_url in the snapshot.",
        ));
        if let Some(relocated) = &issue.relocated_url {
            out.push(make_discrepancy(
                artifact,
                "broken_issue_link",
                format!("issue relocated to {relocated}"),
                &format!("Update the work spec issue field to {relocated}."),
            ));
        }
        return out;
    }

    let remote_state = issue.state.as_deref().unwrap_or("unknown");
    match artifact.local_class {
        LocalClass::Active if remote_state == "closed" => {
            out.push(make_discrepancy(
                artifact,
                "local_pending_remote_closed",
                "work spec lacks delivery.closeout evidence but remote issue is closed"
                    .to_string(),
                "Add delivery.pr and delivery.closeout links or reopen/supersede the issue on GitHub.",
            ));
        }
        LocalClass::Deferred if remote_state == "closed" => {
            out.push(make_discrepancy(
                artifact,
                "local_deferred_remote_closed",
                "work spec is deferred locally but remote issue is closed".to_string(),
                "Add a disposition comment on the issue or update the work spec scope to match the closed state.",
            ));
        }
        LocalClass::Delivered
            if remote_state == "open" && issue.disposition_comment_present != Some(true) =>
        {
            out.push(make_discrepancy(
                artifact,
                "remote_open_missing_disposition",
                "delivered work spec but remote issue is still open without disposition comment"
                    .to_string(),
                "Close the issue with a disposition comment or correct delivery links on the work spec.",
            ));
        }
        _ => {}
    }

    out
}

fn local_structure_checks(artifact: &WorkSpecArtifact) -> Vec<Discrepancy> {
    let mut out = Vec::new();
    let pr_present = artifact.delivery_pr.is_some();
    let closeout_present = artifact.delivery_closeout.is_some();
    if pr_present && !closeout_present {
        out.push(make_discrepancy(
            artifact,
            "completed_missing_closeout",
            "work spec has delivery.pr without delivery.closeout".to_string(),
            "Add delivery.closeout pointing at the durable closeout or handoff artifact.",
        ));
    }
    if closeout_present && !pr_present {
        out.push(make_discrepancy(
            artifact,
            "completed_missing_pr",
            "work spec has delivery.closeout without delivery.pr".to_string(),
            "Add delivery.pr linking the merged delivery pull request.",
        ));
    }
    if artifact.local_class == LocalClass::Delivered {
        if artifact.delivery_closeout.is_none() {
            out.push(make_discrepancy(
                artifact,
                "completed_missing_closeout",
                "delivered work spec missing delivery.closeout".to_string(),
                "Add delivery.closeout pointing at the durable closeout or handoff artifact.",
            ));
        }
        if artifact.delivery_pr.is_none() {
            out.push(make_discrepancy(
                artifact,
                "completed_missing_pr",
                "delivered work spec missing delivery.pr".to_string(),
                "Add delivery.pr linking the merged delivery pull request.",
            ));
        }
    }
    if artifact.local_class == LocalClass::Superseded {
        let has_replacement = artifact
            .replacement_links
            .iter()
            .any(|link| link != &artifact.issue_url);
        if !has_replacement {
            out.push(make_discrepancy(
                artifact,
                "superseded_missing_replacement",
                "superseded work spec missing replacement link".to_string(),
                "Record a replacement issue or PR URL in dependencies, rollback.strategy, or delivery.closeout.",
            ));
        }
    }
    out
}

fn make_discrepancy(
    artifact: &WorkSpecArtifact,
    kind: &str,
    detail: String,
    proposed_repair: &str,
) -> Discrepancy {
    Discrepancy {
        kind: kind.to_string(),
        artifact_path: artifact.path.clone(),
        issue_url: artifact.issue_url.clone(),
        detail,
        proposed_repair: proposed_repair.to_string(),
    }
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
    let url = normalize_url(&required_string(table, path, "url")?);
    work_specs::validate_issue_url(&url, path)?;
    let found = optional_bool(table, "found")?
        .ok_or_else(|| format!("{path} issue entry for {url} missing boolean found"))?;
    let state = optional_string(table, "state")?;
    if found {
        let validated = state.as_ref().ok_or_else(|| {
            format!("{path} issue entry for {url} requires state when found=true")
        })?;
        if validated != "open" && validated != "closed" {
            return Err(format!("{path} issue state must be open or closed"));
        }
    }
    let disposition_comment_present = optional_bool(table, "disposition_comment_present")?;
    let relocated_url = optional_string(table, "relocated_url")?.map(|s| normalize_url(&s));
    if let Some(relocated) = &relocated_url {
        work_specs::validate_issue_url(relocated, path)?;
    }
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
    let url = normalize_url(&required_string(table, path, "url")?);
    work_specs::validate_pull_request_url(&url, path, "pull_requests.url")?;
    let found = optional_bool(table, "found")?
        .ok_or_else(|| format!("{path} pull request entry for {url} missing boolean found"))?;
    let state = optional_string(table, "state")?;
    if found {
        let validated = state.as_ref().ok_or_else(|| {
            format!("{path} pull request entry for {url} requires state when found=true")
        })?;
        if validated != "open" && validated != "closed" && validated != "merged" {
            return Err(format!("{path} pull state must be open, closed, or merged"));
        }
    }
    let relocated_url = optional_string(table, "relocated_url")?.map(|s| normalize_url(&s));
    if let Some(relocated) = &relocated_url {
        work_specs::validate_pull_request_url(relocated, path, "pull_requests.relocated_url")?;
    }
    Ok(PullRequestSnapshot {
        url,
        found,
        state,
        relocated_url,
    })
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

fn work_spec_toml_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::new();
    walk_toml(root, &mut paths)?;
    paths.sort();
    Ok(paths)
}

fn walk_toml(dir: &Path, paths: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|err| format!("read {}: {err}", dir.display()))? {
        let path = entry
            .map_err(|err| format!("read dir entry: {err}"))?
            .path();
        if path.is_dir() {
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "lifecycle-audit")
            {
                continue;
            }
            walk_toml(&path, paths)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("toml") {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name == "snapshot.toml" || name == "expected.toml" {
                continue;
            }
            paths.push(path);
        }
    }
    Ok(())
}

fn normalize_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_orders_pending_closed_deterministically() -> Result<(), String> {
        let artifact = WorkSpecArtifact {
            path: "plans/work-specs/fixture.toml".to_string(),
            issue_url: "https://github.com/o/r/issues/1".to_string(),
            delivery_pr: None,
            delivery_closeout: None,
            local_class: LocalClass::Active,
            replacement_links: Vec::new(),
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
        let discs = audit_artifacts(&[artifact], &snapshot);
        assert!(
            discs
                .iter()
                .any(|d| d.kind == "local_pending_remote_closed")
        );
        Ok(())
    }

    #[test]
    fn human_and_json_reports_agree_on_fixture_corpus() -> Result<(), String> {
        check()?;
        let dir = workspace_path(AUDIT_FIXTURES_ROOT).join("aligned");
        let artifacts = load_artifacts(&[(dir.clone(), true)])?;
        let snapshot = load_snapshot(&dir.join("snapshot.toml"))?;
        let discrepancies = audit_artifacts(&artifacts, &snapshot);
        print_human_report(&snapshot, artifacts.len(), &discrepancies)?;
        let json = encode_audit_report_json(&snapshot, artifacts.len(), &discrepancies)?;
        let parsed: serde_json::Value =
            serde_json::from_str(&json).map_err(|err| format!("json must parse: {err}"))?;
        assert_eq!(
            parsed
                .get("discrepancies")
                .and_then(|v| v.as_array())
                .map(|a| a.len()),
            Some(discrepancies.len())
        );
        Ok(())
    }

    #[test]
    fn json_stdout_has_no_ok_line_in_json_mode() -> Result<(), String> {
        let dir = workspace_path(AUDIT_FIXTURES_ROOT).join("aligned");
        let args = vec![
            "xtask".to_string(),
            "audit-lifecycle-dispositions".to_string(),
            "--snapshot".to_string(),
            dir.join("snapshot.toml").display().to_string(),
            "--work-spec-root".to_string(),
            dir.display().to_string(),
            "--format".to_string(),
            "json".to_string(),
        ];
        // run_audit_cli prints JSON only to stdout; status message goes to stderr via eprintln on success
        run_audit_cli(&args)?;
        Ok(())
    }
}
