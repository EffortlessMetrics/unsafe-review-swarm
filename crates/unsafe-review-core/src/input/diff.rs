use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Default)]
pub(crate) struct DiffIndex {
    pub(crate) changed_lines: BTreeMap<PathBuf, BTreeSet<usize>>,
    /// Post-image anchors where deletions happened. Proximity queries
    /// (`contains_near`, `contains_added_line`, `contains_in_range`) use
    /// `changed_lines` only; impact analysis unions both.
    pub(crate) deletion_anchors: BTreeMap<PathBuf, BTreeSet<usize>>,
    /// Local source pairs can select the owner affected by a deletion
    /// without marking unchanged lines as added. Absent for external diffs.
    pub(crate) local_owners: BTreeMap<PathBuf, BTreeMap<usize, usize>>,
}

impl DiffIndex {
    pub(crate) fn is_empty(&self) -> bool {
        self.changed_lines.is_empty()
    }

    pub(crate) fn changed_file_count(&self) -> usize {
        self.changed_lines.len()
    }

    pub(crate) fn changed_rust_file_count(&self) -> usize {
        self.changed_lines
            .keys()
            .filter(|path| is_rust_path(path))
            .count()
    }

    pub(crate) fn changed_non_rust_file_count(&self) -> usize {
        self.changed_file_count()
            .saturating_sub(self.changed_rust_file_count())
    }

    pub(crate) fn contains_file(&self, path: &PathBuf) -> bool {
        self.changed_lines.contains_key(path)
    }

    /// Repo-relative paths of changed Rust files in `b/` (post-image) form.
    /// Callers resolve these against the analysis root; paths with no file
    /// under the root are unanalyzable and must be reported, never silently
    /// skipped.
    pub(crate) fn rust_paths(&self) -> impl Iterator<Item = &PathBuf> {
        self.changed_lines.keys().filter(|path| is_rust_path(path))
    }

    /// Split changed paths missing from the root into innocent absences
    /// (wrong tree: fail-closed candidates) and hostile refusals (traversal,
    /// absolute, or symlink-escaping paths: never resolved by design, per the
    /// #1883 hostile-input contract that pins exit-0 acceptance for them).
    pub(crate) fn partition_unresolved(
        &self,
        root: &Path,
        discovered: &BTreeSet<&PathBuf>,
    ) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
        let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let mut innocent = BTreeSet::new();
        let mut rejected = BTreeSet::new();
        for path in self.rust_paths().filter(|path| !discovered.contains(path)) {
            if path_escapes_root(root, &canonical_root, path) {
                rejected.insert(path.clone());
            } else {
                innocent.insert(path.clone());
            }
        }
        (innocent, rejected)
    }

    pub(crate) fn contains_near(&self, path: &PathBuf, line: usize) -> bool {
        if self.local_owners.contains_key(path) {
            return self.contains_added_line(path, line) || self.in_changed_owner(path, line);
        }
        self.changed_lines.get(path).is_some_and(|lines| {
            lines
                .range(line.saturating_sub(6)..=line.saturating_add(6))
                .next()
                .is_some()
        })
    }

    pub(crate) fn in_changed_owner(&self, path: &Path, line: usize) -> bool {
        self.local_owners
            .get(path)
            .and_then(|owners| owners.range(..=line).next_back())
            .is_some_and(|(_, end)| *end >= line)
    }

    /// Exact membership: the line itself was added by the diff (new-file
    /// coordinates). Unlike [`Self::contains_near`], proximity does not
    /// count: nearby context lines are in scan scope but are not introduced
    /// by the diff.
    pub(crate) fn contains_added_line(&self, path: &PathBuf, line: usize) -> bool {
        self.changed_lines
            .get(path)
            .is_some_and(|lines| lines.contains(&line))
    }

    pub(crate) fn contains_in_range(&self, path: &PathBuf, start: usize, end: usize) -> bool {
        start <= end
            && self
                .changed_lines
                .get(path)
                .is_some_and(|lines| lines.range(start..=end).next().is_some())
    }
}

#[derive(Debug, Default)]
struct DiffParserState {
    index: DiffIndex,
    current_path: Option<PathBuf>,
    new_line: usize,
}

