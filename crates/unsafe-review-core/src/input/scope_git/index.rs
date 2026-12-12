//! Git index identity and the corresponding staged file population.
use super::{NameStatusRow, diff_name_status, git_command, git_listing, git_output};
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
    overrides: &[String],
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
        "--ignore-submodules=dirty",
    ];
    args.extend(base);
    args.push("--");
    let bytes = git_listing(
        git_command(root).args(overrides).args(args),
        "verify working modifications",
    )?;
    let mut changed = BTreeSet::new();
    for record in bytes.split(|&byte| byte == 0).filter(|r| !r.is_empty()) {
        // With rename detection disabled every row has exactly two count
        // fields followed by a single path, which can itself contain tabs.
        let name = record
            .splitn(3, |&byte| byte == b'\t')
            .nth(2)
            .filter(|name| !name.is_empty())
            .ok_or("malformed git diff --numstat record")?;
        let name = super::git_path(name)?;
        if !record.starts_with(b"-\t-\t") || binary_changed(root, base, overrides, name)? {
            changed.insert(name);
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
fn binary_changed(
    root: &Path,
    base: &[&str],
    overrides: &[String],
    name: &Path,
) -> Result<bool, String> {
    let mut command = super::git_command(root);
    command
        .args(overrides)
        .args([
            "--literal-pathspecs",
            "diff",
            "--patch",
            "--no-renames",
            "--diff-filter=M",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=dirty",
            "--no-color",
        ])
        .args(base)
        .arg("--")
        .arg(name);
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

pub(crate) fn index_records(root: &Path) -> Result<(Vec<u8>, String), String> {
    let mut records = stage_listing(root)?;
    let pending = intent_paths(root)?;
    // Hash the complete raw listing, including unencodable asset names.
    // Only the materialized source inventory excludes intent placeholders.
    if pending.is_empty() {
        let digest = format!("index-sha256:{}", sha256_hex_of(&records));
        return Ok((records, digest));
    }
    let mut selected = Vec::with_capacity(records.len());
    let mut seen = 0;
    for record in records.split_inclusive(|&byte| byte == 0) {
        let (_, name) = stage_entry(&record[..record.len() - 1])?;
        if std::str::from_utf8(name).is_ok_and(|name| pending.contains(Path::new(name))) {
            seen += 1;
        } else {
            selected.extend_from_slice(record);
        }
    }
    if seen != pending.len() {
        return Err("Git index changed while reading intent-to-add flags".into());
    }
    // Empty NUL record separates sorted intent names from the stage listing.
    records.push(0);
    for path in pending {
        records.extend_from_slice(path.to_str().ok_or("non-UTF-8 intent path")?.as_bytes());
        records.push(0);
    }
    let digest = format!("index-sha256:{}", sha256_hex_of(&records));
    Ok((selected, digest))
}

fn stage_listing(root: &Path) -> Result<Vec<u8>, String> {
    git_listing(
        git_command(root).args(["ls-files", "--stage", "-z"]),
        "read index",
    )
}

fn stage_entry(record: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let pos = record
        .iter()
        .position(|&byte| byte == b'\t')
        .ok_or("invalid Git index record")?;
    Ok((&record[..pos], &record[pos + 1..]))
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
    let mut links = BTreeSet::new();
    let files = stage_listing(root)?;
    for record in files
        .split(|&byte| byte == 0)
        .filter(|rec| rec.starts_with(b"120000 "))
    {
        let (_, name) = stage_entry(record)?;
        // Selected paths are validated when parsing the diff.
        if let Ok(path) = std::str::from_utf8(name) {
            links.insert(PathBuf::from(path));
        }
    }
    Ok(links)
}
