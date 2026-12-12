//! Map parser facts to candidate sites and record the coverage needed
//! by text fallback. Materializing a site for a diff lives in syntax_scan.

use super::super::ffi_boundary::{
    ExternStaticNames, extern_static_use_family, ffi_boundary_applicability,
    local_static_mut_use_family,
};
use super::super::syntax::{ParsedSource, SyntaxNodeFact, UnsafeScope};
use super::super::union_field::{UnionDeclarations, union_field_use_family};
use super::{
    DetectedSyntaxSite, LineCommentState, detect_site, disposition, is_extern_boundary,
    is_raw_pointer_deref, line_contains_unsafe_fn_declaration, line_for_text_detection,
    needs_unsafe_scope, one_line, parse_impl_trait_name, shadowed_local_names,
    starts_with_assignment_operator, syntax_scan, unsafe_block_contains_call,
};
use crate::domain::{OperationFamily, UnsafeSiteKind};
use ra_ap_syntax::SyntaxKind;
use std::collections::BTreeSet;

pub(super) fn detect_syntax_sites<'src>(
    parsed: &ParsedSource<'src>,
    extern_names: &BTreeSet<String>,
    extern_statics: &ExternStaticNames,
    local_static_muts: &BTreeSet<String>,
    local_modules: &BTreeSet<String>,
    unions: &UnionDeclarations,
) -> (
    Vec<DetectedSyntaxSite<'src>>,
    disposition::NonNullDecisions,
    syntax_scan::SyntaxSiteIndex,
) {
    let mut sites = Vec::new();
    let mut operation_blocks = BTreeSet::new();
    let mut outside_scope = BTreeSet::new();
    let nonnull =
        disposition::nonnull_call_decisions(&parsed.nodes, !parsed.parse_errors.is_empty());
    // Facts arrive in preorder. Visiting children first lets each concrete
    // operation mark its own enclosing block without running the detector
    // a second time just to decide whether to suppress a wrapper.
    for fact in parsed.nodes.iter().rev() {
        let Some((kind, family)) = detect_syntax_site(SyntaxSiteCtx {
            fact,
            source: parsed.text,
            operation_blocks: &mut operation_blocks,
            extern_names,
            extern_statics,
            local_static_muts,
            local_modules,
            unions,
            nonnull: &nonnull,
        }) else {
            continue;
        };
        if fact.scope == UnsafeScope::Outside && needs_unsafe_scope(&kind, &family) {
            // An unrelated unsafe block on the same line or an outer unsafe
            // function must not let fallback resurrect a rejected safe call.
            if matches!(
                fact.kind,
                SyntaxKind::CALL_EXPR | SyntaxKind::METHOD_CALL_EXPR
            ) {
                outside_scope.insert((fact.line, family.as_str()));
            }
            continue;
        }
        let card_snippet = card_snippet_for(fact, &kind, &family, parsed.text);
        sites.push(DetectedSyntaxSite {
            line: fact.line,
            end_line: fact.line + fact.snippet.lines().count().saturating_sub(1),
            column: fact.column,
            start: fact.start,
            end: fact.end,
            kind,
            family,
            card_snippet,
            source_snippet: &fact.snippet[..fact.header_len],
            function: fact.function,
        });
    }
    sites.reverse();
    // A wrapping call such as Ok(unsafe { p.add(1) }) also mentions the
    // inner method. Keep the established full-line card when a real
    // in-scope operation of the same family is present.
    if !outside_scope.is_empty() {
        for site in &sites {
            if site.kind == UnsafeSiteKind::Operation {
                outside_scope.remove(&(site.line, site.family.as_str()));
            }
        }
    }
    sites = without_parent_duplicate_operations(sites);
    sites.sort_by(|left, right| {
        left.line
            .cmp(&right.line)
            .then(left.column.cmp(&right.column))
    });
    let operation_lines = parsed
        .nodes
        .iter()
        .filter(|fact| {
            fact.kind == SyntaxKind::BLOCK_EXPR && operation_blocks.contains(&fact.start)
        })
        .map(|fact| fact.line)
        .collect();
    let index = syntax_scan::SyntaxSiteIndex::new(&sites, operation_lines, outside_scope);
    (sites, nonnull, index)
}

