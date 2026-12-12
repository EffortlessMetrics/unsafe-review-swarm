use super::MAX_FILES;
use crate::input::scope_git::is_rust_path;
use crate::sha256_hex_of;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MAX_BYTES_PER_SIDE: usize = 64 * 1024 * 1024;

#[derive(Default)]
pub(super) struct SourceText {
    pub(super) files: BTreeMap<PathBuf, String>,
    bytes: usize,
}

pub(super) fn is_source(path: &Path) -> bool {
    is_rust_path(path)
        || [
            "Cargo.toml",
            "policy/unsafe-review-baseline.toml",
            "policy/unsafe-review-suppressions.toml",
            "policy/unsafe-review-baseline-snapshot.toml",
        ]
        .iter()
        .any(|name| path == Path::new(name))
}

impl SourceText {
    pub(super) fn insert(&mut self, path: &Path, data: Vec<u8>) -> Result<(), String> {
        if !is_source(path) {
            return Ok(());
        }
        if self.files.len() >= MAX_FILES || data.len() > MAX_BYTES_PER_SIDE - self.bytes {
            return Err(format!(
                "snapshot exceeds {MAX_FILES} files or {MAX_BYTES_PER_SIDE} bytes per side"
            ));
        }
        if data.contains(&0) {
            return Err(format!(
                "snapshot input {} contains binary data (NUL byte)",
                path.display()
            ));
        }
        self.bytes += data.len();
        let text = String::from_utf8(data)
            .map_err(|err| format!("snapshot input {} is not UTF-8: {err}", path.display()))?;
        if self.files.insert(path.to_path_buf(), text).is_some() {
            return Err(format!("duplicate snapshot input {}", path.display()));
        }
        Ok(())
    }

    pub(super) fn digest(&self) -> String {
        // Fixed-width component hashes avoid path/content delimiter ambiguity.
        let mut pairs = String::new();
        for (path, text) in &self.files {
            pairs.push_str(&sha256_hex_of(path.as_os_str().as_encoded_bytes()));
            pairs.push_str(&sha256_hex_of(text.as_bytes()));
        }
        format!("source-sha256:{}", sha256_hex_of(pairs.as_bytes()))
    }
}
