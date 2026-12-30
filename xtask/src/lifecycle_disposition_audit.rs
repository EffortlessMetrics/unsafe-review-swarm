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

#[derive(Debug, Clone)]
struct LoadedArtifacts {
    specs: Vec<WorkSpecArtifact>,
    schema_discrepancies: Vec<Discrepancy>,
}

pub(crate) fn check() -> Result<(), String> {
    ensure_schema_dialect(SNAPSHOT_SCHEMA)?;
    let _ = load_artifacts(&[(workspace_path(DEFAULT_WORK_SPEC_ROOT), false)], false)?;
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
            "--work-spec-root" => {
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
    let loaded = load_artifacts(&work_spec_roots, false)?;
    let discrepancies = merge_discrepancies(
        loaded.schema_discrepancies,
        audit_artifacts(&loaded.specs, &snapshot),
    );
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
            let json = encode_audit_report_json(&snapshot, loaded.specs.len(), &discrepancies)?;
            println!("{json}");
        }
        "human" => {
            print_human_report(&snapshot, loaded.specs.len(), &discrepancies)?;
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
    print!(
        "{}",
        render_human_report(snapshot, artifact_count, discrepancies)?
    );
    Ok(())
}

fn render_human_report(
    snapshot: &DispositionSnapshot,
    artifact_count: usize,
    discrepancies: &[Discrepancy],
) -> Result<String, String> {
    use std::fmt::Write;
    let mut out = String::new();
    writeln!(
        out,
        "lifecycle disposition audit (snapshot_as_of={}, source={}, artifacts={})",
        snapshot.as_of, snapshot.source, artifact_count
    )
    .map_err(|err| err.to_string())?;
    for disc in discrepancies {
        writeln!(
            out,
            "DISC {}: {} issue={} {} | repair: {}",
            disc.kind, disc.artifact_path, disc.issue_url, disc.detail, disc.proposed_repair
        )
        .map_err(|err| err.to_string())?;
    }
    writeln!(
        out,
        "summary: {} discrepancies (no scheduling, prioritization, or automatic mutation)",
        discrepancies.len()
    )
    .map_err(|err| err.to_string())?;
    let json_discrepancies = json_discrepancy_entries(discrepancies);
    let human_kinds: Vec<String> = discrepancies.iter().map(|d| d.kind.clone()).collect();
    let json_kinds: Vec<String> = json_discrepancies
        .iter()
        .filter_map(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_string))
        .collect();
    if human_kinds != json_kinds {
        return Err("internal error: human and JSON discrepancy reports disagree".to_string());
    }
    Ok(out)
}

#[cfg(test)]
fn parse_human_disc_triples(human: &str) -> Result<Vec<(String, String, String)>, String> {
    let mut triples = Vec::new();
    for line in human.lines() {
        let Some(rest) = line.strip_prefix("DISC ") else {
            continue;
        };
        let (kind, rest) = rest
            .split_once(": ")
            .ok_or_else(|| format!("malformed DISC line: {line}"))?;
        let (artifact_path, rest) = rest
            .split_once(" issue=")
            .ok_or_else(|| format!("malformed DISC line: {line}"))?;
        let (body, repair) = rest
            .rsplit_once(" | repair: ")
            .ok_or_else(|| format!("malformed DISC line: {line}"))?;
        let issue_url = body
            .split_once(' ')
            .map(|(issue, _)| issue)
            .ok_or_else(|| format!("malformed DISC issue segment: {line}"))?;
        let _ = issue_url;
        triples.push((
            kind.to_string(),
            artifact_path.to_string(),
            repair.to_string(),
        ));
    }
    Ok(triples)
}