pub(super) fn without_parent_duplicate_operations(
    sites: Vec<DetectedSyntaxSite<'_>>,
) -> Vec<DetectedSyntaxSite<'_>> {
    let mut operation_indices: Vec<usize> = sites
        .iter()
        .enumerate()
        .filter_map(|(index, site)| (site.kind == UnsafeSiteKind::Operation).then_some(index))
        .collect();
    operation_indices.sort_by(|left, right| {
        sites[*left]
            .family
            .as_str()
            .cmp(sites[*right].family.as_str())
            .then(sites[*left].start.cmp(&sites[*right].start))
            .then(sites[*right].end.cmp(&sites[*left].end))
    });

    let mut parent_duplicate = vec![false; sites.len()];
    let mut active_ranges: Vec<(usize, OperationFamily, usize, usize)> = Vec::new();

    for index in operation_indices {
        let site = &sites[index];
        while let Some((_index, family, _start, end)) = active_ranges.last() {
            if *family != site.family || *end <= site.start {
                active_ranges.pop();
                continue;
            }
            break;
        }

        for (parent_index, family, start, end) in &active_ranges {
            if *family == site.family && *start < site.start && site.end < *end {
                parent_duplicate[*parent_index] = true;
            }
        }

        active_ranges.push((index, site.family.clone(), site.start, site.end));
    }

    sites
        .into_iter()
        .enumerate()
        .filter_map(|(index, site)| (!parent_duplicate[index]).then_some(site))
        .collect()
}

struct SyntaxSiteCtx<'a> {
    fact: &'a SyntaxNodeFact<'a>,
    source: &'a str,
    operation_blocks: &'a mut BTreeSet<usize>,
    extern_names: &'a BTreeSet<String>,
    extern_statics: &'a ExternStaticNames,
    local_static_muts: &'a BTreeSet<String>,
    local_modules: &'a BTreeSet<String>,
    unions: &'a UnionDeclarations,
    nonnull: &'a disposition::NonNullDecisions,
}

fn detect_syntax_site(ctx: SyntaxSiteCtx<'_>) -> Option<(UnsafeSiteKind, OperationFamily)> {
    let SyntaxSiteCtx {
        fact,
        source,
        operation_blocks,
        extern_names,
        extern_statics,
        local_static_muts,
        local_modules,
        unions,
        nonnull,
    } = ctx;
    if fact.kind == SyntaxKind::BLOCK_EXPR {
        if fact.scope != UnsafeScope::Block(fact.start) || operation_blocks.contains(&fact.start) {
            return None;
        }
        return detect_unsafe_block(
            fact,
            source,
            extern_names,
            extern_statics,
            local_static_muts,
            local_modules,
            unions,
        );
    }
    if matches!(fact.kind, SyntaxKind::SOURCE_FILE | SyntaxKind::ERROR)
        || (fact.kind == SyntaxKind::FN && fact.scope != UnsafeScope::Function)
        || (matches!(fact.kind, SyntaxKind::TRAIT | SyntaxKind::IMPL)
            && !fact.snippet.contains("unsafe"))
    {
        return None;
    }
    // For commented declarations the line detector owns the existing
    // header location, snippet and ID. Only backfill a function here if
    // its split or commented modifier cannot be recognized on one line.
    if fact.leading_line_comment
        && (fact.kind != SyntaxKind::FN
            || fact.snippet[..fact.header_len]
                .lines()
                .any(line_contains_unsafe_fn_declaration))
    {
        return None;
    }
    if matches!(
        fact.kind,
        SyntaxKind::CALL_EXPR | SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::MACRO_EXPR
    ) {
        let result = detect_site(&syntax_detection_text(fact.snippet));
        if let UnsafeScope::Block(start) = fact.scope
            && matches!(result, Some((UnsafeSiteKind::Operation, _)))
        {
            operation_blocks.insert(start);
        }
        if matches!(
            result,
            Some((UnsafeSiteKind::Operation, OperationFamily::NonNullUnchecked))
        ) && matches!(
            nonnull.disposition_for_node(fact.start, fact.end),
            Some(disposition::FamilyDisposition::CleanMiss { .. })
        ) {
            return None;
        }
        return result;
    }
    let compact = one_line(&fact.snippet[..fact.header_len]);
    let declaration = declaration_prefix(&compact);
    match fact.kind {
        // A quoted ABI surface already has an FFI card from text detection.
        SyntaxKind::FN if !declaration.contains("unsafe fn") && is_extern_boundary(declaration) => {
            None
        }
        SyntaxKind::FN => Some((UnsafeSiteKind::UnsafeFn, OperationFamily::UnsafeDeclaration)),
        SyntaxKind::TRAIT if declaration.contains("unsafe trait") => Some((
            UnsafeSiteKind::UnsafeTrait,
            OperationFamily::UnsafeDeclaration,
        )),
        SyntaxKind::IMPL
            if declaration.contains("unsafe impl")
                && parse_impl_trait_name(declaration).as_deref() == Some("Send") =>
        {
            Some((
                UnsafeSiteKind::UnsafeImplSend,
                OperationFamily::UnsafeImplSendSync,
            ))
        }
        SyntaxKind::IMPL
            if declaration.contains("unsafe impl")
                && parse_impl_trait_name(declaration).as_deref() == Some("Sync") =>
        {
            Some((
                UnsafeSiteKind::UnsafeImplSync,
                OperationFamily::UnsafeImplSendSync,
            ))
        }
        SyntaxKind::IMPL if declaration.contains("unsafe impl") => {
            Some((UnsafeSiteKind::UnsafeImpl, OperationFamily::Unknown))
        }
        SyntaxKind::EXTERN_BLOCK if compact.contains("extern") => {
            Some((UnsafeSiteKind::ExternBlock, OperationFamily::Ffi))
        }
        SyntaxKind::STATIC if compact.contains("static mut") => {
            Some((UnsafeSiteKind::StaticMut, OperationFamily::StaticMut))
        }
        SyntaxKind::PREFIX_EXPR if is_raw_pointer_deref(&compact) => {
            let UnsafeScope::Block(start) = fact.scope else {
                return None;
            };
            operation_blocks.insert(start);
            if deref_operand_is_get_unchecked_call(fact.snippet) {
                return None;
            }
            let family = if prefix_deref_is_assignment_target(fact, source) {
                OperationFamily::RawPointerWrite
            } else {
                OperationFamily::RawPointerDeref
            };
            Some((UnsafeSiteKind::Operation, family))
        }
        _ => None,
    }
}

