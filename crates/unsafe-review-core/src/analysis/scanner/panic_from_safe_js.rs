use super::js_context::{
    JsLine, OwnerLines, is_simple_identifier, let_binding_name, line_mentions_identifier,
};
use super::owner_context::context_before_site;
use super::{
    ScannedSite, contains_any, context_slice, first_non_ws_column, one_line, visibility_for_snippet,
};
use crate::domain::{
    OperationFamily, SourceLocation, SourceRole, UnsafeOperation, UnsafeSite, UnsafeSiteKind,
};
use crate::input::diff::DiffIndex;
use std::collections::BTreeSet;
use std::path::PathBuf;

pub(super) fn detect_panic_from_safe_js_sites(
    rel: &PathBuf,
    diff: Option<&DiffIndex>,
    repo_mode: bool,
    lines: &[&str],
    by_owner: &OwnerLines,
) -> Vec<ScannedSite> {
    let mut sites = Vec::new();
    for (owner, owner_lines) in by_owner {
        let signed_sources = js_signed_source_bindings(owner_lines);
        for (sink_idx, sink) in owner_lines.iter().enumerate() {
            if !is_panicking_unsigned_conversion(&sink.text) {
                continue;
            }
            let source_binding = try_from_argument(&sink.text)
                .and_then(|arg| simple_identifier_from_expression(&arg));
            let has_direct_source = is_js_signed_source(&sink.text);
            let has_bound_source = source_binding
                .as_deref()
                .is_some_and(|binding| signed_sources.contains(binding));
            if !(has_direct_source || has_bound_source) {
                continue;
            }
            if has_sign_or_range_guard(owner_lines, sink_idx, source_binding.as_deref(), sink) {
                continue;
            }
            if !panic_from_safe_js_changed(diff, repo_mode, rel, sink) {
                continue;
            }

            let raw = lines[sink.idx];
            let context_before = context_before_site(lines, sink.idx);
            let context_after = context_slice(
                lines,
                (sink.idx + 1).min(lines.len()),
                (sink.idx + 8).min(lines.len()),
            );
            sites.push(ScannedSite {
                site: UnsafeSite {
                    location: SourceLocation::new(
                        rel.clone(),
                        sink.line_no,
                        first_non_ws_column(raw),
                    ),
                    kind: UnsafeSiteKind::Operation,
                    owner: Some(owner.clone()),
                    visibility: visibility_for_snippet(raw.trim()).to_string(),
                    public_api_surface: false,
                    changed: true,
                    snippet: sink.text.clone(),
                    role: SourceRole::Unknown,
                },
                operation: UnsafeOperation {
                    family: OperationFamily::PanicFromSafeJs,
                    expression: panic_from_safe_js_expression(sink, source_binding.as_deref()),
                    bound_name: None,
                },
                context_before,
                context_after,
                callee_target_feature: None,
            });
        }
    }
    sites
}

fn js_signed_source_bindings(lines: &[JsLine]) -> BTreeSet<String> {
    lines
        .iter()
        .filter(|line| {
            is_js_signed_source(&line.text) && !line_has_inline_nonnegative_guard(&line.text)
        })
        .filter_map(|line| let_binding_name(&line.text))
        .collect()
}

pub(super) fn is_panicking_unsigned_conversion(line: &str) -> bool {
    is_unsigned_try_from(line)
        && (line.contains(".expect(")
            || (line.contains(".unwrap()") && !line.contains("unwrap_unchecked")))
}

fn is_unsigned_try_from(line: &str) -> bool {
    [
        "usize::try_from",
        "u64::try_from",
        "u32::try_from",
        "u16::try_from",
        "u8::try_from",
    ]
    .iter()
    .any(|needle| line.contains(needle))
}

fn is_js_signed_source(line: &str) -> bool {
    line.contains(".to_int32(")
        || line.contains(".to_int32()")
        || line.contains("coerce::<i32>")
        || line.contains("coerce::<i64>")
        || ((line.contains(" as i32") || line.contains(" as i64"))
            && contains_any(
                line,
                &[
                    "argument",
                    "arguments",
                    "argv",
                    "js_value",
                    "jsvalue",
                    "value",
                ],
            ))
}

fn has_sign_or_range_guard(
    lines: &[JsLine],
    sink_idx: usize,
    source_binding: Option<&str>,
    sink: &JsLine,
) -> bool {
    if line_has_inline_nonnegative_guard(&sink.text) {
        return true;
    }
    let Some(binding) = source_binding else {
        return false;
    };
    lines
        .iter()
        .enumerate()
        .take(sink_idx)
        .any(|(idx, _line)| line_guards_nonnegative_binding(lines, idx, binding))
}

fn line_has_inline_nonnegative_guard(line: &str) -> bool {
    line.contains(".max(0)")
        || line.contains(".max(0i32)")
        || line.contains(".max(0_i32)")
        || line.contains("saturating_abs(")
}

fn line_guards_nonnegative_binding(lines: &[JsLine], idx: usize, binding: &str) -> bool {
    let line = &lines[idx].text;
    if !line_mentions_identifier(line, binding) {
        return false;
    }
    let compact = line.split_whitespace().collect::<String>();
    let guards_negative = compact.contains(&format!("{binding}<0"))
        || compact.contains(&format!("{binding}<=0"))
        || compact.contains(&format!("0>{binding}"))
        || compact.contains(&format!("0>={binding}"))
        || compact.contains(&format!("{binding}.is_negative()"));
    guards_negative && nearby_guard_returns_or_errors(lines, idx)
}

fn nearby_guard_returns_or_errors(lines: &[JsLine], idx: usize) -> bool {
    for line in lines.iter().skip(idx).take(4) {
        if line_returns_or_errors(&line.text) {
            return true;
        }
        if line.idx != lines[idx].idx && line.text.contains('}') {
            break;
        }
    }
    false
}

fn line_returns_or_errors(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    line.contains("return")
        || line.contains("Err(")
        || line.contains("bail!(")
        || lower.contains("throw")
}

fn try_from_argument(line: &str) -> Option<String> {
    let start = line.find("::try_from(")? + "::try_from(".len();
    let mut depth = 1usize;
    for (offset, ch) in line[start..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(line[start..start + offset].trim().to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn simple_identifier_from_expression(expression: &str) -> Option<String> {
    is_simple_identifier(expression).then(|| expression.to_string())
}

fn panic_from_safe_js_changed(
    diff: Option<&DiffIndex>,
    repo_mode: bool,
    rel: &PathBuf,
    sink: &JsLine,
) -> bool {
    diff.is_none_or(|diff| repo_mode || diff.contains_near(rel, sink.line_no))
}

fn panic_from_safe_js_expression(sink: &JsLine, source_binding: Option<&str>) -> String {
    let source = source_binding.map_or_else(
        || "inline JS-derived signed value".to_string(),
        |binding| format!("JS-derived signed binding `{binding}`"),
    );
    format!(
        "JS-derived signed value reaches panicking unsigned conversion without a visible sign/range guard; source: {}; sink: {}",
        source,
        one_line(&sink.text)
    )
}
