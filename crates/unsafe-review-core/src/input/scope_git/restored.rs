//! A staged deletion or move can leave its old path present but untracked.
//! Git's HEAD-to-worktree diff doesn't see those bytes. Compare them to
//! their old blobs before counting the final changes or applying a cap.

use super::{Blobs, NameStatusRow, git_command, git_listing, git_output, read_worktree_file};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub(in crate::input) fn unchanged_restorations(
    root: &Path,
    head: Option<&str>,
    rows: &[NameStatusRow],
    untracked: &BTreeSet<&PathBuf>,
) -> Result<BTreeSet<PathBuf>, String> {
    let candidates = rows
        .iter()
        .filter(|row| matches!(row.status, 'D' | 'R') && untracked.contains(&row.path))
        .map(|row| row.path.as_path())
        .collect::<BTreeSet<_>>();
    let mut same = BTreeSet::new();
    if candidates.is_empty() {
        return Ok(same);
    }
    let commit = head.ok_or("missing base for restored files")?;
    let listing = git_listing(
        git_command(root).args(["ls-tree", "-r", "-z", commit, "--"]),
        "read original modes of restored files",
    )?;
    let filemode = git_output(
        root,
        &[
            "config",
            "--bool",
            "--default=true",
            "--get",
            "core.filemode",
        ],
        "read Git file mode configuration",
    )? == "true";
    let mut reader = Blobs::open(root)?;
    for record in listing.split(|&byte| byte == 0) {
        // Only names in the already verified diff can be candidates.
        let Ok(record) = std::str::from_utf8(record) else {
            continue;
        };
        let Some((meta, name)) = record.split_once('\t') else {
            continue;
        };
        let path = Path::new(name);
        if !candidates.contains(path) {
            continue;
        }
        let mut fields = meta.split_ascii_whitespace();
        let mode = fields.next().ok_or("missing original file mode")?;
        if !matches!(mode, "100644" | "100755") || fields.next() != Some("blob") {
            continue;
        }
        let id = fields.next().ok_or("missing original blob ID")?;
        let Ok(bytes) = read_worktree_file(root, path)? else {
            continue;
        };
        if filemode && !same_mode(&root.join(path), mode)? {
            continue;
        }
        if bytes == reader.read_blob(id)? || clean_matches(root, name, &bytes, id)? {
            same.insert(path.to_path_buf());
        }
    }
    reader.finish()?;
    Ok(same)
}

// Compare through Git's built-in clean conversion (including text/eol
// and working-tree-encoding) without writing the blob or reopening the
// path. Do not invoke a configured filter driver on an untracked file.
// In that case only raw equality, checked by the caller, cancels a change.
fn clean_matches(root: &Path, name: &str, bytes: &[u8], id: &str) -> Result<bool, String> {
    let attrs = git_listing(
        git_command(root).args(["check-attr", "-z", "--all", "--", name]),
        "read restored path attributes",
    )?;
    // Each triple is path NUL attribute NUL value NUL.
    let mut fields = attrs.split(|&byte| byte == 0);
    while fields.next().is_some_and(|path| !path.is_empty()) {
        let attr = fields.next().ok_or("missing Git attribute")?;
        let value = fields.next().ok_or("missing Git attribute value")?;
        if attr == b"filter" && value != b"unset" {
            return Ok(false);
        }
    }
    let mut child = git_command(root)
        .args(super::filters::driver_overrides(root)?)
        .args(["-c", "core.safecrlf=false", "hash-object", "--stdin"])
        .arg(format!("--path={name}"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("start Git clean comparison: {err}"))?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| "missing Git input".to_string())?;
    input
        .write_all(bytes)
        .map_err(|err| format!("send restored bytes to Git: {err}"))?;
    // Close stdin so hash-object sees EOF even if the bounded wait below
    // has to kill it; the reader join is bounded like the wait so a
    // descendant holding the pipe cannot hang the comparison.
    drop(input);
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "missing Git clean output".to_string())?;
    let out_rx = super::spawn_reader(stdout, 256);
    let status = super::wait_timeout(&mut child, "compare restored bytes")?;
    let (output, _) = super::recv_reader(out_rx, "compare restored bytes")?;
    if !status.success() {
        return Err(format!("Git could not normalize restored file {name:?}"));
    }
    Ok(output.strip_suffix(b"\n") == Some(id.as_bytes()))
}

#[cfg(unix)]
fn same_mode(path: &Path, mode: &str) -> Result<bool, String> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = path
        .symlink_metadata()
        .map_err(|err| format!("read restored mode of {}: {err}", path.display()))?;
    Ok(metadata.is_file() && (metadata.permissions().mode() & 0o100 != 0) == (mode == "100755"))
}

#[cfg(not(unix))]
fn same_mode(_path: &Path, _mode: &str) -> Result<bool, String> {
    // A working file has no Unix execute bit on these platforms.
    Ok(true)
}
