//! Explicit baseline authoring. Merge both files by exact counted ID and
//! prepare both replacements before changing the user's existing ledger.

use super::{
    LedgerEntry, LedgerKind, SnapshotCoverage, load_coverage_snapshot, load_ledger_entries,
    looks_like_iso_date,
};
use crate::api::artifact::StagedFile;
use std::collections::BTreeMap;
use std::path::Path;

pub(crate) fn write_baseline(
    ledger_path: &Path,
    snapshot_path: &Path,
    additions: Vec<LedgerEntry>,
    coverage: BTreeMap<String, SnapshotCoverage>,
) -> Result<(), String> {
    for path in [ledger_path, snapshot_path] {
        match path.symlink_metadata() {
            Ok(meta) if !meta.is_file() => {
                return Err(format!("{} must be a regular file", path.display()));
            }
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("inspect {} failed: {err}", path.display()));
            }
            _ => {}
        }
    }
    let mut entries = BTreeMap::new();
    for entry in load_ledger_entries(ledger_path, LedgerKind::Baseline)? {
        if entries.insert(entry.card_id.clone(), entry).is_some() {
            return Err(format!("{} has duplicate card IDs", ledger_path.display()));
        }
    }
    let mut snapshot = load_coverage_snapshot(snapshot_path)?;
    snapshot.retain(|id, _| entries.contains_key(id));
    for entry in additions {
        if [&entry.owner, &entry.reason, &entry.evidence]
            .iter()
            .any(|v| v.trim().is_empty())
        {
            return Err("baseline owner, reason and evidence must be nonempty".to_string());
        }
        if entry
            .review_after
            .as_deref()
            .is_none_or(|date| !looks_like_iso_date(date))
        {
            return Err("baseline review_after must use YYYY-MM-DD".to_string());
        }
        entries.insert(entry.card_id.clone(), entry);
    }
    snapshot.extend(coverage);
    let ledger = StagedFile::write(ledger_path, &ledger_text(&entries), None)?;
    let coverage = StagedFile::write(snapshot_path, &snapshot_text(&snapshot), None)?;
    ledger.commit()?;
    coverage.commit()
}

/// JSON string escapes are valid in TOML basic strings. TOML additionally
/// requires escaping DEL. Keep one key per line, even for multiline input.
fn field(text: &mut String, name: &str, value: &str) {
    let literal = serde_json::Value::String(value.to_string()).to_string();
    text.push_str(name);
    text.push_str(" = ");
    text.push_str(&literal.replace('\u{7f}', "\\u007f"));
    text.push('\n');
}

fn ledger_text(entries: &BTreeMap<String, LedgerEntry>) -> String {
    let mut text = String::from(
        "schema_version = \"0.1\"\npolicy = \"unsafe-review-baseline\"\nowner = \"baseline-init\"\n",
    );
    field(
        &mut text,
        "status",
        if entries.is_empty() {
            "empty"
        } else {
            "active"
        },
    );
    for entry in entries.values() {
        text.push_str("\n[[entries]]\n");
        field(&mut text, "card_id", &entry.card_id);
        if let Some(binding) = &entry.binding {
            field(&mut text, "source_package", &binding.package);
            field(&mut text, "source_file", &binding.file.to_string_lossy());
        }
        field(&mut text, "owner", &entry.owner);
        field(&mut text, "reason", &entry.reason);
        field(&mut text, "evidence", &entry.evidence);
        if let Some(date) = &entry.review_after {
            field(&mut text, "review_after", date);
        }
    }
    text.push('\n');
    text
}

pub(super) fn snapshot_text(entries: &BTreeMap<String, SnapshotCoverage>) -> String {
    let mut text =
        String::from("schema_version = \"0.1\"\npolicy = \"unsafe-review-baseline-snapshot\"\n");
    for (id, cov) in entries {
        text.push_str("\n[[entries]]\n");
        field(&mut text, "card_id", id);
        field(&mut text, "contract_coverage", &cov.contract_coverage);
        field(&mut text, "guard_coverage", &cov.guard_coverage);
        field(&mut text, "test_reach_coverage", &cov.test_reach_coverage);
        field(
            &mut text,
            "witness_receipt_coverage",
            &cov.witness_receipt_coverage,
        );
    }
    text.push('\n');
    text
}
