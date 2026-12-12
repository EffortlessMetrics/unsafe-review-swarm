use super::js_context::{
    JsLine, OwnerLines, is_js_backed_byte_capture, let_binding_name, line_mentions_identifier,
};
use super::owner_context::context_before_site;
use super::{
    ScannedSite, contains_any, contains_call_name, context_slice, first_non_ws_column, one_line,
    visibility_for_snippet,
};
use crate::domain::{
    OperationFamily, SourceLocation, SourceRole, UnsafeOperation, UnsafeSite, UnsafeSiteKind,
};
use crate::input::diff::DiffIndex;
use std::path::PathBuf;

pub(super) fn detect_js_native_ffi_byte_sites(
    rel: &PathBuf,
    diff: Option<&DiffIndex>,
    repo_mode: bool,
    lines: &[&str],
    by_owner: &OwnerLines,
) -> Vec<ScannedSite> {
    let mut sites = Vec::new();
    for (owner, owner_lines) in by_owner {
        let Some(capture_idx) = owner_lines
            .iter()
            .position(|line| is_js_backed_byte_capture(&line.text))
        else {
            continue;
        };
        let capture_binding = let_binding_name(&owner_lines[capture_idx].text);
        let Some(handoff_idx) =
            native_ffi_handoff_after(owner_lines, capture_idx, capture_binding.as_deref())
        else {
            continue;
        };
        let capture = &owner_lines[capture_idx];
        let handoff = &owner_lines[handoff_idx];
        let in_scope = js_native_ffi_changed(diff, repo_mode, rel, capture, handoff);

        let raw = lines[handoff.idx];
        let context_before = context_before_site(lines, handoff.idx);
        let context_after = context_slice(
            lines,
            (handoff.idx + 1).min(lines.len()),
            (handoff.idx + 8).min(lines.len()),
        );
        sites.push(ScannedSite {
            in_scope,
            site: UnsafeSite {
                location: SourceLocation::new(
                    rel.clone(),
                    handoff.line_no,
                    first_non_ws_column(raw),
                ),
                kind: UnsafeSiteKind::Operation,
                owner: Some(owner.clone()),
                visibility: visibility_for_snippet(raw.trim()).to_string(),
                public_api_surface: false,
                changed: true,
                snippet: handoff.text.clone(),
                role: SourceRole::Unknown,
            },
            operation: UnsafeOperation {
                family: OperationFamily::StableByteSourceNativeFfiRead,
                expression: js_native_ffi_expression(capture, handoff),
                bound_name: None,
            },
            context_before,
            context_after,
            callee_target_feature: None,
        });
    }
    sites
}

fn native_ffi_handoff_after(
    lines: &[JsLine],
    capture_idx: usize,
    capture_binding: Option<&str>,
) -> Option<usize> {
    for (idx, line) in lines.iter().enumerate().skip(capture_idx + 1) {
        if capture_binding.is_some_and(|binding| {
            line_mentions_identifier(&line.text, binding) && is_owned_byte_snapshot(&line.text)
        }) {
            return None;
        }
        if is_zstd_native_ffi_handoff(&line.text)
            && capture_binding.is_none_or(|binding| line_mentions_identifier(&line.text, binding))
        {
            return Some(idx);
        }
    }
    None
}

fn js_native_ffi_changed(
    diff: Option<&DiffIndex>,
    repo_mode: bool,
    rel: &PathBuf,
    capture: &JsLine,
    handoff: &JsLine,
) -> bool {
    diff.is_none_or(|diff| {
        repo_mode
            || diff.contains_near(rel, capture.line_no)
            || diff.contains_near(rel, handoff.line_no)
    })
}

fn is_zstd_native_ffi_handoff(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("zstd") && contains_call_name(line, "as_ptr") && contains_call_name(line, "len")
}

fn is_owned_byte_snapshot(line: &str) -> bool {
    contains_any(
        line,
        &[
            ".to_vec()",
            ".to_owned()",
            "copy_from_slice",
            "snapshot",
            "copy_bytes",
            "owned",
        ],
    )
}

fn js_native_ffi_expression(capture: &JsLine, handoff: &JsLine) -> String {
    format!(
        "stable-byte-source-native-ffi-read candidate; proof required: observable-red-green; JS-backed bytes reach native FFI pointer/length read before snapshot; source: {}; native read: {}",
        one_line(&capture.text),
        one_line(&handoff.text)
    )
}
