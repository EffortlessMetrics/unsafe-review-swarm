//! Source facts shared by the JavaScript boundary detectors.

use super::owner_context::find_owner;
use super::{
    ScannedSite, contains_any, contains_call_name, is_ident_continue, js_buffer_reentry,
    js_native_ffi_byte_source, js_shared_byte_source, panic_from_safe_js,
};
use crate::input::diff::DiffIndex;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub(super) struct JsLine {
    pub idx: usize,
    pub line_no: usize,
    pub text: String,
}

pub(super) type OwnerLines = BTreeMap<String, Vec<JsLine>>;

/// Keep nearby sites as review context. Only an added line contributing
/// to this particular boundary can introduce debt.
pub(super) fn signal_scope(
    diff: Option<&DiffIndex>,
    repo_mode: bool,
    rel: &PathBuf,
    signals: &[&JsLine],
) -> (bool, bool) {
    let Some(diff) = diff.filter(|_| !repo_mode) else {
        return (true, true);
    };
    let changed = signals
        .iter()
        .any(|line| diff.contains_added_line(rel, line.line_no));
    let included = changed
        || signals
            .iter()
            .any(|line| diff.contains_near(rel, line.line_no));
    (included, changed)
}

pub(super) fn sites(
    rel: &PathBuf,
    diff: Option<&DiffIndex>,
    repo_mode: bool,
    lines: &[&str],
    masked: &[String],
) -> Vec<ScannedSite> {
    // Each family requires at least one of these predicates to match.
    // Test the detectors' own predicates on the same masked input before
    // doing backwards owner searches, especially for non-JS Rust files.
    let Some(owners) = group_by_owner(lines, masked) else {
        return Vec::new();
    };
    let mut sites =
        js_buffer_reentry::detect_js_buffer_reentry_sites(rel, diff, repo_mode, lines, &owners);
    sites.extend(js_shared_byte_source::detect_js_shared_byte_sites(
        rel, diff, repo_mode, lines, &owners,
    ));
    sites.extend(js_native_ffi_byte_source::detect_js_native_ffi_byte_sites(
        rel, diff, repo_mode, lines, &owners,
    ));
    sites.extend(panic_from_safe_js::detect_panic_from_safe_js_sites(
        rel, diff, repo_mode, lines, &owners,
    ));
    sites
}

fn group_by_owner(lines: &[&str], masked: &[String]) -> Option<OwnerLines> {
    if !masked.iter().map(|line| line.trim()).any(|line| {
        // Descriptor capture includes native FFI's JS-backed byte capture.
        js_buffer_reentry::is_js_buffer_descriptor_capture(line)
            || js_shared_byte_source::is_shared_backing_signal(line)
            || panic_from_safe_js::is_panicking_unsigned_conversion(line)
    }) {
        return None;
    }

    // Keep every executable line, including helpers outside the changed
    // range. Iterating in source order keeps each owner group sorted.
    let mut owners = OwnerLines::new();
    for (idx, line) in masked.iter().enumerate() {
        let text = line.trim();
        if !text.is_empty()
            && let Some(owner) = find_owner(lines, idx)
        {
            owners.entry(owner).or_default().push(JsLine {
                idx,
                line_no: idx + 1,
                text: text.to_string(),
            });
        }
    }
    Some(owners)
}

pub(super) fn is_js_backed_byte_capture(line: &str) -> bool {
    line.contains("StringOrBuffer::from_js")
        || (contains_call_name(line, "from_js")
            && contains_any(
                line,
                &[
                    "ArrayBuffer",
                    "ArrayBufferView",
                    "TypedArray",
                    "JSArrayBuffer",
                    "JSArrayBufferView",
                    "StringOrBuffer",
                ],
            ))
}

pub(super) fn let_binding_name(line: &str) -> Option<String> {
    let (before_assignment, _) = line.split_once('=')?;
    let mut binding = before_assignment.trim().strip_prefix("let ")?.trim();
    binding = binding.strip_prefix("mut ").unwrap_or(binding).trim();
    let binding = binding.split(':').next().unwrap_or(binding).trim();
    is_simple_identifier(binding).then(|| binding.to_string())
}

pub(super) fn line_mentions_identifier(line: &str, identifier: &str) -> bool {
    line.split(|ch| !is_ident_continue(ch))
        .any(|word| word == identifier)
}

pub(super) fn is_simple_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first == '_' || first.is_ascii_alphabetic()) && chars.all(is_ident_continue)
}

#[cfg(test)]
mod tests {
    use super::super::text_detection::masked_lines;
    use super::*;

    #[test]
    fn no_owner_search_for_ordinary_rust_or_signals_in_literals_and_comments() {
        let lines = [
            "fn regular() {",
            "    // ArrayBuffer::from_js(value);",
            "    let name = r#\"",
            "       SharedArrayBuffer",
            "       usize::try_from(value).unwrap()",
            "    \"#;",
            "    unsafe { ptr.read() }",
            "}",
        ];
        assert!(group_by_owner(&lines, &masked_lines(&lines)).is_none());
    }

    #[test]
    fn signals_keep_surrounding_helper_lines_in_source_order() -> Result<(), String> {
        for source in [
            "let bytes = view.as_array_buffer();",
            "let bytes = TypedArray::from_js(value);",
            "let shared = value.is_shared();",
            "usize::try_from(offset).expect(\"range\");",
        ] {
            let lines = [
                "fn helper() {",
                "    bytes.byte_slice();",
                "}",
                "fn review() {",
                "// ignored",
                source,
                "    consume();",
                "}",
            ];
            let owners = group_by_owner(&lines, &masked_lines(&lines)).ok_or(source)?;
            let review = owners.get("review").ok_or("review owner")?;
            assert_eq!(
                review.iter().map(|line| line.line_no).collect::<Vec<_>>(),
                [4, 6, 7]
            );
            assert_eq!(
                owners.get("helper").ok_or("helper owner")?[1].text,
                "bytes.byte_slice();"
            );
        }
        Ok(())
    }
}
