//! Source-role classification for review triage.
//!
//! Every scanned site gets a [`SourceRole`](crate::domain::SourceRole) from
//! path plus content signals, evaluated in fixed order: generated, test,
//! production, unknown. Unknown is the default; only positively-evidenced
//! roles classify. Classification labels and aggregates only: it never
//! suppresses a card, removes inventory, or enters card identity.

use std::path::Path;

use crate::domain::SourceRole;

/// Directory names that are explicitly neither test nor production signals.
/// They are stripped before path matching so a `fixtures`-named crate keeps
/// its `src/` production rule and `examples/` or `testdata` never
/// masquerade as either bucket.
const ROLE_NEUTRAL_COMPONENTS: &[&str] = &["fixtures", "fixture", "testdata", "examples"];

/// Directory names that evidence test code.
const TEST_DIR_COMPONENTS: &[&str] = &["tests"];

/// Maximum lines above the site to search for a `#[cfg(test)]` attribute.
const CFG_TEST_SCAN_BACK_LINES: usize = 40;

/// Maximum lines to walk forward when balancing a `#[cfg(test)]` region.
const CFG_TEST_REGION_LIMIT_LINES: usize = 2000;

/// Share the path and file-wide signals across all syntax and text sites.
/// A test attribute remains local to its item, even in a production file.
pub(super) fn assign(rel: &Path, lines: &[&str], sites: &mut [super::ScannedSite]) {
    if sites.is_empty() {
        return;
    }
    let roles = FileRoles::new(rel, lines);
    for site in sites {
        site.site.role = roles.at(site.site.location.line);
    }
}

struct FileRoles<'a> {
    default: SourceRole,
    mixed_source: Option<&'a [&'a str]>,
}

impl<'a> FileRoles<'a> {
    fn new(rel: &Path, lines: &'a [&'a str]) -> Self {
        let default = file_role(rel, lines);
        let mixed_source = (matches!(default, SourceRole::Production | SourceRole::Unknown)
            && lines.iter().any(|line| line.contains("cfg(test)")))
        .then_some(lines);
        Self {
            default,
            mixed_source,
        }
    }

    fn at(&self, site_line: usize) -> SourceRole {
        if self
            .mixed_source
            .is_some_and(|lines| site_in_cfg_test_region(lines, site_line))
        {
            SourceRole::Test
        } else {
            self.default
        }
    }
}

fn file_role(rel: &Path, lines: &[&str]) -> SourceRole {
    let components: Vec<_> = rel
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .filter(|text| !ROLE_NEUTRAL_COMPONENTS.contains(text))
        .collect();
    if components.iter().any(|name| name.contains("generated"))
        || lines
            .iter()
            .any(|line| line.contains('@') && line.to_ascii_lowercase().contains("@generated"))
    {
        return SourceRole::Generated;
    }
    let stem = rel
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    if components
        .iter()
        .any(|name| TEST_DIR_COMPONENTS.contains(name))
        || matches!(stem, "test" | "tests")
        || stem.ends_with("_test")
        || stem.ends_with("_tests")
    {
        return SourceRole::Test;
    }
    if components.contains(&"src") {
        return SourceRole::Production;
    }
    SourceRole::Unknown
}

/// Reports whether the 1-based `site_line` falls inside a `#[cfg(test)]`
/// item region (module or function). Production seams in the same file but
/// outside every test region stay production: scoping is per site, never
/// per file.
fn site_in_cfg_test_region(lines: &[&str], site_line: usize) -> bool {
    if site_line == 0 || site_line > lines.len() {
        return false;
    }
    let site_idx = site_line - 1;
    let scan_from = site_idx.saturating_sub(CFG_TEST_SCAN_BACK_LINES);
    for attr_idx in (scan_from..site_idx).rev() {
        if !is_cfg_test_attribute(lines[attr_idx]) {
            continue;
        }
        if let Some((open_idx, close_idx)) = balanced_region(lines, attr_idx)
            && attr_idx <= site_idx
            && site_idx <= close_idx
            && open_idx <= site_idx
        {
            return true;
        }
    }
    false
}

fn is_cfg_test_attribute(line: &str) -> bool {
    if !line.contains('#') {
        return false;
    }
    let compact: String = line.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.contains("#[cfg(test)]")
}

