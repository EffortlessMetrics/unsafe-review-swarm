//! The test file set belongs to one analysis. Never reuse it across scans.
//! The cap limits retained source bytes, not the files eligible for evidence.

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::domain::{ReachEvidence, RelatedTest};

const TEXT_BUDGET: usize = 16 * 1024 * 1024;

struct TestFile<'a> {
    path: PathBuf,
    text: Option<Cow<'a, str>>,
}

pub(crate) struct ReachSources<'a> {
    root: &'a Path,
    budget: usize,
    files: OnceCell<Vec<TestFile<'a>>>,
    // The test file set belongs to one analysis and does not change during it,
    // so a repeated lookup for the same owner returns the same evidence.
    lookup_cache: RefCell<HashMap<String, (ReachEvidence, Vec<RelatedTest>)>>,
}

impl<'a> ReachSources<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self {
            root,
            budget: TEXT_BUDGET,
            files: OnceCell::new(),
            lookup_cache: RefCell::new(HashMap::new()),
        }
    }

    pub(crate) fn from_snapshot(snapshot: &'a crate::LocalSourceSnapshot) -> Self {
        let files = snapshot
            .sources()
            .iter()
            .filter_map(|(path, text)| {
                if !crate::input::scope_git::is_rust_path(path)
                    || path.iter().any(excluded_dir)
                    || !is_test_source(path, text)
                {
                    return None;
                }
                Some(TestFile {
                    path: path.clone(),
                    text: Some(Cow::Borrowed(text.as_str())),
                })
            })
            .collect::<Vec<_>>();
        Self {
            files: OnceCell::from(files),
            ..Self::new(&snapshot.change_set().root)
        }
    }

    pub(super) fn cached_lookup(&self, owner: &str) -> Option<(ReachEvidence, Vec<RelatedTest>)> {
        self.lookup_cache.borrow().get(owner).cloned()
    }

    pub(super) fn store_lookup(&self, owner: &str, result: &(ReachEvidence, Vec<RelatedTest>)) {
        self.lookup_cache
            .borrow_mut()
            .insert(owner.to_string(), result.clone());
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&Path, Cow<'_, str>)> {
        let files = self
            .files
            .get_or_init(|| self.discover().unwrap_or_default());
        files.iter().filter_map(|file| {
            let text = match &file.text {
                Some(text) => Cow::Borrowed(text.as_ref()),
                None => Cow::Owned(read_test(self.root, &file.path)?),
            };
            Some((file.path.as_path(), text))
        })
    }

    fn discover(&self) -> std::io::Result<Vec<TestFile<'a>>> {
        let mut paths = Vec::new();
        visit(self.root, Path::new(""), &mut paths)?;
        paths.sort();
        let mut remaining = self.budget;
        let mut files = Vec::new();
        for path in paths {
            let Some(text) = read_test(self.root, &path) else {
                continue;
            };
            let text = remaining.checked_sub(text.capacity()).map(|left| {
                remaining = left;
                Cow::Owned(text)
            });
            files.push(TestFile { path, text });
        }
        Ok(files)
    }
}

fn read_test(root: &Path, path: &Path) -> Option<String> {
    // Directory entries may have been replaced since discovery, particularly
    // when a file outside the retention budget is reopened for another owner.
    let mut full = root.to_path_buf();
    let mut parts = path.iter().peekable();
    while let Some(part) = parts.next() {
        full.push(part);
        let meta = fs::symlink_metadata(&full).ok()?;
        if meta.is_symlink() || (parts.peek().is_none() && !meta.is_file()) {
            return None;
        }
    }
    let text = fs::read_to_string(full).ok()?;
    is_test_source(path, &text).then_some(text)
}

fn is_test_source(path: &Path, text: &str) -> bool {
    path.to_string_lossy().contains("test") || text.contains("#[test]")
}

fn excluded_dir(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(".git" | "target" | ".unsafe-review" | ".rails" | "node_modules")
    )
}

