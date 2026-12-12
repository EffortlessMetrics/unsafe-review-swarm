//! Pin the file listing to Git object IDs. One batch reader serves both
//! endpoints. No path or revision expression is ever sent over its protocol.

use super::{MAX_FILES, SourceText, is_source};
use crate::input::changeset::FileRename;
use crate::input::scope_git::{MAX_FILE_BYTES, git_command, git_listing, index_records};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdout, Stdio};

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
    parse_tree(raw.as_bytes(), true, renames)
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
            .map_err(|_| "invalid Git record header")?;
        let raw_name = parts.next().ok_or("invalid Git file record")?;
        // Changed names have already passed the diff's UTF-8 check. An
        // unrelated asset in a commit tree need not have an encodable name.
        // Retain every Rust source, including unchanged supporting tests.
        let name = match std::str::from_utf8(raw_name) {
            Ok(name) => name,
            Err(_) if !index && !raw_name.ends_with(b".rs") => continue,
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
        let mut fields = meta.split_ascii_whitespace();
        let mode = fields.next().ok_or("missing Git file mode")?;
        let second = fields.next().ok_or("missing Git object field")?;
        let third = fields.next().ok_or("missing Git stage or object id")?;
        if index && third != "0" {
            return Err(format!(
                "unmerged index entry at {name:?}; no single staged source"
            ));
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

pub(super) struct Blobs {
    child: Child,
    stdout: BufReader<ChildStdout>,
}

impl Blobs {
    pub(super) fn open(root: &Path) -> Result<Self, String> {
        let mut child = git_command(root)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("start Git blob reader: {err}"))?;
        let stdout = BufReader::new(child.stdout.take().ok_or("missing Git batch output")?);
        Ok(Self { child, stdout })
    }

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

    pub(super) fn finish(mut self) -> Result<(), String> {
        // Child::wait closes stdin first, so Git can process EOF and exit.
        let status = self
            .child
            .wait()
            .map_err(|err| format!("finish reading Git blobs: {err}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("Git blob reader failed ({status})"))
        }
    }

    fn read_blob(&mut self, id: &str) -> Result<Vec<u8>, String> {
        let stdin = self.child.stdin.as_mut().ok_or("missing Git batch input")?;
        writeln!(stdin, "{id}").map_err(|err| err.to_string())?;
        let mut header = String::new();
        self.stdout
            .by_ref()
            .take(128)
            .read_line(&mut header)
            .map_err(|err| err.to_string())?;
        let size = header
            .strip_prefix(id)
            .and_then(|s| s.strip_prefix(" blob "))
            .and_then(|s| s.strip_suffix('\n'))
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or("unavailable blob or invalid Git batch response (no network fetch)")?;
        if size > MAX_FILE_BYTES {
            return Err(format!(
                "blob exceeds the {MAX_FILE_BYTES}-byte input limit"
            ));
        }
        let mut bytes = vec![0; size + 1];
        self.stdout
            .read_exact(&mut bytes)
            .map_err(|err| err.to_string())?;
        if bytes.pop() != Some(b'\n') {
            return Err("truncated Git batch response".to_string());
        }
        Ok(bytes)
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        // Also reap the reader on an oversized blob or truncated response.
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
