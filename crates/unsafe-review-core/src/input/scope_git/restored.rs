//! A staged deletion or move can leave its old path present but untracked.
//! Git's HEAD-to-worktree diff doesn't see those bytes. Compare them to
//! their old blobs before counting the final changes or applying a cap.

use super::{Blobs, NameStatusRow, git_command, git_listing, git_output, read_worktree_file};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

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
        if (!filemode || same_mode(&root.join(path), mode)?) && bytes == reader.read_blob(id)? {
            same.insert(path.to_path_buf());
        }
    }
    reader.finish()?;
    Ok(same)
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
