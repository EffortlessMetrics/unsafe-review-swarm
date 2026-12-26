use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

use tower_lsp_server::ls_types::Uri;

/// A server can attach to an editor with unsaved changes already present.
/// Only compare ordinary workspace source files. Never analyze client text.
pub(super) fn opened_with_edits(root: &Path, uri: &Uri, text: &str) -> bool {
    let Some(path) = super::uri::local_document_path(uri) else {
        return false;
    };
    let Ok(root) = std::path::absolute(root) else {
        return true;
    };
    if path.extension().is_none_or(|ext| ext != "rs") || !path.starts_with(&root) {
        return false;
    }
    // A missing or unreadable source cannot justify using saved diagnostics.
    !matches_saved_text(&root, &path, text).unwrap_or(false)
}

fn matches_saved_text(root: &Path, path: &Path, text: &str) -> std::io::Result<bool> {
    let root = root.canonicalize()?;
    let path = path.canonicalize()?;
    if !path.starts_with(root) || !path.metadata()?.is_file() {
        return Ok(false);
    }
    // Disk may contain one extra carriage return per line. Bound even
    // a concurrently growing file by the size of the supplied buffer.
    let limit = u64::try_from(text.len())
        .unwrap_or(u64::MAX)
        .saturating_mul(2)
        .saturating_add(1);
    let mut disk = String::new();
    std::fs::File::open(path)?
        .take(limit)
        .read_to_string(&mut disk)?;
    Ok(disk.ends_with('\n') == text.ends_with('\n') && disk.lines().eq(text.lines()))
}

#[derive(Default)]
pub(super) struct DocumentStore {
    docs: BTreeMap<Uri, DocumentState>,
    // Single-flight scan. A restored buffer can open and save between
    // the two observations of the document map without changing version.
    withheld_during_scan: Option<BTreeSet<Uri>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DocumentState {
    pub(super) version: i32,
    /// Whether the buffer was already edited on open or has changed since the last save.
    pub(super) unsaved: bool,
}

impl DocumentStore {
    pub(super) fn begin_scan(&mut self) -> BTreeMap<Uri, i32> {
        let mut versions = BTreeMap::new();
        let mut withheld = BTreeSet::new();
        for (uri, document) in &self.docs {
            versions.insert(uri.clone(), document.version);
            if document.unsaved {
                withheld.insert(uri.clone());
            }
        }
        self.withheld_during_scan = Some(withheld);
        versions
    }

    pub(super) fn finish_scan(&mut self) -> Option<BTreeSet<Uri>> {
        self.withheld_during_scan.take()
    }

    fn withhold(&mut self, uri: &Uri) {
        if let Some(withheld) = self.withheld_during_scan.as_mut() {
            withheld.insert(uri.clone());
        }
    }

    pub(super) fn upsert(&mut self, uri: Uri, version: i32, unsaved: bool) {
        if unsaved {
            self.withhold(&uri);
        }
        self.docs.insert(uri, DocumentState { version, unsaved });
    }

    pub(super) fn update_version(&mut self, uri: &Uri, version: i32) {
        if let Some(document) = self.docs.get_mut(uri) {
            document.version = version;
        }
    }

    pub(super) fn set_unsaved(&mut self, uri: &Uri, unsaved: bool) {
        // Neither a change nor a save can vouch for earlier disk bytes.
        self.withhold(uri);
        if let Some(document) = self.docs.get_mut(uri) {
            document.unsaved = unsaved;
        }
    }

    pub(super) fn remove(&mut self, uri: &Uri) -> Option<DocumentState> {
        self.docs.remove(uri)
    }

    pub(super) fn version(&self, uri: &Uri) -> Option<i32> {
        self.docs.get(uri).map(|document| document.version)
    }
}

pub(super) fn clear_uris_for_failure(previous: &mut BTreeSet<Uri>) -> Vec<Uri> {
    let clear_uris = previous.iter().cloned().collect::<Vec<_>>();
    previous.clear();
    clear_uris
}

#[cfg(test)]
mod tests {
    use super::DocumentStore;
    use tower_lsp_server::ls_types::Uri;

    #[test]
    fn document_versions_follow_open_change_and_save_updates()
    -> Result<(), Box<dyn std::error::Error>> {
        let uri: Uri = "file:///workspace/src/lib.rs".parse()?;
        let mut store = DocumentStore::default();

        store.upsert(uri.clone(), 7, false);
        assert_eq!(store.version(&uri), Some(7));

        store.update_version(&uri, 8);
        assert_eq!(store.version(&uri), Some(8));

        store.remove(&uri);
        assert_eq!(store.version(&uri), None);
        Ok(())
    }

    #[test]
    fn saving_an_unopened_document_does_not_fabricate_a_version()
    -> Result<(), Box<dyn std::error::Error>> {
        let uri: Uri = "file:///workspace/src/lib.rs".parse()?;
        let mut store = DocumentStore::default();

        store.update_version(&uri, 3);
        assert_eq!(store.version(&uri), None);
        Ok(())
    }
}