fn visit(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(root.join(dir))? {
        let entry = entry?;
        let name = entry.file_name();
        let rel = dir.join(&name);
        // Never traverse directory links or read a linked file as test evidence.
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if !excluded_dir(&name) {
                visit(root, &rel, out)?;
            }
        } else if kind.is_file() && rel.extension().is_some_and(|ext| ext == "rs") {
            out.push(rel);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::write_temp_source;
    use super::*;

    #[test]
    fn reach_inventory_is_lazy_and_fresh_between_analyses() -> Result<(), String> {
        let root = write_temp_source(
            "reach-cache",
            &[
                ("tests/z.rs", "#[test] fn z() { target(); second(); }"),
                ("src/a.rs", "#[test] fn a() { target(); }"),
                ("tests/comment.rs", "// target();"),
            ],
        )?;
        let sources = ReachSources::new(&root);
        assert_eq!(sources.lookup(None).0.state, "unknown");
        assert!(sources.files.get().is_none());
        let (_, tests) = sources.lookup(Some("target"));
        assert_eq!(
            tests.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["a", "z"]
        );
        fs::write(root.join("tests/z.rs"), "// second();").map_err(|e| e.to_string())?;
        // A second owner in this request sees the already acquired bytes.
        assert_eq!(sources.lookup(Some("second")).0.state, "owner_reached");
        assert_eq!(
            ReachSources::new(&root).lookup(Some("second")).0.state,
            "unreached"
        );
        let _ = fs::remove_dir_all(root);
        Ok(())
    }

    #[test]
    fn reach_lookup_is_memoized_per_owner_within_one_analysis() -> Result<(), String> {
        let root = write_temp_source(
            "reach-memoized",
            &[("tests/z.rs", "#[test] fn z() { target(); }")],
        )?;
        let sources = ReachSources::new(&root);
        let first = sources.lookup(Some("target"));
        assert_eq!(first.0.state, "owner_reached");
        fs::write(root.join("tests/z.rs"), "// target removed").map_err(|e| e.to_string())?;
        // Same analysis, same owner: the memoized result is returned, while a
        // fresh analysis sees the changed file.
        assert_eq!(sources.lookup(Some("target")), first);
        assert_eq!(
            ReachSources::new(&root).lookup(Some("target")).0.state,
            "unreached"
        );
        let _ = fs::remove_dir_all(root);
        Ok(())
    }

    #[test]
    fn reach_budget_never_drops_tests() -> Result<(), String> {
        let root = write_temp_source(
            "reach-budget",
            &[
                ("tests/b.rs", "#[test] fn b() { target(); }"),
                ("src/a.rs", "#[test] fn a() { target(); }"),
            ],
        )?;
        let sources = ReachSources {
            budget: 0,
            ..ReachSources::new(&root)
        };
        assert!(
            sources
                .iter()
                .all(|(_, text)| matches!(text, Cow::Owned(_)))
        );
        assert_eq!(sources.lookup(Some("target")).1.len(), 2);
        let _ = fs::remove_dir_all(root);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn reach_disk_fallback_rechecks_replaced_files_and_directories() -> Result<(), String> {
        use std::os::unix::fs::symlink;
        let root = write_temp_source("reach-replaced", &[("tests/call.rs", "// test")])?;
        let other = write_temp_source(
            "reach-new-link",
            &[("tests/call.rs", "fn t() { target(); }")],
        )?;
        let sources = ReachSources {
            budget: 0,
            ..ReachSources::new(&root)
        };
        assert!(matches!(sources.iter().next(), Some((_, Cow::Owned(_)))));
        let file = root.join("tests/call.rs");
        fs::remove_file(&file).map_err(|e| e.to_string())?;
        symlink(other.join("tests/call.rs"), &file).map_err(|e| e.to_string())?;
        assert_eq!(sources.iter().count(), 0, "file replaced by a link");
        fs::remove_dir_all(root.join("tests")).map_err(|e| e.to_string())?;
        symlink(other.join("tests"), root.join("tests")).map_err(|e| e.to_string())?;
        assert_eq!(sources.iter().count(), 0, "parent replaced by a link");
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(other);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn reach_inventory_skips_links_to_external_tests_and_cycles() -> Result<(), String> {
        use std::os::unix::fs::symlink;
        let root = write_temp_source("reach-link", &[("tests/empty.rs", "")])?;
        let other = write_temp_source(
            "reach-outside",
            &[("tests/call.rs", "fn t() { target(); }")],
        )?;
        for (from, to) in [
            (other.join("tests/call.rs"), "fake.rs"),
            (other.clone(), "linked"),
            (root.clone(), "loop"),
        ] {
            symlink(from, root.join("tests").join(to)).map_err(|e| e.to_string())?;
        }
        let sources = ReachSources::new(&root);
        assert_eq!(sources.lookup(Some("target")).0.state, "unreached");
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(other);
        Ok(())
    }
}
