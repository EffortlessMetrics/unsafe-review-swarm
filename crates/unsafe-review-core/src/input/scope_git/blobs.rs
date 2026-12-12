//! One bounded, read-only Git object reader per batch. Only object IDs
//! from verified index or tree entries can enter the line-based protocol.
use super::{MAX_FILE_BYTES, git_command};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdout, Stdio};

pub(in crate::input) struct Blobs {
    child: Child,
    stdout: BufReader<ChildStdout>,
}

impl Blobs {
    pub(in crate::input) fn open(root: &Path) -> Result<Self, String> {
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

    pub(in crate::input) fn finish(mut self) -> Result<(), String> {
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

    pub(in crate::input) fn read_blob(&mut self, id: &str) -> Result<Vec<u8>, String> {
        if !matches!(id.len(), 40 | 64) || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("invalid Git object ID".into());
        }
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
