//! Read-only review of immutable local source snapshots.
use crate::command::{Format, ScopeSelect, WorkOptions};
use std::path::Path;
use unsafe_review_core::{
    AnalyzeOutput, CardId, ChangeSet, LocalScope, LocalSourceSnapshot, Provenance,
    ScopeCompleteness,
};

use super::{card_lookup, handoff, render_with_format_and_provenance};

/// Maximum files named inline in the scope header before collapsing to a
/// count; the full lists stay in `scope --format json` and the local
/// JSON reports.
const HEADER_PATH_LIMIT: usize = 10;

fn scope_flag(scope: &ScopeSelect) -> &'static str {
    match scope {
        ScopeSelect::Staged => "--staged",
        ScopeSelect::Unstaged => "--unstaged",
        ScopeSelect::Worktree => "--worktree",
        ScopeSelect::CommitRange => "--worktree",
    }
}

fn scope_label(scope: &ScopeSelect) -> &'static str {
    match scope {
        ScopeSelect::Staged => "staged changes (HEAD -> index)",
        ScopeSelect::Unstaged => "unstaged changes (index -> worktree)",
        ScopeSelect::Worktree => "all local changes (HEAD -> worktree)",
        ScopeSelect::CommitRange => "all local changes (HEAD -> worktree)",
    }
}

pub(super) fn local_scope(scope: &ScopeSelect) -> Result<LocalScope, String> {
    match scope {
        ScopeSelect::Staged => Ok(LocalScope::Staged),
        ScopeSelect::Unstaged => Ok(LocalScope::Unstaged),
        ScopeSelect::Worktree => Ok(LocalScope::Worktree),
        ScopeSelect::CommitRange => Err("commit range requires both endpoints".into()),
    }
}

pub(super) fn command_root(set: &ChangeSet) -> Result<String, String> {
    Ok(handoff::shell_arg(&handoff::path_text(&set.root)?))
}

pub(super) fn with_identity(raw: &str, set: &ChangeSet) -> Result<String, String> {
    let mut value: serde_json::Value = serde_json::from_str(raw).map_err(|err| err.to_string())?;
    let object = value.as_object_mut().ok_or("expected a JSON object")?;
    object.insert(
        "changeset".into(),
        serde_json::to_value(set).map_err(|err| err.to_string())?,
    );
    object.insert(
        "receipt_import".into(),
        "excluded_for_local_snapshot".into(),
    );
    serde_json::to_string_pretty(&value).map_err(|err| err.to_string())
}

/// Short display for a digest identity: strip the `kind-sha256:` prefix and
/// keep 12 hex chars. Full values stay in `scope --format json`.
fn short_id(value: &str) -> String {
    let hex = value.split(':').next_back().unwrap_or(value);
    if hex.len() > 12 {
        format!("{}...", &hex[..12])
    } else {
        hex.to_string()
    }
}

fn short_sha(value: &str) -> &str {
    if value.len() > 12 {
        &value[..12]
    } else {
        value
    }
}

fn render_paths<T>(label: &str, files: &[T], name: impl Fn(&T) -> String, out: &mut String) {
    if files.is_empty() {
        return;
    }
    if files.len() <= HEADER_PATH_LIMIT {
        let names = files.iter().map(name).collect::<Vec<_>>();
        out.push_str(&format!("{}: {}\n", label, names.join(", ")));
    } else {
        out.push_str(&format!("{}: {} files\n", label, files.len()));
    }
}

