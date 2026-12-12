use super::write_report;
use crate::command::{Format, InitOptions};
use serde_json::{Value, json};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;

const INIT_SCHEMA_VERSION: &str = "unsafe-review/init/v1";
const WORKFLOW_PATH: &str = ".github/workflows/unsafe-review-first-pr.yml";
const PROPOSAL_FILE: &str = "unsafe-review-init.json";

pub(super) fn run(options: InitOptions) -> Result<(), String> {
    let proposal = build_proposal(&options.root, options.out.as_deref())?;
    let json_text = serde_json::to_string_pretty(&proposal)
        .map_err(|err| format!("failed to render init proposal: {err}"))?;

    if let Some(out_dir) = options.out {
        fs::create_dir_all(&out_dir).map_err(|err| {
            format!(
                "failed to create init proposal directory {}: {err}",
                out_dir.display()
            )
        })?;
        let output = out_dir.join(PROPOSAL_FILE);
        fs::write(&output, format!("{json_text}\n"))
            .map_err(|err| format!("failed to write init proposal {}: {err}", output.display()))?;
        if matches!(&options.format, Format::Json) {
            let _ = writeln!(io::stderr(), "Proposal written: {}", output.display());
        } else {
            write_report(|out| writeln!(out, "Proposal written: {}", output.display()))?;
        }
    }

    match options.format {
        Format::Json => write_report(|out| writeln!(out, "{json_text}")),
        Format::Human => write_report(|out| write_human(out, &proposal)),
        other => Err(format!(
            "unsafe-review init does not support output format {other:?}"
        )),
    }
}