/// Balances the first `{...}` region starting at or after `from`, capped at
/// [`CFG_TEST_REGION_LIMIT_LINES`] lines. Returns the opening and closing
/// line indexes. String literals are not tracked; test-region detection
/// only needs the common `mod`/`fn` shapes.
fn balanced_region(lines: &[&str], from: usize) -> Option<(usize, usize)> {
    let limit = (from + CFG_TEST_REGION_LIMIT_LINES).min(lines.len());
    let mut depth = 0i32;
    let mut open_idx = None;
    for (idx, line) in lines.iter().enumerate().take(limit).skip(from) {
        let code = line.split("//").next().unwrap_or(line);
        for ch in code.chars() {
            if ch == '{' {
                if open_idx.is_none() {
                    open_idx = Some(idx);
                }
                depth += 1;
            } else if ch == '}' {
                depth -= 1;
                if depth == 0 {
                    return open_idx.map(|open| (open, idx));
                }
                if depth < 0 {
                    return None;
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classify(rel: &str, body: &str, site_line: usize) -> SourceRole {
        let lines: Vec<&str> = body.lines().collect();
        FileRoles::new(Path::new(rel), &lines).at(site_line)
    }

    const PRODUCTION_BODY: &str =
        "pub fn run() -> i32 {\n    let result = unsafe { checkable() };\n    result\n}\n";

    #[test]
    fn cfg_test_module_in_src_is_test() {
        let body = "#[cfg(test)]\npub mod checks {\n    pub fn helper(ptr: *const u8) -> u8 {\n        unsafe { *ptr }\n    }\n}\n";
        assert_eq!(classify("src/tested.rs", body, 4), SourceRole::Test);
    }

    #[test]
    fn shared_role_signals_do_not_leak_between_items() {
        let lines = [
            "fn before() {}",
            "#[cfg(test)]",
            "mod tests {",
            "    fn helper() {}",
            "}",
            "fn after() {}",
        ];
        let roles = FileRoles::new(Path::new("src/mixed.rs"), &lines);
        assert_eq!(roles.at(1), SourceRole::Production);
        assert_eq!(roles.at(4), SourceRole::Test);
        assert_eq!(roles.at(6), SourceRole::Production);
    }

    #[test]
    fn marker_takes_precedence_over_the_test_path_for_the_whole_file() {
        let lines = ["fn before() {}", "// @GENERATED", "fn after() {}"];
        let roles = FileRoles::new(Path::new("tests/auto.rs"), &lines);
        assert_eq!(roles.at(1), SourceRole::Generated);
        assert_eq!(roles.at(3), SourceRole::Generated);
    }

    #[test]
    fn production_seam_beside_test_module_stays_production() {
        let body = "pub fn prod(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n\n#[cfg(test)]\nmod checks {\n    fn t() {}\n}\n";
        assert_eq!(classify("src/lib.rs", body, 2), SourceRole::Production);
    }

    #[test]
    fn fixtures_named_crate_file_is_production() {
        assert_eq!(
            classify("fixtures/checkout/src/lib.rs", PRODUCTION_BODY, 2),
            SourceRole::Production
        );
    }

    #[test]
    fn generated_marker_file_is_generated() {
        let body = "//! @generated by codegen. Do not edit.\n\npub fn get(buf: &[u8], idx: usize) -> u8 {\n    unsafe { *buf.get_unchecked(idx) }\n}\n";
        assert_eq!(classify("src/generated.rs", body, 4), SourceRole::Generated);
    }

    #[test]
    fn generated_path_is_generated_without_marker() {
        assert_eq!(
            classify("src/generated/pins.rs", PRODUCTION_BODY, 2),
            SourceRole::Generated
        );
    }

    #[test]
    fn tests_dir_is_test_despite_fixtures_component() {
        assert_eq!(
            classify("tests/fixtures/byte_input.rs", PRODUCTION_BODY, 2),
            SourceRole::Test
        );
    }

    #[test]
    fn shared_ambiguous_include_is_unknown() {
        assert_eq!(
            classify("shared/span.rs", PRODUCTION_BODY, 2),
            SourceRole::Unknown
        );
    }

    #[test]
    fn example_is_unknown_by_default() {
        assert_eq!(
            classify("examples/demo.rs", PRODUCTION_BODY, 2),
            SourceRole::Unknown
        );
    }

    #[test]
    fn neutral_names_alone_never_classify() {
        assert_eq!(
            classify("fixtures/helpers.rs", PRODUCTION_BODY, 2),
            SourceRole::Unknown
        );
        assert_eq!(
            classify("testdata/input.rs", PRODUCTION_BODY, 2),
            SourceRole::Unknown
        );
    }

    #[test]
    fn underscore_test_stem_is_test() {
        assert_eq!(
            classify("src/decoder_test.rs", PRODUCTION_BODY, 2),
            SourceRole::Test
        );
    }

    #[test]
    fn src_file_is_production() {
        assert_eq!(
            classify("src/lib.rs", PRODUCTION_BODY, 2),
            SourceRole::Production
        );
        assert_eq!(
            classify("crates/tool/src/main.rs", PRODUCTION_BODY, 2),
            SourceRole::Production
        );
    }

    #[test]
    fn root_level_file_is_unknown() {
        assert_eq!(
            classify("build.rs", PRODUCTION_BODY, 2),
            SourceRole::Unknown
        );
    }
}
