//! The source inventory and its call index live for a single request. The
//! budget limits retained data, never the files eligible as test evidence.

use super::{is_pure_test_file, visit_test_calls};
use crate::domain::RelatedTest;
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const TEXT_BUDGET: usize = 16 * 1024 * 1024;

pub(crate) struct ReachSources<'a> {
    root: &'a Path,
    paths: &'a [PathBuf],
    budget: usize,
    index: OnceCell<CallIndex<'a>>,
}

#[derive(Default)]
struct CallIndex<'a> {
    by_owner: BTreeMap<String, Vec<RelatedTest>>,
    uncached: Vec<&'a Path>,
}

impl<'a> ReachSources<'a> {
    /// Discovery already applied ignores, file limits and scope selection.
    pub(crate) fn new(root: &'a Path, paths: &'a [PathBuf]) -> Self {
        Self {
            root,
            paths,
            budget: TEXT_BUDGET,
            index: OnceCell::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn initialized(&self) -> bool {
        self.index.get().is_some()
    }

    pub(super) fn related_tests(&self, owner: &str) -> Vec<RelatedTest> {
        let index = self.index.get_or_init(|| self.build_index());
        let mut tests = index.by_owner.get(owner).cloned().unwrap_or_default();
        for &path in &index.uncached {
            let Some(text) = read_test(self.root, path) else {
                continue;
            };
            if !text.contains(owner) {
                continue;
            }
            let mut first = None;
            visit_test_calls(&text, is_pure_test_file(path), |candidate, name, line| {
                if owner == candidate && first.is_none() {
                    first = Some(related_test(path, owner, name, line));
                }
            });
            tests.extend(first);
        }
        if !index.uncached.is_empty() {
            tests.sort_unstable_by(|a, b| Path::new(&a.file).cmp(Path::new(&b.file)));
        }
        tests
    }

    fn build_index(&self) -> CallIndex<'a> {
        let mut index = CallIndex::default();
        let mut remaining = self.budget;
        // Output is in path order, independent of source-first scan priority.
        let mut paths: Vec<_> = self.paths.iter().collect();
        paths.sort_unstable();
        paths.dedup();
        for path in paths {
            let Some(text) = read_test(self.root, path) else {
                continue;
            };
            // Never retain raw source or a partial set of calls for a file.
            let Some((calls, cost)) = file_calls(path, &text, remaining) else {
                index.uncached.push(path);
                continue;
            };
            remaining -= cost;
            for (name, test) in calls {
                index.by_owner.entry(name).or_default().push(test);
            }
        }
        index
    }
}

fn related_test(
    path: &Path,
    owner: &str,
    name: Option<&(String, usize)>,
    line: usize,
) -> RelatedTest {
    let (name, line) = name
        .cloned()
        .unwrap_or_else(|| (format!("calls {owner}"), line));
    RelatedTest {
        name,
        line,
        file: path.to_string_lossy().replace('\\', "/"),
    }
}

/// Charge at least the input size, as for the old source inventory. For
/// very dense input also count the retained keys and locations. This is a
/// payload budget, not a limit on the allocator or transient parsing space.
fn file_calls(
    path: &Path,
    text: &str,
    budget: usize,
) -> Option<(BTreeMap<String, RelatedTest>, usize)> {
    if text.len() > budget {
        return None;
    }
    let mut calls = BTreeMap::new();
    let mut cost = 0_usize;
    visit_test_calls(text, is_pure_test_file(path), |owner, name, line| {
        if cost > budget || calls.contains_key(owner) {
            return;
        }
        let test = related_test(path, owner, name, line);
        cost = cost.saturating_add(
            size_of::<(String, Vec<RelatedTest>, RelatedTest)>()
                + owner.len()
                + test.name.capacity()
                + test.file.capacity(),
        );
        if cost <= budget {
            calls.insert(owner.to_string(), test);
        }
    });
    (cost <= budget).then_some((calls, cost.max(text.len())))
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
    (path.to_string_lossy().contains("test") || text.contains("#[test]")).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::super::tests::write_temp_source;
    use super::*;

    fn paths(root: &Path) -> Result<Vec<PathBuf>, String> {
        crate::input::workspace::discover_rust_files(root, &crate::api::DiscoveryOptions::default())
    }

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
        let files = paths(&root)?;
        let sources = ReachSources::new(&root, &files);
        assert_eq!(sources.lookup(None).0.state, "unknown");
        assert!(sources.index.get().is_none());
        let (_, tests) = sources.lookup(Some("target"));
        assert_eq!(
            tests.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["a", "z"]
        );
        fs::write(root.join("tests/z.rs"), "// second();").map_err(|e| e.to_string())?;
        // A second owner in this request sees the already acquired bytes.
        assert_eq!(sources.lookup(Some("second")).0.state, "owner_reached");
        assert_eq!(
            ReachSources::new(&root, &files)
                .lookup(Some("second"))
                .0
                .state,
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
        let files = paths(&root)?;
        let sources = ReachSources {
            budget: 0,
            ..ReachSources::new(&root, &files)
        };
        let (_, tests) = sources.lookup(Some("target"));
        assert_eq!(
            tests
                .iter()
                .map(|test| test.name.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(
            sources
                .index
                .get()
                .is_some_and(|index| index.uncached.len() == 2 && index.by_owner.is_empty())
        );
        let _ = fs::remove_dir_all(root);
        Ok(())
    }

    #[test]
    fn reach_partial_budget_preserves_path_order_and_first_qualifying_call() -> Result<(), String> {
        let short = "#[test] fn b() { target(); }\n";
        let long = format!(
            "#[test] fn a() {{ first(); target(); }}\n#[test] fn later() {{ target(); }}\n// {}",
            "long input".repeat(200)
        );
        let root = write_temp_source(
            "reach-some-indexed",
            &[("tests/a.rs", &long), ("tests/b.rs", short)],
        )?;
        let files = paths(&root)?;
        let sources = ReachSources {
            budget: 1024,
            ..ReachSources::new(&root, &files)
        };
        let first = sources.lookup(Some("target")).1;
        assert_eq!(
            first,
            ReachSources::new(&root, &files).lookup(Some("target")).1
        );
        assert_eq!(
            first.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(sources.index.get().is_some_and(|index| {
            index.uncached == [Path::new("tests/a.rs")] && index.by_owner.contains_key("target")
        }));
        assert_eq!(sources.lookup(Some("first")).1.len(), 1);
        fs::remove_dir_all(root).map_err(|e| e.to_string())
    }

    #[test]
    fn reach_dense_file_never_commits_an_incomplete_index() -> Result<(), String> {
        let text = "#[test] fn a() { first(); second(); third(); fourth(); fifth(); }";
        let root = write_temp_source("reach-dense", &[("tests/test.rs", text)])?;
        let files = paths(&root)?;
        let sources = ReachSources {
            budget: 256,
            ..ReachSources::new(&root, &files)
        };
        for owner in ["first", "second", "third", "fourth", "fifth"] {
            let tests = sources.lookup(Some(owner)).1;
            assert_eq!(tests.len(), 1, "{owner}");
            assert_eq!(tests[0].name, "a");
        }
        assert!(
            sources
                .index
                .get()
                .is_some_and(|index| { index.uncached.len() == 1 && index.by_owner.is_empty() })
        );
        fs::remove_dir_all(root).map_err(|e| e.to_string())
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
        let files = paths(&root)?;
        let sources = ReachSources {
            budget: 0,
            ..ReachSources::new(&root, &files)
        };
        assert_eq!(sources.lookup(Some("target")).0.state, "unreached");
        assert!(
            sources
                .index
                .get()
                .is_some_and(|index| index.uncached.len() == 1)
        );
        let file = root.join("tests/call.rs");
        fs::remove_file(&file).map_err(|e| e.to_string())?;
        symlink(other.join("tests/call.rs"), &file).map_err(|e| e.to_string())?;
        assert_eq!(
            sources.lookup(Some("target")).1.len(),
            0,
            "file replaced by a link"
        );
        fs::remove_dir_all(root.join("tests")).map_err(|e| e.to_string())?;
        symlink(other.join("tests"), root.join("tests")).map_err(|e| e.to_string())?;
        assert_eq!(
            sources.lookup(Some("target")).1.len(),
            0,
            "parent replaced by a link"
        );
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
        let files = paths(&root)?;
        let sources = ReachSources::new(&root, &files);
        assert_eq!(sources.lookup(Some("target")).0.state, "unreached");
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(other);
        Ok(())
    }
}