fn build_proposal(root: &Path, out_dir: Option<&Path>) -> Result<Value, String> {
    if !root.is_dir() {
        return Err(format!("init root is not a directory: {}", root.display()));
    }

    let resolved_root = fs::canonicalize(root)
        .map_err(|err| format!("failed to resolve init root {}: {err}", root.display()))?;
    // Inspection always retains the native canonical identity. Windows command
    // spelling must round-trip before it can identify a repository or output.
    let root = resolved_root.as_path();
    let root_text = init_path_text(root).ok().filter(|text| {
        !cfg!(windows) || fs::canonicalize(text).is_ok_and(|candidate| candidate == resolved_root)
    });
    let command_root = root_text.as_deref().map(Path::new);
    let command_path =
        |relative: &str| command_root.and_then(|root| init_path_text(&root.join(relative)).ok());

    let git_root = git_output(root, &["rev-parse", "--show-toplevel"]);
    let git_checkout =
        git_output(root, &["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true");
    let base_ref = detect_base_ref(root);
    let root_arg = root_text.as_deref().map(init_shell_arg);
    let artifact_dir = command_path("target/unsafe-review");
    let badge_dir = command_path("badges");
    let baseline_ledger = command_path("policy/unsafe-review-baseline.toml");
    let baseline_snapshot = command_path("policy/unsafe-review-baseline-snapshot.toml");
    let baseline_command =
        root_arg
            .as_deref()
            .zip(baseline_ledger.as_deref())
            .map(|(root_arg, ledger)| {
                format!(
                    "unsafe-review baseline init --root {root_arg} --out {}",
                    init_shell_arg(ledger)
                )
            });
    let first_pr = base_ref
        .as_deref()
        .zip(root_arg.as_deref())
        .zip(artifact_dir.as_deref())
        .map(|((base, root_arg), artifacts)| {
            format!(
                "unsafe-review pr --root {root_arg} --base {} --out-dir {}",
                init_shell_arg(base),
                init_shell_arg(artifacts)
            )
        });
    let command_prerequisite = root_text.is_none().then_some(
        "The resolved root has no lossless command spelling. Preview paths are display-only; copyable commands and absolute output identities are unavailable. Use a UTF-8 checkout path whose command spelling preserves its filesystem identity for generated handoffs.",
    );
    let first_pr_prerequisite = command_prerequisite.or_else(|| {
        base_ref.is_none().then_some(
            "Provide an explicit --base <ref> or --diff <file> to review this root; no PR command was generated.",
        )
    });
    let shallow =
        git_output(root, &["rev-parse", "--is-shallow-repository"]).as_deref() == Some("true");
    let cargo_manifest = root.join("Cargo.toml").is_file();
    let gitignore = root.join(".gitignore").is_file();
    let workflow_path = root.join(WORKFLOW_PATH);
    let workflow = file_proposal(
        root,
        command_root,
        WORKFLOW_PATH,
        &workflow_content(),
        "A minimal read-only pull-request workflow proposal; replace its action reference only after a verified public release exists.",
    );
    let existing_unsafe_workflows = existing_unsafe_workflows(root);
    let root_writable = writable_directory(root);
    let proposal_output_writable = out_dir.map(writable_parent).unwrap_or(true);

    let mut warnings = Vec::new();
    if let Some(message) = command_prerequisite {
        warnings.push(json!({
            "code": "unrepresentable_path",
            "severity": "warning",
            "message": message,
        }));
    }
    if !git_checkout {
        warnings.push(json!({
            "code": "missing_git",
            "severity": "warning",
            "message": "No Git checkout was detected; the proposed PR workflow needs a repository checkout and a resolvable base ref."
        }));
    }
    if shallow {
        warnings.push(json!({
            "code": "shallow_checkout",
            "severity": "warning",
            "message": "This checkout is shallow. The generated workflow is read-only, but local unsafe-review pr may need an explicit base or deeper history."
        }));
    }
    if git_checkout && base_ref.is_none() {
        warnings.push(json!({
            "code": "missing_base",
            "severity": "warning",
            "message": "No origin/HEAD, origin/main, or origin/master base ref is currently resolvable; use an explicit base for local review."
        }));
    }
    if !cargo_manifest {
        warnings.push(json!({
            "code": "unsupported_layout",
            "severity": "warning",
            "message": "Cargo.toml was not found at the proposal root; confirm this is the Rust workspace root before applying the workflow."
        }));
    }
    if !root_writable {
        warnings.push(json!({
            "code": "root_not_writable",
            "severity": "warning",
            "message": "The proposal root appears unwritable; applying the workflow will require a writable checkout."
        }));
    }
    if out_dir.is_some() && !proposal_output_writable {
        warnings.push(json!({
            "code": "proposal_output_not_writable",
            "severity": "warning",
            "message": "The requested proposal output parent appears unwritable; no proposal file was written."
        }));
    }
    if !existing_unsafe_workflows.is_empty() && !workflow_path.is_file() {
        warnings.push(json!({
            "code": "existing_workflow",
            "severity": "warning",
            "message": "An unsafe-review-like workflow already exists under .github/workflows; review it before adding the proposed workflow.",
            "paths": existing_unsafe_workflows,
        }));
    }
    if workflow["status"] == "conflict" {
        warnings.push(json!({
            "code": "workflow_conflict",
            "severity": "warning",
            "message": "The proposed workflow path already contains different content; init never overwrites it.",
            "path": WORKFLOW_PATH,
        }));
    }

    let policy_dir = root.join("policy");
    let ub_review_files = existing_ub_review_files(root);
    let config_files = existing_config_files(root);
    let ignore_recommendation = if gitignore {
        json!({
            "kind": "ignore",
            "status": "already_covered",
            "path": ".gitignore",
            "recommended_entries": ["target/"],
            "reason": "unsafe-review already respects .gitignore by default; no ignore edit is proposed."
        })
    } else {
        json!({
            "kind": "ignore",
            "status": "review_required",
            "path": ".gitignore",
            "recommended_entries": ["target/"],
            "reason": "The repository has no .gitignore. Review whether generated target artifacts should be ignored; init does not create it."
        })
    };

    Ok(json!({
        "schema_version": INIT_SCHEMA_VERSION,
        "tool": "unsafe-review",
        "mode": "preview_only",
        "writes_repository": false,
        "root": root_text,
        "root_display": root.display().to_string(),
        "repository": {
            "git_root": git_root,
            "cargo_manifest": cargo_manifest,
            "base_ref": base_ref,
            "shallow": shallow,
            "gitignore": gitignore,
            "policy_directory": policy_dir.is_dir(),
            "existing_config_files": config_files,
            "existing_ub_review_files": ub_review_files,
        },
        "proposed_files": [workflow],
        "recommendations": [
            ignore_recommendation,
            {
                "kind": "baseline",
                "status": "explicit_command_required",
                "ledger_path": baseline_ledger,
                "snapshot_path": baseline_snapshot,
                "command": baseline_command,
                "reason": "Baseline creation is separate and must be run from a clean base/default branch after reviewing visible debt; it never labels debt as safe."
            },
            {
                "kind": "badge",
                "status": "optional_snippet",
                "command": root_arg.as_deref().zip(badge_dir.as_deref()).map(|(root_arg, badges)| {
                    format!("unsafe-review badges --root {root_arg} --out {}", init_shell_arg(badges))
                }),
                "snippet": "[![unsafe-review](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2FOWNER%2FREPO%2Fmain%2Fbadges%2Funsafe-review.json)](docs/BADGE_POLICY.md)",
                "reason": "Badge output is a numeric projection of review evidence, not a safety or UB-free claim; replace OWNER/REPO only after choosing a checked-in refresh path."
            },
            {
                "kind": "ub_review",
                "status": "optional_pointer_only",
                "artifact": command_path("target/unsafe-review/unsafe-review-gate.json"),
                "existing_files": ub_review_files,
                "reason": "Pass the canonical gate-manifest artifact to ub-review if that integration is already adopted; init does not duplicate ub-review policy or make it mandatory."
            },
            {
                "kind": "config",
                "status": "no_file_proposed",
                "existing_files": config_files,
                "reason": "This release has no repository config-file contract for these adoption defaults; init keeps workflow inputs and policy ledgers as the visible authorities."
            }
        ],
        "commands": {
            "doctor": root_arg.as_deref().map(|root_arg| format!("unsafe-review doctor --root {root_arg}")),
            "command_prerequisite": command_prerequisite,
            "first_pr": first_pr,
            "first_pr_prerequisite": first_pr_prerequisite,
            "first_pr_artifacts": artifact_dir,
            "review_baseline_separately": baseline_command
        },
        "external_dependencies": [
            {
                "name": "public unsafe-review Action or pinned CLI release",
                "status": "required_before_apply",
                "reason": "The public Action/publish lane is not assumed ready. Reviewers must replace the placeholder with a separately verified release or pinned CLI invocation before applying the workflow."
            }
        ],
        "warnings": warnings,
        "trust_boundary": "static unsafe contract review only; not memory-safety proof, not UB-free status, not Miri-clean status, and not a site-execution claim unless a matching witness receipt says so.",
        "non_claims": [
            "init does not edit source or apply a workflow",
            "init does not create, accept, or label baseline debt as safe",
            "init does not post comments, run witnesses, or enforce blocking policy",
            "init does not prove the generated public Action is currently published"
        ]
    }))
}

fn init_path_text(path: &Path) -> Result<String, String> {
    let text = path.to_str().ok_or_else(|| {
        format!(
            "init cannot represent this path in a command: {}",
            path.display()
        )
    })?;
    if cfg!(windows) {
        // canonicalize adds the Windows extended-path prefix. Normal drive/UNC
        // spelling is copyable in PowerShell and accepted by Git and the CLI.
        let text = text.strip_prefix(r"\\?\").unwrap_or(text);
        if let Some(unc) = text.strip_prefix("UNC\\") {
            Ok(format!("//{}", unc.replace('\\', "/")))
        } else {
            Ok(text.replace('\\', "/"))
        }
    } else {
        Ok(text.to_string())
    }
}

fn init_shell_arg(value: &str) -> String {
    if !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'.' | b'_' | b'-' | b':')
        })
    {
        value.to_string()
    } else if cfg!(windows) {
        format!("'{}'", value.replace('\'', "''"))
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn file_proposal(
    root: &Path,
    command_root: Option<&Path>,
    relative: &str,
    content: &str,
    reason: &str,
) -> Value {
    let path = root.join(relative);
    let exists = path.exists();
    let existing = fs::read_to_string(&path).ok();
    let status = if !exists {
        "create"
    } else if fs::read_to_string(&path)
        .map(|existing| existing == content)
        .unwrap_or(false)
    {
        "unchanged"
    } else {
        "conflict"
    };
    let rollback = if status == "create" {
        format!("Remove {relative} only if this proposal created it.")
    } else {
        format!("Restore the pre-existing {relative} content if an explicit edit is not wanted.")
    };
    let diff = proposal_diff(relative, existing.as_deref(), content);
    json!({
        "path": relative,
        "absolute_path": command_root.and_then(|root| init_path_text(&root.join(relative)).ok()),
        "exists": exists,
        "status": status,
        "operation": if status == "create" { "create" } else { "review_before_update" },
        "reason": reason,
        "diff": diff,
        "content": content,
        "rollback": rollback,
    })
}

fn proposal_diff(relative: &str, existing: Option<&str>, proposed: &str) -> String {
    if existing == Some(proposed) {
        return String::new();
    }
    let old_path = if existing.is_some() {
        format!("a/{relative}")
    } else {
        "/dev/null".to_string()
    };
    let mut diff = format!("--- {old_path}\n+++ b/{relative}\n");
    if let Some(existing) = existing {
        for line in existing.lines() {
            diff.push('-');
            diff.push_str(line);
            diff.push('\n');
        }
    }
    for line in proposed.lines() {
        diff.push('+');
        diff.push_str(line);
        diff.push('\n');
    }
    diff
}

fn workflow_content() -> String {
    r#"# Generated by unsafe-review init as a preview. Review before applying.

name: unsafe-review-first-pr

on:
  pull_request:
    types: [opened, reopened, synchronize, ready_for_review]
  workflow_dispatch:

permissions:
  contents: read

jobs:
  first_pr_bundle:
    name: unsafe-review advisory packet
    runs-on: ubuntu-latest
    timeout-minutes: 30
    steps:
      - uses: actions/checkout@v6
        with:
          fetch-depth: 100
          persist-credentials: false

      - name: Run unsafe-review
        # Preview placeholder: replace with a verified public release or a
        # pinned CLI invocation before applying this workflow.
        # uses: EffortlessMetrics/unsafe-review@<verified-release-ref>
        with:
          out_dir: target/unsafe-review

      - name: Upload unsafe-review advisory bundle
        if: always()
        uses: actions/upload-artifact@v7
        with:
          name: unsafe-review-first-pr
          path: target/unsafe-review
          if-no-files-found: warn

# Advisory only: no comments, witnesses, source edits, or blocking policy.
"#
    .to_string()
}

fn existing_unsafe_workflows(root: &Path) -> Vec<String> {
    let dir = root.join(".github/workflows");
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_string_lossy().to_string();
            let is_workflow = matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("yml" | "yaml")
            );
            (is_workflow && name.to_ascii_lowercase().contains("unsafe-review")).then_some(name)
        })
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