pub(super) fn declaration_prefix(compact: &str) -> &str {
    compact
        .split_once('{')
        .map_or(compact, |(declaration, _body)| declaration.trim())
}

fn card_snippet_for(
    fact: &SyntaxNodeFact<'_>,
    kind: &UnsafeSiteKind,
    family: &OperationFamily,
    source: &str,
) -> String {
    let compact = one_line(&fact.snippet[..fact.header_len]);
    match kind {
        UnsafeSiteKind::UnsafeBlock => "unsafe {".to_string(),
        UnsafeSiteKind::UnsafeFn if fact.header_len < fact.snippet.len() => {
            format!("{} {{", compact.trim_end())
        }
        UnsafeSiteKind::UnsafeFn => compact,
        UnsafeSiteKind::UnsafeTrait
        | UnsafeSiteKind::UnsafeImpl
        | UnsafeSiteKind::UnsafeImplSend
        | UnsafeSiteKind::UnsafeImplSync
        | UnsafeSiteKind::ExternBlock => compact
            .split_once('{')
            .map_or(compact.clone(), |(head, _tail)| {
                format!("{} {{", head.trim())
            }),
        UnsafeSiteKind::Operation if family == &OperationFamily::RawPointerWrite => {
            source_line_at(source, fact.start)
                .map(|line| one_line(line.trim()))
                .filter(|line| !line.is_empty())
                .unwrap_or_else(|| normalize_call_spacing(&compact))
        }
        UnsafeSiteKind::FfiCall => normalize_call_spacing(&compact),
        UnsafeSiteKind::Operation => normalize_call_spacing(&compact),
        _ => compact,
    }
}

fn detect_unsafe_block(
    fact: &SyntaxNodeFact<'_>,
    source: &str,
    extern_names: &BTreeSet<String>,
    extern_statics: &ExternStaticNames,
    local_static_muts: &BTreeSet<String>,
    local_modules: &BTreeSet<String>,
    unions: &UnionDeclarations,
) -> Option<(UnsafeSiteKind, OperationFamily)> {
    let masked = syntax_detection_text(fact.snippet);
    if ffi_boundary_applicability(&masked, extern_names, local_modules) {
        return Some((UnsafeSiteKind::FfiCall, OperationFamily::Ffi));
    }
    if !extern_statics.immutable.is_empty()
        || !extern_statics.mutable.is_empty()
        || !local_static_muts.is_empty()
    {
        let shadowed = shadowed_local_names(source, fact.start);
        if let Some(family) = extern_static_use_family(&masked, extern_statics, &shadowed)
            .or_else(|| local_static_mut_use_family(&masked, local_static_muts, &shadowed))
        {
            return Some((UnsafeSiteKind::Operation, family));
        }
    }
    if !unions.is_empty()
        && let Some(family) = union_field_use_family(&masked, unions, source, fact.start)
    {
        return Some((UnsafeSiteKind::Operation, family));
    }
    if unsafe_block_contains_call(&masked) {
        return Some((UnsafeSiteKind::Operation, OperationFamily::UnsafeFnCall));
    }
    if matches!(detect_site(&masked), Some((UnsafeSiteKind::Operation, _))) {
        return None;
    }
    Some((UnsafeSiteKind::UnsafeBlock, OperationFamily::Unknown))
}