fn merge_discrepancies(
    mut schema: Vec<Discrepancy>,
    mut audit: Vec<Discrepancy>,
) -> Vec<Discrepancy> {
    schema.append(&mut audit);
    schema.sort_by(|a, b| {
        (&a.kind, &a.artifact_path, &a.issue_url, &a.detail).cmp(&(
            &b.kind,
            &b.artifact_path,
            &b.issue_url,
            &b.detail,
        ))
    });
    schema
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
    let mut loaded = load_artifacts(&work_spec_roots, true)?;
    apply_closeouts(&mut loaded.specs, &load_fixture_closeouts(dir)?);
    let snapshot = load_snapshot(&snapshot_path)?;
    let discrepancies = merge_discrepancies(
        loaded.schema_discrepancies,
        audit_artifacts(&loaded.specs, &snapshot),
    );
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

fn load_artifacts(
    work_spec_roots: &[(PathBuf, bool)],
    strict_schema: bool,
) -> Result<LoadedArtifacts, String> {
    let mut specs = Vec::new();
    let mut schema_discrepancies = Vec::new();
    for (root, _explicit) in work_spec_roots {
        if root.is_file() && root.extension().and_then(|e| e.to_str()) == Some("toml") {
            ingest_work_spec_path(root, strict_schema, &mut specs, &mut schema_discrepancies)?;
            continue;
        }
        if !root.is_dir() {
            continue;
        }
        for path in work_spec_toml_files(root)? {
            if path.to_string_lossy().contains("/fixtures/invalid/") {
                continue;
            }
            ingest_work_spec_path(&path, strict_schema, &mut specs, &mut schema_discrepancies)?;
        }
    }
    if work_spec_roots
        .iter()
        .all(|(root, _)| !is_lifecycle_audit_fixture_root(root))
    {
        apply_closeouts(&mut specs, &load_closeout_artifacts()?);
    }
    Ok(LoadedArtifacts {
        specs,
        schema_discrepancies,
    })
}

fn ingest_work_spec_path(
    path: &Path,
    strict_schema: bool,
    specs: &mut Vec<WorkSpecArtifact>,
    schema_discrepancies: &mut Vec<Discrepancy>,
) -> Result<(), String> {
    match parse_work_spec_file(path) {
        Ok(spec) => specs.push(spec),
        Err(err) => {
            if strict_schema {
                return Err(err);
            }
            schema_discrepancies.push(work_spec_schema_discrepancy(path, &err));
        }
    }
    Ok(())
}

fn work_spec_schema_discrepancy(path: &Path, err: &str) -> Discrepancy {
    let artifact_path = path.display().to_string();
    let issue_url = extract_issue_url_best_effort(path).unwrap_or_else(|| "unknown".to_string());
    Discrepancy {
        kind: "work_spec_schema_nonconforming".to_string(),
        artifact_path: artifact_path.clone(),
        issue_url,
        detail: err.to_string(),
        proposed_repair: proposed_repair_for_schema_error(err),
    }
}

fn extract_issue_url_best_effort(path: &Path) -> Option<String> {
    let value = parse_toml_file(path).ok()?;
    let issue = value.as_table()?.get("issue")?.as_str()?;
    if issue.trim().is_empty() {
        return None;
    }
    Some(normalize_url(issue))
}

fn proposed_repair_for_schema_error(err: &str) -> String {
    if err.contains("unknown work-spec field `identity`") {
        return "Remove the unknown `identity` table or fold its fields into allowed work-spec sections.".to_string();
    }
    if err.contains("unknown work-spec field `risks`") || err.contains("[risks]") {
        return "Replace `[risks]` with one or more `[[risk]]` tables (`id`, `mitigation`)."
            .to_string();
    }
    if err.contains("missing required field `risk`") {
        return "Add at least one `[[risk]]` table with `id` and `mitigation`.".to_string();
    }
    if err.contains("missing required field `rollback`") {
        return "Add a `[rollback]` table with a `strategy` string.".to_string();
    }
    if err.contains("integration[") && err.contains("unknown field") {
        return "Remove unknown keys from `[[integration]]` tables or fold them into allowed `surface`/`expected` fields.".to_string();
    }
    if err.contains(".proof must be an array of strings") {
        return "Set each `acceptance[].proof` to an array of proof command strings.".to_string();
    }
    "Repair the work spec so `issue-work-spec.schema.json` validation passes (see `cargo run --locked -p xtask -- check-work-specs` examples).".to_string()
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

fn apply_closeouts(specs: &mut [WorkSpecArtifact], closeouts: &[CloseoutArtifact]) {
    for closeout in closeouts {
        if !closeout.status.eq_ignore_ascii_case("released") {
            continue;
        }
        let Some(spec) = specs.iter_mut().find(|s| s.issue_url == closeout.issue_url) else {
            continue;
        };
        if spec.delivery_closeout.is_none() {
            spec.delivery_closeout = Some(closeout.path.clone());
        }
        spec.local_class =
            classify_work_spec(spec.delivery_pr.as_ref(), spec.delivery_closeout.as_ref());
    }
}

fn load_fixture_closeouts(dir: &Path) -> Result<Vec<CloseoutArtifact>, String> {
    let path = dir.join("closeout.toml");
    if path.is_file() {
        Ok(vec![parse_closeout_file(&path)?])
    } else {
        Ok(Vec::new())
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
        delivery_pr = optional_nonempty_string(delivery, "pr")?;
        delivery_closeout = optional_nonempty_string(delivery, "closeout")?;
        if let Some(pr) = &delivery_pr {
            work_specs::validate_pull_request_url(pr, &display, "delivery.pr")?;
        }
    }
    let local_class = classify_work_spec(delivery_pr.as_ref(), delivery_closeout.as_ref());
    Ok(WorkSpecArtifact {
        path: display,
        issue_url: normalize_url(&issue),
        delivery_pr,
        delivery_closeout,
        local_class,
    })
}

fn classify_work_spec(
    delivery_pr: Option<&String>,
    delivery_closeout: Option<&String>,
) -> LocalClass {
    if delivery_pr.is_some() && delivery_closeout.is_some() {
        LocalClass::Delivered
    } else {
        LocalClass::Active
    }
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

const SNAPSHOT_ROOT_KEYS: &[&str] = &[
    "schema_version",
    "as_of",
    "source",
    "issues",
    "pull_requests",
];
const SNAPSHOT_ISSUE_KEYS: &[&str] = &[
    "url",
    "found",
    "state",
    "disposition_comment_present",
    "relocated_url",
];
const SNAPSHOT_PR_KEYS: &[&str] = &["url", "found", "state", "relocated_url"];

fn parse_issue_snapshot(value: &toml::Value, path: &str) -> Result<IssueSnapshot, String> {
    let table = value
        .as_table()
        .ok_or_else(|| format!("{path} issue entry must be a table"))?;
    reject_unknown_table_keys(table, SNAPSHOT_ISSUE_KEYS, path, "issue entry")?;
    let url = normalize_url(&required_string(table, path, "url")?);
    work_specs::validate_issue_url(&url, path)?;
    let found = optional_bool(table, "found")?
        .ok_or_else(|| format!("{path} issue entry for {url} missing boolean found"))?;
    let state = optional_string(table, "state")?;
    if found && state.is_none() {
        return Err(format!(
            "{path} issue entry for {url} requires state when found=true"
        ));
    }
    if let Some(validated) = state.as_ref()
        && validated != "open"
        && validated != "closed"
    {
        return Err(format!("{path} issue state must be open or closed"));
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
    reject_unknown_table_keys(table, SNAPSHOT_PR_KEYS, path, "pull request entry")?;
    let url = normalize_url(&required_string(table, path, "url")?);
    work_specs::validate_pull_request_url(&url, path, "pull_requests.url")?;
    let found = optional_bool(table, "found")?
        .ok_or_else(|| format!("{path} pull request entry for {url} missing boolean found"))?;
    let state = optional_string(table, "state")?;
    if found && state.is_none() {
        return Err(format!(
            "{path} pull request entry for {url} requires state when found=true"
        ));
    }
    if let Some(validated) = state.as_ref()
        && validated != "open"
        && validated != "closed"
        && validated != "merged"
    {
        return Err(format!("{path} pull state must be open, closed, or merged"));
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
    reject_unknown_table_keys(table, SNAPSHOT_ROOT_KEYS, path, "snapshot")?;
    let schema_version = required_string(table, path, "schema_version")?;
    if schema_version != "1" {
        return Err(format!("{path} schema_version must be 1"));
    }
    let _ = required_string(table, path, "as_of")?;
    let _ = required_string(table, path, "source")?;
    match table.get("issues") {
        None => {}
        Some(value) => {
            let issues = value
                .as_array()
                .ok_or_else(|| format!("{path} issues must be an array when present"))?;
            for issue in issues {
                parse_issue_snapshot(issue, path)?;
            }
        }
    }
    match table.get("pull_requests") {
        None => {}
        Some(value) => {
            let prs = value
                .as_array()
                .ok_or_else(|| format!("{path} pull_requests must be an array when present"))?;
            for pr in prs {
                parse_pull_request_snapshot(pr, path)?;
            }
        }
    }
    Ok(())
}

fn reject_unknown_table_keys(
    table: &toml::map::Map<String, toml::Value>,
    allowed: &[&str],
    path: &str,
    context: &str,
) -> Result<(), String> {
    for key in table.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{path} {context} contains unknown field `{key}`"));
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
            if name == "snapshot.toml" || name == "expected.toml" || name == "closeout.toml" {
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

fn optional_nonempty_string(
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
                return Ok(None);
            }
            Ok(Some(text.to_string()))
        }
    }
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
    use std::process::Command;

    fn fixture_dir(name: &str) -> PathBuf {
        workspace_path(AUDIT_FIXTURES_ROOT).join(name)
    }

    fn xtask_binary_for_subprocess_test() -> Result<PathBuf, String> {
        if let Ok(path) = std::env::var("CARGO_BIN_EXE_xtask") {
            return Ok(PathBuf::from(path));
        }
        let profile = std::env::var("PROFILE").unwrap_or_else(|_| {
            if cfg!(debug_assertions) {
                "debug".to_string()
            } else {
                "release".to_string()
            }
        });
        let bin = workspace_path(&format!("target/{profile}/xtask"));
        if !bin.is_file() {
            return Err(format!(
                "xtask binary not found at {} (build with `cargo test -p xtask` first)",
                bin.display()
            ));
        }
        Ok(bin)
    }

    fn load_fixture_audit(
        name: &str,
    ) -> Result<(DispositionSnapshot, Vec<WorkSpecArtifact>, Vec<Discrepancy>), String> {
        let dir = fixture_dir(name);
        let mut loaded = load_artifacts(&[(dir.clone(), true)], true)?;
        apply_closeouts(&mut loaded.specs, &load_fixture_closeouts(&dir)?);
        let snapshot = load_snapshot(&dir.join("snapshot.toml"))?;
        let discrepancies = merge_discrepancies(
            loaded.schema_discrepancies,
            audit_artifacts(&loaded.specs, &snapshot),
        );
        Ok((snapshot, loaded.specs, discrepancies))
    }

    #[test]
    fn audit_orders_pending_closed_deterministically() -> Result<(), String> {
        let artifact = WorkSpecArtifact {
            path: "plans/work-specs/fixture.toml".to_string(),
            issue_url: "https://github.com/o/r/issues/1".to_string(),
            delivery_pr: None,
            delivery_closeout: None,
            local_class: LocalClass::Active,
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
    fn default_work_spec_tree_loads_without_aborting_on_schema_drift() -> Result<(), String> {
        let loaded = load_artifacts(&[(workspace_path(DEFAULT_WORK_SPEC_ROOT), false)], false)?;
        assert!(
            !loaded.specs.is_empty(),
            "expected at least one conforming work spec under the default root"
        );
        let expected: BTreeMap<&str, &str> = BTreeMap::from([
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-1891-PR1.toml",
                "Replace `[risks]` with one or more `[[risk]]` tables (`id`, `mitigation`).",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-1908-PR1.toml",
                "Remove the unknown `identity` table or fold its fields into allowed work-spec sections.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-1908-PR2.toml",
                "Remove the unknown `identity` table or fold its fields into allowed work-spec sections.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-1909-PR1.toml",
                "Replace `[risks]` with one or more `[[risk]]` tables (`id`, `mitigation`).",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-1909-PR2.toml",
                "Replace `[risks]` with one or more `[[risk]]` tables (`id`, `mitigation`).",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-1909-PR3.toml",
                "Replace `[risks]` with one or more `[[risk]]` tables (`id`, `mitigation`).",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2224-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2224-PR2.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2226-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2227-ROLE-COUNTS.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2230-NEW-GAP-SCOPE.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2232-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2285-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2288-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2289-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2290-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2291-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2292-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
            (
                "plans/work-specs/UNSAFE-REVIEW-WORK-2293-PR1.toml",
                "Add at least one `[[risk]]` table with `id` and `mitigation`.",
            ),
        ]);

        let schema_violations: Vec<_> = loaded
            .schema_discrepancies
            .iter()
            .filter(|d| d.kind == "work_spec_schema_nonconforming")
            .collect();
        let observed: BTreeMap<String, String> = schema_violations
            .iter()
            .map(|d| {
                (
                    repo_relative_artifact_path(&d.artifact_path),
                    d.proposed_repair.clone(),
                )
            })
            .collect();

        assert_eq!(
            expected.len(),
            19,
            "round-4 review pins exactly 19 top-level schema drifts"
        );
        for (path, repair) in expected {
            assert_eq!(
                observed.get(path),
                Some(&repair.to_string()),
                "proposed_repair mismatch for {path}"
            );
        }
        Ok(())
    }

    fn repo_relative_artifact_path(artifact_path: &str) -> String {
        let path = Path::new(artifact_path);
        let root = workspace_path("");
        path.strip_prefix(&root)
            .map(|p| p.display().to_string().replace('\\', "/"))
            .unwrap_or_else(|_| artifact_path.replace('\\', "/"))
    }

    #[test]
    fn examples_work_specs_still_parse_for_audit() -> Result<(), String> {
        let root = workspace_path("plans/work-specs/examples");
        for path in work_spec_toml_files(&root)? {
            parse_work_spec_file(&path)?;
        }
        Ok(())
    }

    #[test]
    fn released_closeout_does_not_create_orphan_artifacts() -> Result<(), String> {
        let closeout = CloseoutArtifact {
            path: "plans/release-cutline/UNSAFE-REVIEW-CLOSEOUT-1925.toml".to_string(),
            issue_url: "https://github.com/EffortlessMetrics/unsafe-review-swarm/issues/1925"
                .to_string(),
            status: "released".to_string(),
        };
        let mut specs = Vec::new();
        apply_closeouts(&mut specs, &[closeout]);
        assert!(specs.is_empty());
        Ok(())
    }

    #[test]
    fn released_closeout_enriches_closeout_path_without_forcing_delivered() -> Result<(), String> {
        let mut specs = vec![WorkSpecArtifact {
            path: "plans/work-specs/sample.toml".to_string(),
            issue_url: "https://github.com/EffortlessMetrics/unsafe-review-swarm/issues/1880"
                .to_string(),
            delivery_pr: Some(
                "https://github.com/EffortlessMetrics/unsafe-review-swarm/pull/1".to_string(),
            ),
            delivery_closeout: None,
            local_class: LocalClass::Active,
        }];
        let closeout = CloseoutArtifact {
            path: "plans/release-cutline/UNSAFE-REVIEW-CLOSEOUT-1880.toml".to_string(),
            issue_url: "https://github.com/EffortlessMetrics/unsafe-review-swarm/issues/1880"
                .to_string(),
            status: "released".to_string(),
        };
        apply_closeouts(&mut specs, &[closeout]);
        assert_eq!(specs.len(), 1);
        assert_eq!(
            specs[0].delivery_closeout.as_deref(),
            Some("plans/release-cutline/UNSAFE-REVIEW-CLOSEOUT-1880.toml")
        );
        assert_eq!(specs[0].local_class, LocalClass::Delivered);
        Ok(())
    }

    #[test]
    fn validate_snapshot_rejects_unknown_root_field() -> Result<(), String> {
        let value = parse_toml_file_str(
            "schema_version = \"1\"\nas_of = \"2026-01-01\"\nsource = \"test\"\nunexpected = true",
        )?;
        match validate_snapshot(&value, "snap.toml") {
            Err(err) if err.contains("unknown field") => Ok(()),
            Err(err) => Err(format!("unexpected error: {err}")),
            Ok(()) => Err("expected validate_snapshot to fail".to_string()),
        }
    }

    #[test]
    fn validate_snapshot_rejects_non_array_issues() -> Result<(), String> {
        let value = parse_toml_file_str(
            "schema_version = \"1\"\nas_of = \"2026-01-01\"\nsource = \"test\"\nissues = \"not-an-array\"",
        )?;
        match validate_snapshot(&value, "snap.toml") {
            Err(err) if err.contains("issues must be an array") => Ok(()),
            Err(err) => Err(format!("unexpected error: {err}")),
            Ok(()) => Err("expected validate_snapshot to fail".to_string()),
        }
    }

    #[test]
    fn validate_snapshot_allows_optional_state_when_issue_not_found() -> Result<(), String> {
        let value = parse_toml_file_str(
            "schema_version = \"1\"\nas_of = \"2026-01-01\"\nsource = \"test\"\n\n[[issues]]\nurl = \"https://github.com/EffortlessMetrics/unsafe-review-swarm/issues/1\"\nfound = false\nstate = \"open\"",
        )?;
        validate_snapshot(&value, "snap.toml")
    }

    #[test]
    fn validate_snapshot_rejects_invalid_issue_state_when_not_found() -> Result<(), String> {
        let value = parse_toml_file_str(
            "schema_version = \"1\"\nas_of = \"2026-01-01\"\nsource = \"test\"\n\n[[issues]]\nurl = \"https://github.com/EffortlessMetrics/unsafe-review-swarm/issues/1\"\nfound = false\nstate = \"merged\"",
        )?;
        match validate_snapshot(&value, "snap.toml") {
            Err(err) if err.contains("issue state must be open or closed") => Ok(()),
            Err(err) => Err(format!("unexpected error: {err}")),
            Ok(()) => Err("expected validate_snapshot to fail".to_string()),
        }
    }

    #[test]
    fn human_and_json_reports_agree_on_discrepancy_fixture() -> Result<(), String> {
        let (snapshot, artifacts, discrepancies) =
            load_fixture_audit("completed-missing-closeout")?;
        assert!(!discrepancies.is_empty());
        let human = render_human_report(&snapshot, artifacts.len(), &discrepancies)?;
        let human_triples = parse_human_disc_triples(&human)?;
        let json = encode_audit_report_json(&snapshot, artifacts.len(), &discrepancies)?;
        let parsed: serde_json::Value =
            serde_json::from_str(&json).map_err(|err| format!("json must parse: {err}"))?;
        let entries = parsed
            .get("discrepancies")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "json discrepancies must be an array".to_string())?;
        assert_eq!(human_triples.len(), entries.len());
        for ((kind, path, repair), entry) in human_triples.iter().zip(entries.iter()) {
            assert_eq!(
                entry.get("kind").and_then(|v| v.as_str()),
                Some(kind.as_str())
            );
            assert_eq!(
                entry.get("artifact_path").and_then(|v| v.as_str()),
                Some(path.as_str())
            );
            assert_eq!(
                entry.get("proposed_repair").and_then(|v| v.as_str()),
                Some(repair.as_str())
            );
        }
        Ok(())
    }

    #[test]
    fn json_stdout_has_no_ok_line_in_json_mode() -> Result<(), String> {
        let dir = fixture_dir("aligned");
        let xtask_bin = xtask_binary_for_subprocess_test()?;
        let output = Command::new(&xtask_bin)
            .current_dir(workspace_path("."))
            .args([
                "audit-lifecycle-dispositions",
                "--snapshot",
                &dir.join("snapshot.toml").display().to_string(),
                "--work-spec-root",
                &dir.display().to_string(),
                "--format",
                "json",
            ])
            .output()
            .map_err(|err| format!("failed to run xtask: {err}"))?;
        let stdout = String::from_utf8(output.stdout)
            .map_err(|err| format!("xtask stdout was not utf-8: {err}"))?;
        let stderr = String::from_utf8(output.stderr)
            .map_err(|err| format!("xtask stderr was not utf-8: {err}"))?;
        serde_json::from_str::<serde_json::Value>(&stdout)
            .map_err(|err| format!("stdout must be valid json: {err}"))?;
        assert!(
            !stdout.contains("audit-lifecycle-dispositions: ok"),
            "status line must not appear on stdout"
        );
        if output.status.success() {
            assert!(stderr.contains("audit-lifecycle-dispositions: ok"));
        }
        Ok(())
    }

    #[test]
    fn lifecycle_audit_fixture_regression() -> Result<(), String> {
        check()
    }

    fn parse_toml_file_str(text: &str) -> Result<toml::Value, String> {
        toml::from_str(text.trim()).map_err(|err| format!("invalid toml: {err}"))
    }
}