fn existing_ub_review_files(root: &Path) -> Vec<String> {
    [
        "ub-review.toml",
        ".ub-review.toml",
        ".github/workflows/ub-review.yml",
        ".github/workflows/ub-review.yaml",
    ]
    .into_iter()
    .filter(|relative| root.join(relative).is_file())
    .map(str::to_string)
    .collect()
}

fn existing_config_files(root: &Path) -> Vec<String> {
    [
        "unsafe-review.toml",
        ".unsafe-review.toml",
        ".unsafe-review/config.toml",
    ]
    .into_iter()
    .filter(|relative| root.join(relative).is_file())
    .map(str::to_string)
    .collect()
}

fn detect_base_ref(root: &Path) -> Option<String> {
    let symbolic = git_output(root, &["symbolic-ref", "refs/remotes/origin/HEAD"])
        .and_then(|value| value.strip_prefix("refs/remotes/").map(str::to_string));
    symbolic
        .filter(|reference| git_output(root, &["rev-parse", "--verify", reference]).is_some())
        .or_else(|| {
            ["origin/main", "origin/master"]
                .into_iter()
                .find(|reference| git_output(root, &["rev-parse", "--verify", reference]).is_some())
                .map(str::to_string)
        })
}

fn git_output(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_string();
    (!value.is_empty()).then_some(value)
}