/// Returns true when `compact` is a dereference applied directly to a
/// `get_unchecked` / `get_unchecked_mut` call result (`*slice.get_unchecked(i)`).
/// Dereferencing the `&T` / `&mut T` those calls return cannot be UB by itself;
/// the bounds obligation belongs to the `get_unchecked` card, so the deref arm
/// must not emit a second card for the same expression.
///
/// Only a top-level call counts: `*foo(bar.get_unchecked(i))` dereferences
/// whatever `foo` returns, so it still cards. One wrapping paren pair and the
/// `&` / `&mut` borrow prefixes are transparent. Detection runs on the
/// string/comment-masked projection so a marker inside a literal cannot
/// suppress a genuine deref card.
pub(super) fn deref_operand_is_get_unchecked_call(compact: &str) -> bool {
    let masked = syntax_detection_text(compact);
    let after_borrow = masked
        .strip_prefix("&mut ")
        .or_else(|| masked.strip_prefix("& mut "))
        .or_else(|| masked.strip_prefix("& "))
        .map_or_else(|| masked.strip_prefix('&').unwrap_or(&masked), |rest| rest);
    let Some(operand) = after_borrow.strip_prefix('*') else {
        return false;
    };
    let mut operand = operand.trim_start();
    if let Some(inner) = strip_one_wrapping_paren_pair(operand) {
        operand = inner;
    }
    [".get_unchecked_mut(", ".get_unchecked("]
        .iter()
        .any(|marker| is_top_level_trailing_call(operand, marker))
}

/// Strip one paren pair that wraps the whole expression (`(expr)` -> `expr`).
/// Returns None when the outer parens do not enclose the full text.
fn strip_one_wrapping_paren_pair(text: &str) -> Option<&str> {
    let inner = text.strip_prefix('(')?;
    let mut depth = 0usize;
    for (idx, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' if depth == 0 => {
                return (idx + 1 == inner.len()).then(|| &inner[..idx]);
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Whether `marker` names a call whose argument list runs to the end of
/// `text` at paren-depth zero, i.e. the call is the outermost expression.
fn is_top_level_trailing_call(text: &str, marker: &str) -> bool {
    let Some(pos) = text.find(marker) else {
        return false;
    };
    if paren_depth(&text[..pos]) != 0 {
        return false;
    }
    let mut depth = 0usize;
    let call = &text[pos + marker.len() - 1..];
    for (idx, ch) in call.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return idx + 1 == call.len();
                }
            }
            _ => {}
        }
    }
    false
}

fn paren_depth(text: &str) -> usize {
    let mut depth = 0usize;
    for ch in text.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

fn prefix_deref_is_assignment_target(fact: &SyntaxNodeFact<'_>, source: &str) -> bool {
    let Some(rest) = source.get(fact.end..) else {
        return false;
    };
    let mut rest = rest.trim_start();
    while let Some(after_paren) = rest.strip_prefix(')') {
        rest = after_paren.trim_start();
    }
    starts_with_assignment_operator(rest)
}

fn source_line_at(source: &str, offset: usize) -> Option<&str> {
    let offset = offset.min(source.len());
    let start = source[..offset].rfind('\n').map_or(0, |idx| idx + 1);
    let end = source[offset..]
        .find('\n')
        .map_or(source.len(), |idx| offset + idx);
    source.get(start..end)
}

fn normalize_call_spacing(text: &str) -> String {
    text.replace(" (", "(")
}

/// Mask physical lines first. Flattening first lets a line comment
/// swallow subsequent method or path segments.
pub(super) fn syntax_detection_text(source: &str) -> String {
    let mut state = LineCommentState::default();
    if !source.contains('\n') {
        let masked = line_for_text_detection(source, &mut state);
        return normalize_call_spacing(masked.trim());
    }
    let mut code = String::with_capacity(source.len());
    for line in source.lines() {
        let masked = line_for_text_detection(line, &mut state);
        let part = masked.trim();
        if part.is_empty() {
            continue;
        }
        if !code.is_empty()
            && !part.starts_with("::")
            && !part.starts_with('.')
            && !code.ends_with("::")
            && !code.ends_with('.')
        {
            code.push(' ');
        }
        code.push_str(part);
    }
    normalize_call_spacing(&one_line(&code))
}
