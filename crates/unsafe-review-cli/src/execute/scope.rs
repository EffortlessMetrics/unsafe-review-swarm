//! Read-only `scope` command: name the source state a review would analyze,
//! without running the analysis.
//!
//! Output is an identity record only: scope kind, pinning Git identities,
//! included/omitted files, completeness, and the subject digest. It carries
//! no safety, coverage, or cleanliness claim. The configuration envelope
//! projection belongs to the environment-identity slice (#2318).

use crate::command::{Format, ScopeOptions, ScopeSelect};
use unsafe_review_core::{LocalScope, LocalSourceSnapshot, render_changeset_human};

pub(crate) fn run(options: &ScopeOptions) -> Result<(), String> {
    let selected = if matches!(options.scope, ScopeSelect::CommitRange) {
        let base = options
            .base
            .clone()
            .ok_or_else(|| "commit range scope requires a base commit/ref".to_string())?;
        LocalScope::CommitRange {
            base,
            head: options.head.clone().unwrap_or_else(|| "HEAD".into()),
        }
    } else {
        super::work::local_scope(&options.scope)?
    };
    let snapshot = LocalSourceSnapshot::acquire(&options.root, selected)?;
    let set = snapshot.change_set();
    let rendered = match options.format {
        Format::Human => render_changeset_human(set),
        Format::Json => {
            let combined = serde_json::json!({ "changeset": set });
            serde_json::to_string_pretty(&combined)
                .map_err(|err| format!("serialize scope output failed: {err}"))?
        }
        _ => return Err("unsupported scope format; scope projects `human` and `json` only".into()),
    };
    snapshot.verify_current()?;
    super::write_report(|out| writeln!(out, "{rendered}"))
}