fn writable_directory(path: &Path) -> bool {
    let Some(existing) = nearest_existing(path) else {
        return false;
    };
    fs::metadata(existing)
        .map(|metadata| !metadata.permissions().readonly())
        .unwrap_or(false)
}

fn writable_parent(path: &Path) -> bool {
    writable_directory(path)
}

fn nearest_existing(path: &Path) -> Option<PathBuf> {
    let mut current = path;
    loop {
        if current.exists() {
            return Some(current.to_path_buf());
        }
        current = current.parent()?;
    }
}

fn write_human(writer: &mut dyn io::Write, proposal: &Value) -> io::Result<()> {
    writeln!(writer, "unsafe-review init")?;
    writeln!(writer, "Mode: preview-only; repository changes: none")?;
    writeln!(
        writer,
        "Root: {}",
        proposal["root"]
            .as_str()
            .unwrap_or_else(|| { proposal["root_display"].as_str().unwrap_or("(unavailable)") })
    )?;
    writeln!(writer)?;
    writeln!(writer, "Proposed files:")?;
    if let Some(files) = proposal["proposed_files"].as_array() {
        for file in files {
            writeln!(
                writer,
                "- {} [{}]",
                file["path"].as_str().unwrap_or("unknown"),
                file["status"].as_str().unwrap_or("unknown")
            )?;
            writeln!(
                writer,
                "  reason: {}",
                file["reason"].as_str().unwrap_or("")
            )?;
            writeln!(
                writer,
                "  rollback: {}",
                file["rollback"].as_str().unwrap_or("")
            )?;
            writeln!(writer, "  diff:")?;
            if let Some(diff) = file["diff"].as_str() {
                if diff.is_empty() {
                    writeln!(writer, "    (no change)")?;
                } else {
                    for line in diff.lines() {
                        writeln!(writer, "    {line}")?;
                    }
                }
            }
            writeln!(writer, "  proposed content:")?;
            if let Some(content) = file["content"].as_str() {
                for line in content.lines() {
                    writeln!(writer, "    {line}")?;
                }
            }
        }
    }
    writeln!(writer)?;
    writeln!(writer, "Commands:")?;
    if let Some(command) = proposal["commands"]["doctor"].as_str() {
        writeln!(writer, "- Doctor: {command}")?;
    } else {
        writeln!(
            writer,
            "- Doctor: unavailable. {}",
            proposal["commands"]["command_prerequisite"]
                .as_str()
                .unwrap_or("")
        )?;
    }
    if let Some(command) = proposal["commands"]["first_pr"].as_str() {
        writeln!(writer, "- First PR: {command}")?;
    } else {
        writeln!(
            writer,
            "- First PR: requires input. {}",
            proposal["commands"]["first_pr_prerequisite"]
                .as_str()
                .unwrap_or("")
        )?;
    }
    if let Some(command) = proposal["commands"]["review_baseline_separately"].as_str() {
        writeln!(writer, "- Baseline (separate, explicit): {command}")?;
    } else {
        writeln!(
            writer,
            "- Baseline (separate, explicit): unavailable. {}",
            proposal["commands"]["command_prerequisite"]
                .as_str()
                .unwrap_or("")
        )?;
    }
    writeln!(writer)?;
    writeln!(writer, "Recommendations:")?;
    if let Some(recommendations) = proposal["recommendations"].as_array() {
        for recommendation in recommendations {
            writeln!(
                writer,
                "- {} [{}]: {}",
                recommendation["kind"].as_str().unwrap_or("unknown"),
                recommendation["status"].as_str().unwrap_or("unknown"),
                recommendation["reason"].as_str().unwrap_or("")
            )?;
            if let Some(command) = recommendation["command"].as_str() {
                writeln!(writer, "  command: {command}")?;
            }
            if let Some(snippet) = recommendation["snippet"].as_str() {
                writeln!(writer, "  snippet: {snippet}")?;
            }
            if let Some(artifact) = recommendation["artifact"].as_str() {
                writeln!(writer, "  artifact: {artifact}")?;
            }
        }
    }
    writeln!(writer)?;
    writeln!(writer, "External dependencies:")?;
    if let Some(dependencies) = proposal["external_dependencies"].as_array() {
        for dependency in dependencies {
            writeln!(
                writer,
                "- {} [{}]: {}",
                dependency["name"].as_str().unwrap_or("unknown"),
                dependency["status"].as_str().unwrap_or("unknown"),
                dependency["reason"].as_str().unwrap_or("")
            )?;
        }
    }
    writeln!(writer)?;
    writeln!(writer, "Warnings:")?;
    if let Some(warnings) = proposal["warnings"].as_array() {
        if warnings.is_empty() {
            writeln!(writer, "- none detected")?;
        } else {
            for warning in warnings {
                writeln!(writer, "- [{}] {}", warning["code"], warning["message"])?;
            }
        }
    }
    writeln!(writer)?;
    writeln!(writer, "Trust boundary: {}", proposal["trust_boundary"])?;
    writeln!(
        writer,
        "Review the JSON proposal for complete fields, recommendations, and non-claims before applying anything."
    )
}

#[cfg(test)]
mod tests {
    use super::{WORKFLOW_PATH, build_proposal, workflow_content};
    use std::path::Path;

    #[test]
    fn workflow_is_read_only_and_requires_release_review() {
        let workflow = workflow_content();
        assert!(workflow.contains("permissions:\n  contents: read"));
        assert!(workflow.contains("<verified-release-ref>"));
        assert!(workflow.contains("if: always()"));
        assert!(!workflow.contains("contents: write"));
        assert!(!workflow.contains("cargo install"));
    }

    #[test]
    fn proposal_does_not_write_repository_files() -> Result<(), String> {
        let proposal = build_proposal(Path::new("."), None)?;
        assert_eq!(proposal["mode"], "preview_only");
        assert_eq!(proposal["writes_repository"], false);
        assert_eq!(proposal["proposed_files"][0]["path"], WORKFLOW_PATH);
        Ok(())
    }
}