pub(super) fn build_header(scope: &ScopeSelect, set: &ChangeSet) -> String {
    let identities = &set.identities;
    let mut out = String::new();
    let mut identity = format!("scope: {}", set.scope.as_str());
    if let Some(head) = identities.head_commit.as_deref() {
        identity.push_str(&format!(", HEAD {}", short_sha(head)));
    }
    if let Some(index) = identities.index_state.as_deref() {
        identity.push_str(&format!(", index {}", short_id(index)));
    }
    if let Some(worktree) = identities.worktree_digest.as_deref() {
        identity.push_str(&format!(", worktree {}", short_id(worktree)));
    }
    identity.push_str(&format!(", changeset {}", set.digest));
    out.push_str(&identity);
    out.push('\n');
    render_paths(
        "included",
        &set.included_files,
        |file| file.path.display().to_string(),
        &mut out,
    );
    render_paths(
        "omitted (not analyzed)",
        &set.omitted_files,
        |file| format!("{} [{}]", file.path.display(), file.reason.as_str()),
        &mut out,
    );
    if let ScopeCompleteness::Partial { limitations } = &set.completeness {
        for limitation in limitations {
            out.push_str(&format!("scope note: {}\n", limitation.detail));
        }
    }
    if matches!(scope, ScopeSelect::Staged) {
        out.push_str("Source: Git index. Later working edits are excluded.\n");
    }
    out.push_str("Static review only. Local snapshots exclude imported receipts.\n");
    out.push('\n');
    out
}

fn build_footer(
    scope: &ScopeSelect,
    root_display: &str,
    digest: &str,
    output: &AnalyzeOutput,
) -> String {
    let mut out = String::new();
    out.push_str("Next:\n");
    out.push_str(&format!(
        "- recheck this scope: unsafe-review work {} --root {}\n",
        scope_flag(scope),
        root_display
    ));
    for card in output.cards.iter().take(3) {
        out.push_str(&format!(
            "- explain {}: unsafe-review explain --root {} {} --changeset {} {}\n",
            card.id,
            root_display,
            scope_flag(scope),
            digest,
            card.id
        ));
    }
    out.push_str(&format!(
        "- scope identity: unsafe-review scope --root {} {}\n",
        root_display,
        scope_flag(scope)
    ));
    out
}

pub(crate) fn run(options: &WorkOptions) -> Result<(), crate::RunFailure> {
    let tool = crate::RunFailure::Tool;
    let snapshot =
        LocalSourceSnapshot::acquire(&options.root, local_scope(&options.scope).map_err(tool)?)
            .map_err(tool)?;
    let output = snapshot.analyze(options.max_cards).map_err(tool)?;
    let set = snapshot.change_set();
    let mut provenance = Provenance::new_now();
    provenance.root_abs = Some(handoff::path_text(&set.root).map_err(tool)?);
    let rendered = render_with_format_and_provenance(
        &output,
        &options.format,
        options.short,
        Some(&provenance),
    )
    .map_err(tool)?;
    let report = match options.format {
        Format::Human => {
            let mut out = format!("unsafe-review work: {}\n", scope_label(&options.scope));
            out.push_str(&build_header(&options.scope, set));
            out.push_str(&rendered);
            out.push_str(&build_footer(
                &options.scope,
                &command_root(set).map_err(tool)?,
                &set.digest,
                &output,
            ));
            out
        }
        Format::Json => with_identity(&rendered, set).map_err(tool)?,
        _ => return Err(tool("work supports human and JSON output".into())),
    };
    snapshot.verify_current().map_err(tool)?;
    super::write_report(|out| writeln!(out, "{report}")).map_err(tool)
}

/// A local handoff must not fall through to a repo scan or a manual
/// candidate with the same id. Reject a stale command before any output.
pub(super) fn local_card(
    root: &Path,
    id: &str,
    scope: &ScopeSelect,
    expected: Option<&str>,
    format: Format,
) -> Result<(), String> {
    let snapshot = LocalSourceSnapshot::acquire(root, local_scope(scope)?)?;
    let set = snapshot.change_set();
    if let Some(expected) = expected
        && expected != set.digest
    {
        return Err(format!(
            "stale changeset: expected {expected}, found {}. Re-run this local review.",
            set.digest
        ));
    }
    let output = snapshot.analyze(None)?;
    let id = CardId(id.to_string());
    let rendered = if matches!(format, Format::Json) {
        with_identity(&card_lookup::context_packet(&output, &id)?, set)?
    } else {
        format!(
            "{}{}",
            build_header(scope, set),
            card_lookup::explain_text(&output, &id)?
        )
    };
    snapshot.verify_current()?;
    super::write_report(|out| writeln!(out, "{rendered}"))
}
