//! Git index identity and the corresponding staged file population.
use super::{NameStatusRow, diff_name_status, git_output};
use crate::sha256_hex_of;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

// Without auto-refresh, --name-status may report a stat-only change even
// when the file matches the requested base (including staged edits undone
// on disk). Ask for content comparisons only on working diffs with M rows.
// A mode-only change has a 0/0 row. A stat-only change has no row at all.
pub(super) fn verify_modifications(
    root: &Path,
    base: &[&str],
    rows: &mut Vec<NameStatusRow>,
) -> Result<(), String> {
    let mut args = vec![
        "diff",
        "--numstat",
        "--no-renames",
        "--diff-filter=M",
        "-z",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
    ];
    args.extend(base);
    args.push("--");
    let listing = git_output(root, &args, "verify working modifications")?;
    let mut changed = BTreeSet::new();
    for record in listing.split_terminator('\0') {
        // With rename detection disabled every row has exactly two count
        // fields followed by a single path, which can itself contain tabs.
        let name = record
            .splitn(3, '\t')
            .nth(2)
            .filter(|name| !name.is_empty())
            .ok_or("malformed git diff --numstat record")?;
        if !record.starts_with("-\t-\t") || binary_changed(root, base, name)? {
            changed.insert(Path::new(name));
        }
    }
    rows.retain(|row| row.status != 'M' || changed.remove(row.path.as_path()));
    if !changed.is_empty() {
        return Err("working file list changed during discovery. Re-run the command.".into());
    }
    Ok(())
}

// Git prints -/- counts for binary paths even on a mere stat mismatch.
// A normal patch emits nothing for equal bytes and modes. Check only for
// output, never parse the patch or accept pathspec syntax from the path.
fn binary_changed(root: &Path, base: &[&str], name: &str) -> Result<bool, String> {
    let mut command = super::git_command(root);
    command
        .args([
            "--literal-pathspecs",
            "diff",
            "--patch",
            "--no-renames",
            "--diff-filter=M",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
        ])
        .args(base)
        .args(["--", name]);
    Ok(!super::bounded_output(&mut command, "verify binary change")?.is_empty())
}

/// Hash the NUL-delimited stage records and any intent-to-add flags without
/// writing Git objects or refreshing the index. This includes conflict stages.
pub fn discover_index_state(toplevel: &Path) -> Result<String, String> {
    Ok(index_records(toplevel)?.1)
}

// Git prints the same ls-files record for a real staged empty file and for
// an intent-to-add placeholder. Compare Git's two index views without rename
// heuristics, which would otherwise pair paths differently between passes.
// A deletion at a path re-added with -N can change status, not just vanish.
fn intent_paths(root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let view = |flag| diff_name_status(root, true, &["--no-renames", "--diff-filter=ADMT", flag]);
    let visible = view("--ita-visible-in-index")?;
    let staged = view("--ita-invisible-in-index")?;
    if visible == staged {
        return Ok(BTreeSet::new());
    }
    let mut delta = BTreeSet::new();
    for row in visible.into_iter().chain(staged) {
        let entry = (row.path, row.status);
        if !delta.remove(&entry) {
            delta.insert(entry);
        }
    }
    Ok(delta.into_iter().map(|(path, _)| path).collect())
}

pub(crate) fn index_records(root: &Path) -> Result<(String, String), String> {
    let mut records = git_output(root, &["ls-files", "--stage", "-z"], "read index")?;
    let pending = intent_paths(root)?;
    // Preserve Git's NUL framing. An empty record separates any intent names
    // from the stage records and cannot be confused with a file name.
    if pending.is_empty() {
        let digest = format!("index-sha256:{}", sha256_hex_of(records.as_bytes()));
        return Ok((records, digest));
    }
    let mut selected = String::new();
    let mut seen = 0;
    for record in records.split_terminator('\0') {
        let (_, name) = record.split_once('\t').ok_or("invalid Git index record")?;
        if pending.contains(Path::new(name)) {
            seen += 1;
        } else {
            selected.push_str(record);
            selected.push('\0');
        }
    }
    if seen != pending.len() {
        return Err("Git index changed while reading intent-to-add flags".into());
    }
    records.push('\0');
    for path in pending {
        records.push_str(path.to_str().ok_or("non-UTF-8 intent path")?);
        records.push('\0');
    }
    let digest = format!("index-sha256:{}", sha256_hex_of(records.as_bytes()));
    Ok((selected, digest))
}

// Git can materialize a symlink as an ordinary file containing its target
// path. Its index mode still identifies that content as a link, not source.
pub(super) fn link_placeholders(root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let config = git_output(
        root,
        &[
            "config",
            "--bool",
            "--default=true",
            "--get",
            "core.symlinks",
        ],
        "read Git symlink configuration",
    )?;
    if config == "true" {
        return Ok(BTreeSet::new());
    }
    let files = git_output(root, &["ls-files", "--stage", "-z"], "read link modes")?;
    files
        .split_terminator('\0')
        .filter(|record| record.starts_with("120000 "))
        .map(|record| {
            record
                .split_once('\t')
                .map(|(_, path)| PathBuf::from(path))
                .ok_or_else(|| "invalid Git link entry".into())
        })
        .collect()
}