impl DiffParserState {
    fn consume_line(&mut self, raw: &str) {
        if self.consume_file_boundary(raw) || self.consume_hunk_header(raw) {
            return;
        }

        let Some(path) = self.current_path.clone() else {
            return;
        };

        self.consume_content_line(&path, raw);
    }

    fn consume_file_boundary(&mut self, raw: &str) -> bool {
        if raw.starts_with("diff --git ") {
            self.current_path = None;
            return true;
        }

        if let Some(path) = raw.strip_prefix("+++ b/") {
            let path = PathBuf::from(path);
            self.current_path = Some(path.clone());
            self.index.changed_lines.entry(path).or_default();
            return true;
        }

        false
    }

    fn consume_hunk_header(&mut self, raw: &str) -> bool {
        if !raw.starts_with("@@") {
            return false;
        }

        if let Some(start) = parse_new_start(raw) {
            self.new_line = start;
        }

        true
    }

    fn consume_content_line(&mut self, path: &Path, raw: &str) {
        if raw.starts_with('+') {
            self.index
                .changed_lines
                .entry(path.to_path_buf())
                .or_default()
                .insert(self.new_line);
            self.new_line = self.new_line.saturating_add(1);
        } else if raw.starts_with('-') {
            // Removed lines do not advance the new-file coordinate, but the
            // deletion anchor (the post-image line where text vanished) is
            // retained so impact analysis can attribute removed guards.
            // Proximity queries keep using `changed_lines` only.
            self.index
                .deletion_anchors
                .entry(path.to_path_buf())
                .or_default()
                .insert(self.new_line);
        } else if raw.starts_with(' ') || raw.is_empty() {
            self.new_line = self.new_line.saturating_add(1);
        }
    }
}

/// True when a diff-named path must never resolve to a file: absolute
/// paths, `..` traversals escaping the root, and symlink escapes. Same
/// guard the scanner applies before any filesystem read.
pub(crate) fn diff_path_escapes_root(root: &Path, canonical_root: &Path, rel: &Path) -> bool {
    path_escapes_root(root, canonical_root, rel)
}

/// True when a diff path must never resolve to a file: absolute paths,
/// `..` traversals escaping the root, and paths crossing a symlink that
/// points outside the root. Lexical check first (no filesystem access), then
/// the symlink walk over existing prefixes only.
fn path_escapes_root(root: &Path, canonical_root: &Path, rel: &Path) -> bool {
    let mut depth = 0i32;
    for component in rel.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => return true,
            Component::CurDir => {}
            Component::ParentDir => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            Component::Normal(_) => depth += 1,
        }
    }
    // Lexically inside: refuse only when a symlink on the way out escapes.
    let joined = root.join(rel);
    let mut prefix = joined.as_path();
    loop {
        match fs::symlink_metadata(prefix) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = fs::read_link(prefix).unwrap_or_else(|_| prefix.to_path_buf());
                let resolved = if target.is_absolute() {
                    target
                } else {
                    prefix.parent().unwrap_or(root).join(target)
                };
                let canonical = fs::canonicalize(&resolved).unwrap_or(resolved);
                if !canonical.starts_with(canonical_root) {
                    return true;
                }
            }
            _ => {}
        }
        match prefix.parent() {
            Some(parent) if parent.starts_with(root) && parent != root => {
                prefix = parent;
            }
            _ => break,
        }
    }
    false
}

fn is_rust_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension == "rs")
}

/// Changed new-file lines per path for one diff source, for the
/// same-owner impact inventory (#2319 PR1): added lines union deletion
/// anchors, so a removed guard still attributes to its post-image owner.
/// The pipeline proximity index is untouched. Unreadable diff files and
/// repo scans yield an empty map with no rows claimed.
pub fn changed_lines_in_diff(source: &crate::DiffSource) -> BTreeMap<PathBuf, BTreeSet<usize>> {
    fn union(index: DiffIndex) -> BTreeMap<PathBuf, BTreeSet<usize>> {
        let mut merged = index.changed_lines;
        for (path, anchors) in index.deletion_anchors {
            merged.entry(path).or_default().extend(anchors);
        }
        merged
    }
    match source {
        crate::DiffSource::Text(text) => union(parse_unified_diff(text)),
        crate::DiffSource::File(path) => std::fs::read_to_string(path)
            .map(|text| union(parse_unified_diff(&text)))
            .unwrap_or_default(),
        crate::DiffSource::NoneRepoScan => BTreeMap::new(),
    }
}

