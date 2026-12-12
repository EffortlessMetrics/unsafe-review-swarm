//! Pin the file listing to Git object IDs. One batch reader serves both
//! endpoints. No path or revision expression is ever sent over its protocol.

use super::{MAX_FILES, SourceText, is_source};
use crate::input::changeset::FileRename;
pub(super) use crate::input::scope_git::Blobs;
use crate::input::scope_git::{git_command, git_listing, index_records};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

pub(super) enum Entry {
    Blob(String),
    NonRegular,
}
pub(super) type Tree = BTreeMap<PathBuf, Entry>;

pub(super) fn index(root: &Path, expected: &str, renames: &[FileRename]) -> Result<Tree, String> {
    let (raw, digest) = index_records(root)?;
    if digest != expected {
        return Err(format!(
            "stale snapshot: index changed from {expected} to {digest}"
        ));
    }
    parse_tree(&raw, true, renames)
}

pub(super) fn commit(
    root: &Path,
    id: Option<&str>,
    renames: &[FileRename],
) -> Result<Tree, String> {
    let Some(id) = id else { return Ok(Tree::new()) };
    let listing = git_listing(
        git_command(root).args(["ls-tree", "-r", "-z", id, "--"]),
        "read snapshot tree",
    )?;
    parse_tree(&listing, false, renames)
}

fn parse_tree(records: &[u8], index: bool, renames: &[FileRename]) -> Result<Tree, String> {
    // A renamed Rust file may have had another extension in the base tree.
    let previous: BTreeSet<_> = renames
        .iter()
        .filter(|rename| super::is_rust_path(&rename.to))
        .map(|rename| rename.from.as_path())
        .collect();
    let mut tree = Tree::new();
    for record in records
        .split(|&byte| byte == 0)
        .filter(|row| !row.is_empty())
    {
        let mut parts = record.splitn(2, |&byte| byte == b'\t');
        let meta = std::str::from_utf8(parts.next().ok_or("missing Git record")?)
            .map_err(|err| format!("invalid Git record header: {err}"))?;
        let raw_name = parts.next().ok_or("invalid Git file record")?;
        let mut fields = meta.split_ascii_whitespace();
        let mode = fields.next().ok_or("missing Git file mode")?;
        let second = fields.next().ok_or("missing Git object field")?;
        let third = fields.next().ok_or("missing Git stage or object id")?;
        if index && third != "0" {
            let name = String::from_utf8_lossy(raw_name);
            return Err(format!(
                "unmerged index entry at {name:?}; no single staged source"
            ));
        }
        // Changed names have already passed the diff's UTF-8 check. An
        // unrelated asset in the index or a tree need not have an encodable name.
        // Retain every Rust source, including unchanged supporting tests.
        let name = match std::str::from_utf8(raw_name) {
            Ok(name) => name,
            Err(_) if !raw_name.ends_with(b".rs") => continue,
            Err(err) => return Err(format!("snapshot path is not UTF-8: {err}")),
        };
        let path = Path::new(name);
        if name.is_empty()
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(format!("rejected snapshot path {name:?}"));
        }
        // A gitlink or symlink can be selected regardless of its suffix.
        // Keep the mode for omission accounting without loading its target.
        let regular = matches!(mode, "100644" | "100755");
        if regular && !is_source(path) && !previous.contains(path) {
            continue;
        }
        let id = if index { second } else { third };
        if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid Git object id".to_string());
        }
        let value = if regular {
            Entry::Blob(id.to_string())
        } else {
            Entry::NonRegular
        };
        if tree.insert(path.to_path_buf(), value).is_some() {
            return Err(format!("ambiguous snapshot path {name:?}"));
        }
        if tree.len() > MAX_FILES {
            return Err(format!("snapshot exceeds {MAX_FILES} source files"));
        }
    }
    Ok(tree)
}

impl Blobs {
    pub(super) fn load(
        &mut self,
        files: &mut SourceText,
        path: &Path,
        id: &str,
    ) -> Result<(), String> {
        let data = self
            .read_blob(id)
            .map_err(|err| format!("read {} from Git object {id}: {err}", path.display()))?;
        files.insert(path, data)
    }
}