pub(crate) fn parse_unified_diff(input: &str) -> DiffIndex {
    let mut parser = DiffParserState::default();

    for raw in input.lines() {
        parser.consume_line(raw);
    }

    parser.index
}

fn parse_new_start(header: &str) -> Option<usize> {
    // Unified:  @@ -old,count +new,count @@
    // Combined: @@@ -p1,count -p2,count +new,count @@@
    //
    // Locate the first whitespace token whose first character is `+` followed
    // by a digit.  This is position-independent so it handles both unified and
    // combined (N-way merge) hunk headers without hardcoding which slot the
    // `+` range occupies.
    let new = header
        .split_whitespace()
        .find(|t| t.starts_with('+') && t[1..].starts_with(|c: char| c.is_ascii_digit()))?;
    let new = new.trim_start_matches('+');
    let start = new.split(',').next()?;
    start.parse::<usize>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    #[derive(Clone, Debug)]
    enum DiffLine {
        Context(String),
        Added(String),
        Removed(String),
        EmptyContext,
    }

    #[test]
    fn parse_unified_diff_tracks_new_file_lines_and_skips_deletions() {
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
index 1111111..2222222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -8,7 +8,8 @@ fn demo() {
 context();
-old_call();
+new_call();
 unchanged();
+extra_call();
 tail();
"#;

        let index = parse_unified_diff(diff);
        let path = PathBuf::from("src/lib.rs");

        assert!(index.contains_file(&path));
        assert!(index.changed_lines[&path].contains(&9));
        assert!(index.changed_lines[&path].contains(&11));
        assert!(!index.changed_lines[&path].contains(&10));
        assert!(index.contains_near(&path, 15));
        assert!(!index.contains_near(&path, 18));
        assert!(index.contains_in_range(&path, 8, 12));
        assert!(!index.contains_in_range(&path, 12, 15));
    }

    #[test]
    fn parse_unified_diff_keeps_empty_entries_for_changed_files_without_additions() {
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,2 +1,1 @@
 fn keep() {}
-fn removed() {}
"#;

        let index = parse_unified_diff(diff);
        let path = PathBuf::from("src/lib.rs");

        assert!(index.contains_file(&path));
        assert!(index.changed_lines[&path].is_empty());
        assert!(!index.contains_near(&path, 1));
    }

    #[test]
    fn parse_unified_diff_counts_mixed_language_changed_files() {
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,0 +1,1 @@
+pub fn added() {}
diff --git a/src/js/buffer.ts b/src/js/buffer.ts
--- a/src/js/buffer.ts
+++ b/src/js/buffer.ts
@@ -1,0 +1,1 @@
+export const changed = true;
diff --git a/src/binding.cpp b/src/binding.cpp
--- a/src/binding.cpp
+++ b/src/binding.cpp
@@ -1,0 +1,1 @@
+void changed() {}
diff --git a/package.json b/package.json
--- a/package.json
+++ b/package.json
@@ -1,0 +1,1 @@
+{"type":"module"}
"#;

        let index = parse_unified_diff(diff);

        assert_eq!(index.changed_file_count(), 4);
        assert_eq!(index.changed_rust_file_count(), 1);
        assert_eq!(index.changed_non_rust_file_count(), 3);
    }

    #[test]
    fn parse_unified_diff_anchors_deletions_without_moving_proximity() {
        let diff = "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -8,3 +8,2 @@ fn read_checked() {\n     unchanged();\n-    removed_guard();\n     kept();\n";
        let index = parse_unified_diff(diff);

        let path = PathBuf::from("src/lib.rs");
        assert!(index.changed_lines[&path].is_empty());
        assert!(!index.contains_near(&path, 8));
        // The removed line vanishes after new-file line 8, so the anchor is
        // line 9 where the post-image resumes.
        assert_eq!(index.deletion_anchors[&path], BTreeSet::from([9usize]));
    }

    #[test]
    fn parse_unified_diff_supports_single_line_hunk_headers() {
        let diff = r#"diff --git a/src/main.rs b/src/main.rs
--- a/src/main.rs
+++ b/src/main.rs
@@ -42 +42 @@ fn main() {
+println!("new");
"#;

        let index = parse_unified_diff(diff);

        assert!(index.changed_lines[&PathBuf::from("src/main.rs")].contains(&42));
    }

    #[test]
    fn contains_near_uses_six_line_review_window() {
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -20,0 +21,1 @@
+unsafe { core::ptr::read(ptr) };
"#;

        let index = parse_unified_diff(diff);
        let path = PathBuf::from("src/lib.rs");

        assert!(index.contains_near(&path, 15));
        assert!(index.contains_near(&path, 27));
        assert!(!index.contains_near(&path, 14));
        assert!(!index.contains_near(&path, 28));
        assert!(!index.contains_near(&PathBuf::from("src/other.rs"), 21));
    }

    #[test]
    fn parse_unified_diff_counts_added_lines_that_start_with_plus_markers() {
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -3,0 +4,2 @@
+++++ not metadata
+--- also content
"#;
        let path = PathBuf::from("src/lib.rs");
        let index = parse_unified_diff(diff);

        assert_eq!(index.changed_lines[&path], BTreeSet::from([4, 5]));
    }

    #[test]
    fn parse_unified_diff_tracks_added_lines_across_multiple_hunks() {
        let diff = r#"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,4 @@
 fn before() {}
+fn added() {}
 fn after() {}
@@ -20,2 +21,3 @@
 context();
+changed();
"#;
        let path = PathBuf::from("src/lib.rs");
        let index = parse_unified_diff(diff);

        assert!(index.contains_file(&path));
        assert!(index.contains_near(&path, 2));
        assert!(index.contains_near(&path, 22));
        assert!(!index.contains_near(&path, 40));
        assert_eq!(index.changed_lines[&path], BTreeSet::from([2, 22]));
    }

    #[test]
    fn parse_unified_diff_preserves_trailing_spaces_in_paths() {
        let diff = concat!(
            "diff --git a/src/name-with-trailing-space.rs  b/src/name-with-trailing-space.rs \n",
            "--- a/src/name-with-trailing-space.rs \n",
            "+++ b/src/name-with-trailing-space.rs \n",
            "@@ -1,0 +1,1 @@\n",
            "+fn added() {}\n",
        );
        let path = PathBuf::from("src/name-with-trailing-space.rs ");
        let index = parse_unified_diff(diff);

        assert!(index.contains_file(&path));
        assert_eq!(index.changed_lines[&path], BTreeSet::from([1]));
    }

    #[test]
    fn parse_unified_diff_keeps_added_line_sets_scoped_per_file() {
        let diff = r#"diff --git a/src/first.rs b/src/first.rs
--- a/src/first.rs
+++ b/src/first.rs
@@ -3,1 +3,2 @@
 keep();
+first_added();
diff --git a/src/second.rs b/src/second.rs
--- a/src/second.rs
+++ b/src/second.rs
@@ -10,0 +10,2 @@
+second_added_one();
+second_added_two();
"#;

        let index = parse_unified_diff(diff);
        let first = PathBuf::from("src/first.rs");
        let second = PathBuf::from("src/second.rs");

        assert_eq!(index.changed_lines[&first], BTreeSet::from([4]));
        assert_eq!(index.changed_lines[&second], BTreeSet::from([10, 11]));
        assert!(index.contains_in_range(&first, 4, 4));
        assert!(!index.contains_in_range(&first, 10, 11));
    }
    #[test]
    fn parse_unified_diff_tracks_new_file_added_lines() {
        let diff = r#"diff --git a/src/new.rs b/src/new.rs
--- /dev/null
+++ b/src/new.rs
@@ -0,0 +1,2 @@
+pub fn one() {}
+pub fn two() {}
"#;
        let path = PathBuf::from("src/new.rs");
        let index = parse_unified_diff(diff);

        assert!(index.contains_file(&path));
        assert_eq!(index.changed_lines[&path], BTreeSet::from([1, 2]));
    }

    #[test]
    fn parse_combined_diff_seeds_new_line_from_plus_range() {
        // Combined (three-way merge) diff headers have the form:
        //   @@@ -p1_start,p1_count -p2_start,p2_count +new_start,new_count @@@
        // The `+` range is NOT the third token (that is the second `-` range).
        // Verify that new_line is seeded from the `+` range so added lines
        // land at the correct new-file coordinate instead of being dropped.
        //
        // The parser operates on the new-file coordinate.  In a combined diff
        // the leading ` ` (context) and `+` (added) markers still work for the
        // parser's purposes: context lines advance new_line, `+`-prefixed lines
        // record at new_line and advance it.  We use a plain `+` added line
        // here to exercise the recording path with a verified coordinate.
        let diff = concat!(
            "diff --cc src/lib.rs\n",
            "index aaa,bbb..ccc 100644\n",
            "--- a/src/lib.rs\n",
            "+++ b/src/lib.rs\n",
            "@@@ -10,4 -10,4 +10,5 @@@ fn demo()\n",
            " context\n",
            "+unsafe { ptr.read() }\n",
        );
        let path = PathBuf::from("src/lib.rs");
        let index = parse_unified_diff(diff);

        // new_line starts at 10 (seeded from `+10,5`).
        // ` context` is a context line → new_line advances to 11.
        // `+unsafe { ptr.read() }` is recorded at 11, new_line → 12.
        assert!(index.contains_file(&path));
        assert!(
            index.changed_lines[&path].contains(&11),
            "expected added line at coordinate 11, got {:?}",
            index.changed_lines[&path],
        );
        // With the bug (new_line stale at 0), the line would land at 1 instead.
        assert!(
            !index.changed_lines[&path].contains(&1),
            "coordinate 1 indicates new_line was not seeded from the + range",
        );
    }

    #[test]
    fn parse_new_start_finds_plus_range_in_combined_header() {
        // Direct unit test for the parse_new_start helper with combined headers.
        assert_eq!(
            parse_new_start("@@@ -10,4 -10,4 +10,5 @@@"),
            Some(10),
            "combined header should seed from the + range",
        );
        assert_eq!(
            parse_new_start("@@@ -1,3 -2,4 +5,7 @@@"),
            Some(5),
            "combined header: new-start is the + range, not a - range",
        );
        // Unified header must still parse identically.
        assert_eq!(
            parse_new_start("@@ -8,7 +8,8 @@ fn demo()"),
            Some(8),
            "unified header must still parse correctly",
        );
        assert_eq!(
            parse_new_start("@@ -42 +42 @@ fn main()"),
            Some(42),
            "single-line unified header must still parse correctly",
        );
    }

    fn diff_line_strategy() -> impl Strategy<Value = DiffLine> {
        prop_oneof![
            any_line().prop_map(DiffLine::Context),
            any_line().prop_map(DiffLine::Added),
            any_line().prop_map(DiffLine::Removed),
            Just(DiffLine::EmptyContext),
        ]
    }

    fn any_line() -> impl Strategy<Value = String> {
        "[[:alnum:]_ (){};.,/*+-]{0,40}".prop_map(|line: String| line.replace('\n', ""))
    }

    fn append_diff_lines(diff: &mut String, lines: Vec<DiffLine>, start: usize) -> BTreeSet<usize> {
        let mut expected = BTreeSet::new();
        let mut new_line = start;

        for line in lines {
            match line {
                DiffLine::Context(text) => {
                    diff.push(' ');
                    diff.push_str(&text);
                    diff.push('\n');
                    new_line = new_line.saturating_add(1);
                }
                DiffLine::Added(text) => {
                    diff.push('+');
                    diff.push_str(&text);
                    diff.push('\n');
                    expected.insert(new_line);
                    new_line = new_line.saturating_add(1);
                }
                DiffLine::Removed(text) => {
                    diff.push('-');
                    diff.push_str(&text);
                    diff.push('\n');
                }
                DiffLine::EmptyContext => {
                    diff.push('\n');
                    new_line = new_line.saturating_add(1);
                }
            }
        }

        expected
    }

    proptest! {
        #[test]
        fn added_lines_are_recorded_in_new_file_coordinates(
            start in 1usize..500,
            lines in prop::collection::vec(diff_line_strategy(), 0..80),
        ) {
            let path = PathBuf::from("src/lib.rs");
            let mut diff = format!(
                "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +{start},1 @@\n"
            );
            let expected = append_diff_lines(&mut diff, lines, start);

            let parsed = parse_unified_diff(&diff);
            let actual = parsed.changed_lines.get(&path).cloned().unwrap_or_default();
            prop_assert_eq!(actual, expected.clone());
        }

        #[test]
        fn contains_near_matches_six_line_window_for_recorded_changes(
            start in 1usize..500,
            lines in prop::collection::vec(diff_line_strategy(), 1..80),
        ) {
            let path = PathBuf::from("src/lib.rs");
            let mut diff = format!(
                "diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,1 +{start},1 @@
"
            );
            let expected = append_diff_lines(&mut diff, lines, start);

            let parsed = parse_unified_diff(&diff);
            let actual = parsed.changed_lines.get(&path).cloned().unwrap_or_default();
            prop_assert_eq!(actual, expected.clone());

            for line in 1usize..=600 {
                let expected_near = expected
                    .iter()
                    .any(|changed| changed.abs_diff(line) <= 6);
                prop_assert_eq!(parsed.contains_near(&path, line), expected_near);
            }

            for window_start in 1usize..=590 {
                let window_end = window_start + 10;
                let expected_range = expected
                    .iter()
                    .any(|changed| *changed >= window_start && *changed <= window_end);
                prop_assert_eq!(
                    parsed.contains_in_range(&path, window_start, window_end),
                    expected_range
                );
            }
        }

        #[test]
        fn removed_only_hunks_still_track_the_changed_file(
            start in 1usize..500,
            removed in prop::collection::vec(any_line(), 1..80),
        ) {
            let path = PathBuf::from("src/lib.rs");
            let mut diff = format!(
                "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +{start},0 @@\n"
            );
            for line in removed {
                diff.push('-');
                diff.push_str(&line);
                diff.push('\n');
            }

            let parsed = parse_unified_diff(&diff);
            let actual = parsed.changed_lines.get(&path).cloned().unwrap_or_default();

            prop_assert!(parsed.contains_file(&path));
            prop_assert_eq!(actual, BTreeSet::new());
        }

        #[test]
        fn repeated_file_hunks_union_added_lines_after_each_hunk_header(
            first_start in 1usize..250,
            second_start in 251usize..500,
            first_lines in prop::collection::vec(diff_line_strategy(), 0..40),
            second_lines in prop::collection::vec(diff_line_strategy(), 0..40),
        ) {
            let path = PathBuf::from("src/lib.rs");
            let mut diff = format!(
                "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +{first_start},1 @@\n"
            );
            let mut expected = append_diff_lines(&mut diff, first_lines, first_start);

            diff.push_str(&format!("@@ -1,1 +{second_start},1 @@\n"));
            expected.extend(append_diff_lines(&mut diff, second_lines, second_start));

            let parsed = parse_unified_diff(&diff);
            let actual = parsed.changed_lines.get(&path).cloned().unwrap_or_default();

            prop_assert!(parsed.contains_file(&path));
            prop_assert_eq!(actual, expected);
        }

        #[test]
        fn multi_file_hunks_keep_added_lines_scoped_to_their_file(
            first_start in 1usize..250,
            second_start in 251usize..500,
            first_lines in prop::collection::vec(diff_line_strategy(), 0..40),
            second_lines in prop::collection::vec(diff_line_strategy(), 0..40),
        ) {
            let first_path = PathBuf::from("src/first.rs");
            let second_path = PathBuf::from("src/second.rs");
            let mut diff = format!(
                "diff --git a/src/first.rs b/src/first.rs\n--- a/src/first.rs\n+++ b/src/first.rs\n@@ -1,1 +{first_start},1 @@\n"
            );

            let first_expected = append_diff_lines(&mut diff, first_lines, first_start);

            diff.push_str(&format!(
                "diff --git a/src/second.rs b/src/second.rs\n--- a/src/second.rs\n+++ b/src/second.rs\n@@ -1,1 +{second_start},1 @@\n"
            ));
            let second_expected = append_diff_lines(&mut diff, second_lines, second_start);

            let parsed = parse_unified_diff(&diff);
            let first_actual = parsed.changed_lines.get(&first_path).cloned().unwrap_or_default();
            let second_actual = parsed.changed_lines.get(&second_path).cloned().unwrap_or_default();

            prop_assert_eq!(first_actual, first_expected);
            prop_assert_eq!(second_actual, second_expected);
        }
    }
}
