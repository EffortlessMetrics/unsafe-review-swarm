use super::atomic_pointer_state::is_atomic_pointer_state_transition;
use super::copy_operation::{copy_operation_family, is_incomplete_multiline_copy};
use super::ffi_boundary::{
    ExternStaticNames, extern_static_use_family, ffi_boundary_applicability,
    local_static_mut_use_family,
};
use super::maybeuninit_operation::maybeuninit_operation_family;
use super::nonnull_operation::nonnull_operation_family;
use super::slice_operation::slice_operation_family;
use super::static_mut::{is_static_mut_item, parse_static_mut_name};
use super::syntax::{ParsedSource, SyntaxNodeFact, UnsafeScope};
use super::target_feature::is_target_feature_attribute;
use super::transmute_operation::{
    is_incomplete_multiline_transmute, is_incomplete_multiline_transmute_copy,
    transmute_operation_family,
};
use super::union_field::{UnionDeclarations, union_declarations, union_field_use_family};
use super::unsafe_impl::{parse_impl_owner, parse_impl_trait_name};
use super::unwrap_operation::unwrap_operation_family;
use super::utf8_operation::utf8_operation_family;
use super::vec_operation::vec_operation_family;
use super::zeroed_operation::zeroed_operation_family;
use crate::domain::{OperationFamily, SourceLocation, UnsafeOperation, UnsafeSite, UnsafeSiteKind};
use crate::input::diff::DiffIndex;
use ra_ap_syntax::SyntaxKind;
use std::collections::BTreeSet;
use std::path::PathBuf;

pub(super) mod disposition;
mod fallback_scan;
mod file_scan;
mod item_names;
mod js_buffer_reentry;
mod js_context;
mod js_native_ffi_byte_source;
mod js_shared_byte_source;
mod owner_context;
mod panic_from_safe_js;
mod scan_site;
pub(super) mod source_role;
mod syntax_scan;
pub(crate) mod text_detection;

use self::item_names::{parse_fn_name, parse_mod_name, parse_static_decl, parse_trait_name};
#[cfg(test)]
use self::owner_context::find_owner_declaration_index;
use self::owner_context::{
    context_before_site, find_extern_block_owner, find_following_fn_owner, find_owner,
};
use self::text_detection::{LineCommentState, line_for_text_detection};

#[derive(Clone, Debug)]
pub(crate) struct ScannedSite {
    /// Separate window membership from exact added-line attribution.
    pub(crate) in_scope: bool,
    pub(crate) site: UnsafeSite,
    pub(crate) operation: UnsafeOperation,
    pub(crate) context_before: Vec<String>,
    pub(crate) context_after: Vec<String>,
    /// `(callee, feature)` when this site is an `UnsafeFnCall` to a
    /// same-file callee declared with a single-feature
    /// `#[target_feature(enable = "<feature>")]` attribute.
    pub(crate) callee_target_feature: Option<(String, String)>,
}

pub(crate) use self::file_scan::scan_file;

fn contains_any(line: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| line.contains(needle))
}

fn one_line(value: &str) -> String {
    let mut line = String::with_capacity(value.len());
    for word in value.split_whitespace() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    line
}

fn first_non_ws_column(line: &str) -> usize {
    line.chars()
        .position(|ch| !ch.is_whitespace())
        .map_or(1, |pos| pos + 1)
}

fn context_slice(lines: &[&str], start: usize, end: usize) -> Vec<String> {
    lines[start..end]
        .iter()
        .map(|line| line.trim().to_string())
        .collect()
}

fn detect_site(line: &str) -> Option<(UnsafeSiteKind, OperationFamily)> {
    detect_site_with_nonnull(line, true)
}

/// Shared text detector with the `NonNullUnchecked` rule optionally
/// disabled. The syntax-first dispatcher uses this to re-detect a line whose
/// structural disposition is a `NonNullUnchecked` clean miss, so the text
/// path can neither resurrect the rejected family nor drop the real card
/// (usually `UnsafeFnCall`) for that line.
fn detect_site_with_nonnull(
    line: &str,
    apply_nonnull_rule: bool,
) -> Option<(UnsafeSiteKind, OperationFamily)> {
    if line.contains("unsafe impl") {
        return Some(match parse_impl_trait_name(line).as_deref() {
            Some("Send") => (
                UnsafeSiteKind::UnsafeImplSend,
                OperationFamily::UnsafeImplSendSync,
            ),
            Some("Sync") => (
                UnsafeSiteKind::UnsafeImplSync,
                OperationFamily::UnsafeImplSendSync,
            ),
            _ => (UnsafeSiteKind::UnsafeImpl, OperationFamily::Unknown),
        });
    }
    if line.contains("unsafe fn") && line_contains_unsafe_fn_declaration(line) {
        return Some((UnsafeSiteKind::UnsafeFn, OperationFamily::UnsafeDeclaration));
    }
    if line.contains("unsafe trait") {
        return Some((
            UnsafeSiteKind::UnsafeTrait,
            OperationFamily::UnsafeDeclaration,
        ));
    }
    if is_extern_boundary(line) {
        return Some((UnsafeSiteKind::ExternBlock, OperationFamily::Ffi));
    }
    if is_static_mut_item(line) {
        return Some((UnsafeSiteKind::StaticMut, OperationFamily::StaticMut));
    }
    if is_import_item(line) {
        return None;
    }
    // Guard: skip all bare-name call-site detectors when the line is a function
    // DEFINITION header.  A header like `pub fn set_len(` or `fn assume_init(`
    // has the target name immediately preceded by `fn `, which makes every
    // `contains_call_name` / `call_suffix` test match a *definition*, not a call.
    // This single guard replaces per-detector workarounds (the analogous guard in
    // `zeroed_operation.rs` becomes redundant but is preserved for stability).
    //
    // We still let `unsafe fn` declarations fall through the earlier branch above
    // (line 89), so this guard fires only for SAFE (or const/async) fn headers.
    // `unsafe { }` blocks, `unsafe impl`, and `extern` boundaries are already
    // returned before we reach this point.
    if is_fn_definition_header(line) {
        return None;
    }
    if let Some(family) = detect_operation_family(line) {
        return Some((UnsafeSiteKind::Operation, family));
    }
    if let Some(family) = utf8_operation_family(line) {
        return Some((UnsafeSiteKind::Operation, family));
    }
    if let Some(family) = maybeuninit_operation_family(line) {
        return Some((UnsafeSiteKind::Operation, family));
    }
    if let Some(family) = transmute_operation_family(line) {
        return Some((UnsafeSiteKind::Operation, family));
    }
    if let Some(family) = zeroed_operation_family(line) {
        return Some((UnsafeSiteKind::Operation, family));
    }
    if contains_call_name(line, "drop_in_place") {
        return Some((UnsafeSiteKind::Operation, OperationFamily::DropInPlace));
    }
    if is_atomic_pointer_state_transition(line) {
        return Some((
            UnsafeSiteKind::Operation,
            OperationFamily::AtomicPointerState,
        ));
    }
    if contains_call_name(line, "unreachable_unchecked") {
        return Some((
            UnsafeSiteKind::Operation,
            OperationFamily::UnreachableUnchecked,
        ));
    }
    if let Some(family) = unwrap_operation_family(line) {
        return Some((UnsafeSiteKind::Operation, family));
    }
    if contains_call_name(line, "from_raw") {
        return Some((UnsafeSiteKind::Operation, OperationFamily::BoxFromRaw));
    }
    if contains_call_name(line, "new_unchecked") && line.contains("Pin") {
        return Some((UnsafeSiteKind::Operation, OperationFamily::PinUnchecked));
    }
    if contains_call_name(line, "get_unchecked") || contains_call_name(line, "get_unchecked_mut") {
        return Some((UnsafeSiteKind::Operation, OperationFamily::GetUnchecked));
    }
    if apply_nonnull_rule && let Some(family) = nonnull_operation_family(line) {
        return Some((UnsafeSiteKind::Operation, family));
    }
    if contains_call_name(line, "new_unchecked") {
        return Some((UnsafeSiteKind::Operation, OperationFamily::UnsafeFnCall));
    }
    if line.contains(".read_unaligned()") || line_contains_anchored_ptr_path(line, "read_unaligned")
    {
        return Some((
            UnsafeSiteKind::Operation,
            OperationFamily::RawPointerReadUnaligned,
        ));
    }
    if is_raw_pointer_write_unaligned(line) {
        return Some((
            UnsafeSiteKind::Operation,
            OperationFamily::RawPointerWriteUnaligned,
        ));
    }
    if line.contains(".read()")
        || line.contains(".read_volatile(")
        || line_contains_anchored_ptr_path(line, "read")
    {
        return Some((UnsafeSiteKind::Operation, OperationFamily::RawPointerRead));
    }
    if is_raw_pointer_write(line) {
        return Some((UnsafeSiteKind::Operation, OperationFamily::RawPointerWrite));
    }
    if line.contains(".add(") || line.contains(".offset(") {
        return Some((
            UnsafeSiteKind::Operation,
            OperationFamily::PointerArithmetic,
        ));
    }
    if line.contains("asm!") {
        return Some((UnsafeSiteKind::Operation, OperationFamily::InlineAsm));
    }
    // A ref-wrapped deref (`unsafe { &mut *ptr }`, `unsafe { &*ptr }`) is a
    // raw-pointer dereference.  Check this BEFORE the generic call-wrapper test so
    // that `unsafe { &mut *self.value.get() }` is classified as `raw_pointer_deref`
    // and NOT as `unsafe_fn_call` (the `.get()` parens would otherwise match).
    if unsafe_block_content_is_ref_deref(line) {
        return Some((UnsafeSiteKind::Operation, OperationFamily::RawPointerDeref));
    }
    if unsafe_block_contains_call(line) {
        return Some((UnsafeSiteKind::Operation, OperationFamily::UnsafeFnCall));
    }
    if is_target_feature_attribute(line) {
        return Some((UnsafeSiteKind::Operation, OperationFamily::TargetFeature));
    }
    if line.contains("unsafe {") || line == "unsafe" {
        return Some((UnsafeSiteKind::UnsafeBlock, OperationFamily::Unknown));
    }
    None
}

/// Returns `true` when `line` contains an `unsafe fn` that is a named function
/// declaration (e.g. `unsafe fn foo(` or `pub unsafe fn bar<T>(`), and `false`
/// when the only `unsafe fn` occurrence is a fn-pointer type in field or type
/// position (e.g. `call: unsafe fn(*mut u8),`).
///
/// A named declaration always has an identifier character immediately after the
/// whitespace that follows `fn`.  A fn-pointer type has `(` directly there.
fn line_contains_unsafe_fn_declaration(line: &str) -> bool {
    let mut cursor = line;
    while let Some(pos) = cursor.find("unsafe fn") {
        let before = cursor[..pos].chars().next_back();
        let after = &cursor[pos + "unsafe fn".len()..];
        // `unsafe` must start on an identifier boundary.
        let starts_on_boundary = before.is_none_or(|ch| !is_ident_continue(ch));
        // `fn` must end on an identifier boundary (the char after is not ident).
        let fn_end_char = after.chars().next();
        let ends_on_boundary = fn_end_char.is_none_or(|ch| !is_ident_continue(ch));
        if starts_on_boundary && ends_on_boundary {
            // Look at what follows `unsafe fn` after optional whitespace.
            let rest = after.trim_start_matches([' ', '\t']);
            let next_ch = rest.chars().next();
            // A named declaration starts with an identifier character (letter or `_`).
            // A fn-pointer type starts with `(`.
            if next_ch.is_some_and(|ch| ch == '_' || ch.is_ascii_alphabetic()) {
                return true;
            }
            // Not a declaration at this occurrence; keep scanning.
        }
        let skip = after
            .char_indices()
            .next()
            .map_or(after.len(), |(_, ch)| ch.len_utf8());
        cursor = &after[skip..];
    }
    false
}

fn is_extern_boundary(line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.starts_with("extern crate") || trimmed.starts_with("pub extern crate") {
        return false;
    }
    trimmed.contains("extern \"")
        || trimmed.starts_with("unsafe extern {")
        || trimmed.starts_with("extern {")
}

/// Recognizes an extern block header, with optional outer attributes and
/// `unsafe`. The text after the optional ABI must be empty or start with
/// `{`. This rejects `extern "C" fn` items and `extern "C" fn()` pointer
/// statics, which are not block headers.
fn is_extern_block_header(line: &str) -> bool {
    let mut rest = line.trim_start();
    while rest.starts_with("#[") {
        let Some(end) = rest.find(']') else {
            return false;
        };
        rest = rest[end + 1..].trim_start();
    }
    let rest = rest.strip_prefix("unsafe").map_or(rest, str::trim_start);
    let Some(after_extern) = rest.strip_prefix("extern") else {
        return false;
    };
    let after_abi = after_extern.trim_start();
    let tail = match after_abi.strip_prefix('"') {
        Some(quoted) => match quoted.split_once('"') {
            Some((_abi, tail)) => tail.trim_start(),
            None => return false,
        },
        None => after_abi,
    };
    tail.is_empty() || tail.starts_with('{')
}

fn extern_fn_names(lines: &[&str]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_extern = false;
    let mut module_stack: Vec<(String, usize)> = Vec::new();
    let mut brace_depth = 0usize;
    let mut state = LineCommentState::default();
    for raw in lines {
        let detection_line = line_for_text_detection(raw, &mut state);
        let trimmed = detection_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        while module_stack
            .last()
            .is_some_and(|(_name, depth)| brace_depth < *depth)
        {
            module_stack.pop();
        }
        if trimmed.contains('{')
            && let Some(module_name) = parse_mod_name(trimmed)
        {
            module_stack.push((module_name, brace_depth + 1));
        }
        if is_extern_block_header(trimmed) {
            in_extern = true;
        }
        if in_extern {
            if let Some(name) = parse_fn_name(trimmed) {
                insert_extern_call_paths(&mut names, &module_stack, &name);
            }
            if trimmed.contains('}') {
                in_extern = false;
            }
        }
        brace_depth = update_brace_depth(trimmed, brace_depth);
    }
    names
}

fn extern_static_names(lines: &[&str]) -> ExternStaticNames {
    let mut statics = ExternStaticNames::default();
    let mut in_extern = false;
    let mut module_stack: Vec<(String, usize)> = Vec::new();
    let mut brace_depth = 0usize;
    let mut state = LineCommentState::default();
    for raw in lines {
        let detection_line = line_for_text_detection(raw, &mut state);
        let trimmed = detection_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        while module_stack
            .last()
            .is_some_and(|(_name, depth)| brace_depth < *depth)
        {
            module_stack.pop();
        }
        if trimmed.contains('{')
            && let Some(module_name) = parse_mod_name(trimmed)
        {
            module_stack.push((module_name, brace_depth + 1));
        }
        if is_extern_block_header(trimmed) {
            in_extern = true;
        }
        if in_extern {
            if let Some((name, is_mut)) = parse_static_decl(trimmed) {
                let target = if is_mut {
                    &mut statics.mutable
                } else {
                    &mut statics.immutable
                };
                insert_extern_call_paths(target, &module_stack, &name);
            }
            if trimmed.contains('}') {
                in_extern = false;
            }
        }
        brace_depth = update_brace_depth(trimmed, brace_depth);
    }
    statics
}

/// File-local (non-extern) `static mut` item names in this file. Entries
/// carry the same bare and module-qualified spellings as extern fn names.
/// Immutable file-local statics are not collected: reading a `Sync` static
/// is not sound data-race freedom evidence, so those uses stay unrouted.
fn static_mut_names(lines: &[&str]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_extern = false;
    let mut module_stack: Vec<(String, usize)> = Vec::new();
    let mut brace_depth = 0usize;
    let mut state = LineCommentState::default();
    for raw in lines {
        let detection_line = line_for_text_detection(raw, &mut state);
        let trimmed = detection_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        while module_stack
            .last()
            .is_some_and(|(_name, depth)| brace_depth < *depth)
        {
            module_stack.pop();
        }
        if trimmed.contains('{')
            && let Some(module_name) = parse_mod_name(trimmed)
        {
            module_stack.push((module_name, brace_depth + 1));
        }
        if is_extern_block_header(trimmed) {
            in_extern = true;
        }
        if in_extern {
            if trimmed.contains('}') {
                in_extern = false;
            }
        } else if let Some((name, true)) = parse_static_decl(trimmed) {
            insert_extern_call_paths(&mut names, &module_stack, &name);
        }
        brace_depth = update_brace_depth(trimmed, brace_depth);
    }
    names
}

/// Safe binding names introduced before `start` in the enclosing fn scope:
/// `let` bindings and fn parameters. A bare extern-static spelling hidden
/// by one of these names is a use of the safe binding, not the static.
fn shadowed_local_names(source: &str, start: usize) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let prefix = &source[..start.min(source.len())];
    let scope_start = prefix.rfind("fn ").unwrap_or(0);
    let scope = &prefix[scope_start..];
    // Fn parameters live in the parenthesised segment after `fn ` and any
    // generic parameter list; nested fn-pointer types carry their own
    // parentheses, so the close must be matched by depth.
    let params_search = match scope.find('>') {
        Some(gt) if scope[..gt].contains('<') => &scope[gt + 1..],
        _ => scope,
    };
    if let Some(paren) = params_search.find('(')
        && let Some(close) = matching_close_paren(params_search, paren)
    {
        for param in params_search[paren + 1..close].split(',') {
            let Some((binding, _ty)) = param.split_once(':') else {
                continue;
            };
            let binding = binding
                .trim()
                .trim_start_matches("mut ")
                .trim()
                .trim_start_matches('&')
                .trim()
                .trim_start_matches("mut ")
                .trim();
            if !binding.is_empty()
                && binding
                    .chars()
                    .all(|ch| ch == '_' || ch.is_ascii_alphanumeric())
            {
                names.insert(binding.to_string());
            }
        }
    }
    let mut cursor = scope;
    while let Some(pos) = cursor.find("let ") {
        let rest = cursor[pos + "let ".len()..].trim_start();
        let rest = rest.strip_prefix("mut ").unwrap_or(rest).trim_start();
        let name: String = rest
            .chars()
            .take_while(|ch| *ch == '_' || ch.is_ascii_alphanumeric())
            .collect();
        if !name.is_empty() {
            names.insert(name);
        }
        cursor = &cursor[pos + "let ".len()..];
    }
    names
}

fn matching_close_paren(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, ch) in text[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(open + idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn local_module_names(lines: &[&str]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut state = LineCommentState::default();
    for raw in lines {
        let detection_line = line_for_text_detection(raw, &mut state);
        let trimmed = detection_line.trim();
        if let Some(name) = parse_mod_name(trimmed) {
            names.insert(name);
        }
    }
    names
}

fn insert_extern_call_paths(
    names: &mut BTreeSet<String>,
    module_stack: &[(String, usize)],
    name: &str,
) {
    if module_stack.is_empty() {
        names.insert(name.to_string());
        return;
    }
    let module_path = module_stack
        .iter()
        .map(|(module, _depth)| module.as_str())
        .collect::<Vec<_>>()
        .join("::");
    let qualified = format!("{module_path}::{name}");
    names.insert(qualified.clone());
    names.insert(format!("crate::{qualified}"));
    names.insert(format!("self::{qualified}"));
}

fn update_brace_depth(line: &str, mut depth: usize) -> usize {
    for ch in line.chars() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth
}

fn is_import_item(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("use ")
        || trimmed.starts_with("pub use ")
        || (trimmed.starts_with("pub(") && trimmed.contains(" use "))
}

/// Returns `true` when `line` is a function **definition** header — i.e. the
/// line declares a function name (safe, const, async, or extern-ABI variants)
/// rather than calling one.  The test looks for the `fn` keyword (standalone,
/// bounded on both sides by non-identifier characters) followed, after optional
/// whitespace, by an identifier character (the function name).
///
/// Examples that return `true`:
/// - `pub fn set_len(new_len: usize) {`
/// - `fn assume_init(self) -> T {`
/// - `const fn from_raw_parts(data: *const T, len: usize) -> &[T] {`
/// - `async fn from_utf8_unchecked(bytes: &[u8]) -> &str {`
/// - `pub(crate) unsafe fn zeroed() -> T {` — safe definitions only (unsafe fn
///   declarations are caught earlier in `detect_site` and never reach this guard,
///   but even if they did this would correctly identify them as definitions).
///
/// Examples that return `false`:
/// - `let x = mem::zeroed();` (no `fn` keyword)
/// - `v.set_len(n);` (no `fn` keyword)
/// - `let f: unsafe fn(*mut u8) = ptr::write;` (fn-pointer type, not a def)
fn is_fn_definition_header(line: &str) -> bool {
    let mut cursor = line;
    while let Some(pos) = cursor.find("fn ") {
        let before = cursor[..pos].chars().next_back();
        // `fn` must be a standalone keyword — not part of a longer identifier.
        let starts_on_boundary = before.is_none_or(|ch| !is_ident_continue(ch));
        if starts_on_boundary {
            // What follows `fn ` (after optional whitespace) must be an identifier
            // character — that means this is a definition `fn name(`, not a
            // fn-pointer type `fn(*mut u8)`.
            let rest = &cursor[pos + "fn ".len()..];
            let next_ch = rest.trim_start_matches([' ', '\t']).chars().next();
            if next_ch.is_some_and(|ch| ch == '_' || ch.is_ascii_alphabetic()) {
                return true;
            }
        }
        // Advance past this occurrence and keep scanning.
        let after = &cursor[pos + 1..];
        cursor = after;
    }
    false
}

fn detect_operation_family(line: &str) -> Option<OperationFamily> {
    if let Some(family) = copy_operation_family(line) {
        return Some(family);
    }
    if let Some(family) = vec_operation_family(line) {
        return Some(family);
    }
    if let Some(family) = slice_operation_family(line) {
        return Some(family);
    }
    None
}

fn contains_call_name(line: &str, name: &str) -> bool {
    let mut cursor = line;
    while let Some(pos) = cursor.find(name) {
        let before = cursor[..pos].chars().next_back();
        let after = &cursor[pos + name.len()..];
        let starts_on_boundary = before.is_none_or(|ch| !is_ident_continue(ch));
        if starts_on_boundary && call_suffix(after) {
            return true;
        }
        cursor = &after[after
            .char_indices()
            .next()
            .map_or(after.len(), |(idx, ch)| idx + ch.len_utf8())..];
    }
    false
}

fn unsafe_block_contains_call(line: &str) -> bool {
    let Some(after_unsafe) = unsafe_keyword_tail(line) else {
        return false;
    };
    let Some((_before_block, after_open)) = after_unsafe.split_once('{') else {
        return false;
    };
    after_open.contains('(') && after_open.contains(')')
}

/// Returns true when the first expression inside a top-level unsafe block is a
/// **ref-wrapped** raw-pointer dereference: `unsafe { &*ptr }`, `unsafe { &mut *ptr }`,
/// `unsafe { &mut *self.value.get() }`, etc.
///
/// Bare derefs (`unsafe { *ptr }`) are intentionally excluded: those are already
/// correctly handled by the syntax scanner's `PREFIX_EXPR` path and do not need a
/// fallback card.  This function is only for the ref-wrapped forms that confuse the
/// generic `unsafe_block_contains_call` test via the method-call parentheses.
///
/// "Top-level" means the `unsafe` keyword appears at the start of the trimmed text,
/// so that nested forms like `f(unsafe { &mut *ptr })` are handled exclusively by
/// the syntax scanner and do not produce a spurious fallback card.
fn unsafe_block_content_is_ref_deref(line: &str) -> bool {
    // Only handle blocks where `unsafe` is the start of the statement; nested
    // `f(unsafe { ... })` forms are correctly classified by the syntax scanner.
    if !line.starts_with("unsafe") {
        return false;
    }
    let Some(after_unsafe) = unsafe_keyword_tail(line) else {
        return false;
    };
    let Some((_before_block, after_open)) = after_unsafe.split_once('{') else {
        return false;
    };
    // Only the ref-wrapped forms: content must start with `&` (optionally followed by
    // `mut`) and then have a single `*` deref.  Bare `*ptr` content is excluded.
    let content = after_open.trim_start();
    content.starts_with('&') && is_raw_pointer_deref(content)
}

fn unsafe_keyword_tail(line: &str) -> Option<&str> {
    let mut cursor = line;
    while let Some(pos) = cursor.find("unsafe") {
        let before = cursor[..pos].chars().next_back();
        let after = &cursor[pos + "unsafe".len()..];
        let starts_on_boundary = before.is_none_or(|ch| !is_ident_continue(ch));
        let ends_on_boundary = after.chars().next().is_none_or(|ch| !is_ident_continue(ch));
        if starts_on_boundary && ends_on_boundary {
            return Some(after);
        }
        cursor = &after[after
            .char_indices()
            .next()
            .map_or(after.len(), |(idx, ch)| idx + ch.len_utf8())..];
    }
    None
}

fn call_suffix(after_name: &str) -> bool {
    let rest = after_name.trim_start();
    if rest.starts_with('(') {
        return true;
    }
    rest.strip_prefix("::")
        .is_some_and(|after_colons| after_colons.trim_start().starts_with('<'))
}

fn is_ident_continue(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphanumeric()
}

#[derive(Clone, Debug)]
pub(super) struct DetectedSyntaxSite<'src> {
    line: usize,
    end_line: usize,
    column: usize,
    start: usize,
    end: usize,
    kind: UnsafeSiteKind,
    family: OperationFamily,
    card_snippet: String,
    source_snippet: &'src str,
}

fn detect_syntax_sites<'src>(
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
    let operation_blocks = operation_block_starts(parsed);
    let mut outside_scope = BTreeSet::new();
    let nonnull =
        disposition::nonnull_call_decisions(&parsed.nodes, !parsed.parse_errors.is_empty());
    for fact in &parsed.nodes {
        let Some((kind, family)) = detect_syntax_site(SyntaxSiteCtx {
            fact,
            source: parsed.text,
            operation_blocks: &operation_blocks,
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
            source_snippet: fact.snippet,
        });
    }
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

fn without_parent_duplicate_operations(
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

fn syntax_owner(site: &DetectedSyntaxSite<'_>, lines: &[&str], idx: usize) -> Option<String> {
    match site.kind {
        UnsafeSiteKind::UnsafeFn => parse_fn_name(site.source_snippet),
        UnsafeSiteKind::UnsafeTrait => parse_trait_name(site.source_snippet),
        UnsafeSiteKind::UnsafeImpl
        | UnsafeSiteKind::UnsafeImplSend
        | UnsafeSiteKind::UnsafeImplSync => parse_impl_owner(site.source_snippet),
        UnsafeSiteKind::ExternBlock => {
            parse_fn_name(site.source_snippet).or_else(|| find_extern_block_owner(lines, idx))
        }
        UnsafeSiteKind::StaticMut => parse_static_mut_name(site.source_snippet),
        UnsafeSiteKind::Operation if site.family == OperationFamily::TargetFeature => {
            find_following_fn_owner(lines, idx)
        }
        _ => None,
    }
    .or_else(|| find_owner(lines, idx))
}

fn syntax_site_covers_fallback(
    syntax_sites: &[DetectedSyntaxSite<'_>],
    line: usize,
    kind: &UnsafeSiteKind,
    family: &OperationFamily,
) -> bool {
    if *kind == UnsafeSiteKind::Operation && *family == OperationFamily::UnsafeFnCall {
        return syntax_sites.iter().any(|site| {
            ((site.kind == UnsafeSiteKind::FfiCall && site.family == OperationFamily::Ffi)
                || (site.kind == UnsafeSiteKind::Operation
                    && matches!(
                        site.family,
                        OperationFamily::Ffi | OperationFamily::StaticMut
                    )))
                && site.line <= line
                && line <= site.end_line
        });
    }
    if !matches!(
        kind,
        UnsafeSiteKind::UnsafeFn
            | UnsafeSiteKind::UnsafeTrait
            | UnsafeSiteKind::UnsafeImpl
            | UnsafeSiteKind::UnsafeImplSend
            | UnsafeSiteKind::UnsafeImplSync
            | UnsafeSiteKind::ExternBlock
            | UnsafeSiteKind::StaticMut
    ) {
        return false;
    }
    syntax_sites.iter().any(|site| {
        site.kind == *kind && site.family == *family && site.line <= line && line <= site.end_line
    })
}

fn syntax_operation_covers_fallback(
    syntax_sites: &[DetectedSyntaxSite<'_>],
    line: usize,
    family: &OperationFamily,
) -> bool {
    syntax_sites.iter().any(|site| {
        site.kind == UnsafeSiteKind::Operation
            && site.family == *family
            && site.line <= line
            && line <= site.end_line
    })
}

fn fallback_unsafe_block_contains_specific_operation(lines: &[&str], start_idx: usize) -> bool {
    let mut line_comment_state = LineCommentState::default();
    let mut entered = false;
    let mut saw_open = false;
    let mut depth = 0usize;
    let mut block_text = String::new();

    for (idx, raw) in lines.iter().enumerate().skip(start_idx).take(80) {
        let detection_line = line_for_text_detection(raw, &mut line_comment_state);
        let trimmed = detection_line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if !entered {
            if trimmed.contains("unsafe {") || trimmed == "unsafe" {
                entered = true;
            } else {
                continue;
            }
        } else if fallback_line_is_specific_operation(trimmed) {
            return true;
        } else {
            if !block_text.is_empty() {
                block_text.push(' ');
            }
            block_text.push_str(trimmed);
            if fallback_line_is_specific_operation(&block_text) {
                return true;
            }
        }

        for ch in trimmed.chars() {
            match ch {
                '{' => {
                    saw_open = true;
                    depth += 1;
                }
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        if idx > start_idx && saw_open && depth == 0 {
            return false;
        }
    }
    false
}

fn fallback_line_is_specific_operation(trimmed: &str) -> bool {
    matches!(
        detect_site(trimmed),
        Some((UnsafeSiteKind::Operation, family))
            if !matches!(family, OperationFamily::Unknown | OperationFamily::UnsafeFnCall)
    )
}

fn syntax_site_uses_exact_range(kind: &UnsafeSiteKind) -> bool {
    matches!(
        kind,
        UnsafeSiteKind::UnsafeFn
            | UnsafeSiteKind::UnsafeTrait
            | UnsafeSiteKind::UnsafeImpl
            | UnsafeSiteKind::UnsafeImplSend
            | UnsafeSiteKind::UnsafeImplSync
            | UnsafeSiteKind::ExternBlock
            | UnsafeSiteKind::StaticMut
    )
}

struct SyntaxSiteCtx<'a> {
    fact: &'a SyntaxNodeFact<'a>,
    source: &'a str,
    operation_blocks: &'a BTreeSet<usize>,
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
            || declaration_prefix(fact.snippet)
                .lines()
                .any(line_contains_unsafe_fn_declaration))
    {
        return None;
    }
    let compact = one_line(fact.snippet);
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
        SyntaxKind::PREFIX_EXPR
            if is_raw_pointer_deref(&compact)
                && !deref_operand_is_get_unchecked_call(&compact)
                && matches!(fact.scope, UnsafeScope::Block(_)) =>
        {
            let family = if prefix_deref_is_assignment_target(fact, source) {
                OperationFamily::RawPointerWrite
            } else {
                OperationFamily::RawPointerDeref
            };
            Some((UnsafeSiteKind::Operation, family))
        }
        SyntaxKind::CALL_EXPR | SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::MACRO_EXPR => {
            let result = detect_site(&syntax_detection_text(&compact));
            if matches!(
                result,
                Some((UnsafeSiteKind::Operation, OperationFamily::NonNullUnchecked,))
            ) && matches!(
                nonnull.disposition_for_node(fact.start, fact.end),
                Some(disposition::FamilyDisposition::CleanMiss { .. })
            ) {
                return None;
            }
            result
        }
        _ => None,
    }
}

fn declaration_prefix(compact: &str) -> &str {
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
    let compact = one_line(fact.snippet);
    match kind {
        UnsafeSiteKind::UnsafeBlock => "unsafe {".to_string(),
        UnsafeSiteKind::UnsafeFn
        | UnsafeSiteKind::UnsafeTrait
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

/// These names also occur on safe types. Syntax and text detection must
/// agree about which candidates require an enclosing unsafe context.
fn needs_unsafe_scope(kind: &UnsafeSiteKind, family: &OperationFamily) -> bool {
    *kind == UnsafeSiteKind::Operation
        && matches!(
            family,
            OperationFamily::PointerArithmetic
                | OperationFamily::VecSetLen
                | OperationFamily::SliceFromRawParts
                | OperationFamily::MaybeUninitAssumeInit
                | OperationFamily::StrFromUtf8Unchecked
                | OperationFamily::Zeroed
                | OperationFamily::UnwrapUnchecked
                | OperationFamily::NonNullUnchecked
                | OperationFamily::UnreachableUnchecked
                | OperationFamily::DropInPlace
                | OperationFamily::BoxFromRaw
        )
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
    // Mask before joining lines so a line comment cannot erase later calls.
    let mut state = LineCommentState::default();
    let mut code = String::with_capacity(fact.snippet.len());
    for line in fact.snippet.lines() {
        code.push_str(&line_for_text_detection(line, &mut state));
        code.push(' ');
    }
    let masked = normalize_call_spacing(&one_line(&code));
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

/// Returns true when `compact` is a raw-pointer dereference expression, optionally
/// wrapped in a shared or mutable borrow (`&*expr`, `&mut *expr`).
///
/// Accepts:
/// - `*expr`          (bare deref)
/// - `&*expr`         (shared borrow of deref, no space between `&` and `*`)
/// - `& *expr`        (shared borrow of deref, space — produced by compact_whitespace)
/// - `&mut *expr`     (mutable borrow of deref, the common UnsafeCell pattern)
/// - `& mut *expr`    (mutable-borrow-of-deref with spaces — produced by compact_whitespace)
///
/// Rejects:
/// - `**expr`         (double deref — different hazard, handled separately)
/// - `&mut expr`      (borrow of call result with no leading `*` — stays unsafe_fn_call)
/// - `&expr`          (plain borrow with no deref — stays unsafe_fn_call)
fn is_raw_pointer_deref(compact: &str) -> bool {
    // Strip an optional borrow prefix (&, &mut, or spaced variants) to obtain the
    // inner expression, then verify the very next character is a single `*` (deref),
    // never `**` (double-deref, a distinct hazard).
    let after_borrow = compact
        .strip_prefix("&mut ")
        .or_else(|| compact.strip_prefix("& mut "))
        .or_else(|| compact.strip_prefix("& "));
    let inner = match after_borrow {
        Some(rest) => rest,
        None => {
            // Handle `&*expr` (no space between `&` and `*`) and bare `*expr`.
            compact.strip_prefix('&').unwrap_or(compact)
        }
    };
    inner.starts_with('*') && !inner.starts_with("**")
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
fn deref_operand_is_get_unchecked_call(compact: &str) -> bool {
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

fn is_raw_pointer_write(line: &str) -> bool {
    // `ptr::write*` forms: anchored so that an alias segment ending in `ptr`
    // (e.g. `registry_ptr::write_entry`) does not match.
    line_contains_anchored_ptr_path(line, "write")
        || line_contains_anchored_ptr_path(line, "write_volatile")
        || line_contains_anchored_ptr_path(line, "write_bytes")
        // Method-call forms are already anchored by the preceding `.`:
        || line.contains(".write_volatile(")
        || line.contains("ptr.write(")
        || line.contains("ptr.write_volatile(")
        || line.contains("ptr.write_bytes(")
        || line.contains(".as_mut_ptr().write(")
        || line.contains(".as_mut_ptr().write_volatile(")
        || line.contains(".as_mut_ptr().write_bytes")
        || line.contains(".cast_mut().write(")
        || line.contains(".cast_mut().write_volatile(")
        || line.contains(".cast_mut().write_bytes")
        || (line.contains(".cast::<") && line.contains(".write("))
        || (line.contains(".cast::<") && line.contains(".write_volatile("))
        || (line.contains(".cast::<") && line.contains(".write_bytes"))
}

fn is_raw_pointer_write_unaligned(line: &str) -> bool {
    // `ptr::write_unaligned` is anchored via `line_contains_anchored_ptr_path`
    // to reject alias segments like `foo_ptr::write_unaligned`.
    line_contains_anchored_ptr_path(line, "write_unaligned") || line.contains(".write_unaligned(")
}

fn assignment_operator_start(text: &str) -> Option<usize> {
    const COMPOUND_ASSIGNMENTS: &[&str] =
        &["+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>="];
    for operator in COMPOUND_ASSIGNMENTS {
        if let Some(idx) = text.find(operator) {
            return Some(idx);
        }
    }
    for (idx, ch) in text.char_indices() {
        if ch != '=' {
            continue;
        }
        let previous = text[..idx].chars().next_back();
        let next = text[idx + ch.len_utf8()..].chars().next();
        if !matches!(previous, Some('=' | '!' | '<' | '>')) && !matches!(next, Some('=' | '>')) {
            return Some(idx);
        }
    }
    None
}

fn starts_with_assignment_operator(text: &str) -> bool {
    assignment_operator_start(text).is_some_and(|idx| idx == 0)
}

/// Returns `true` when `line` contains the literal text `ptr::<suffix>` where
/// `ptr` is a genuine path segment — not an extended identifier whose tail
/// happens to spell `ptr`, such as `registry_ptr::read_entry`.
///
/// Concretely: the character immediately before `ptr` must not be an
/// ident-continue char (`[a-zA-Z0-9_]`).  A preceding `:` (e.g. in
/// `std::ptr::read` or `core::ptr::read`) is permitted because it indicates
/// a valid qualified path, not an extended identifier.  This is intentionally
/// narrower than the FFI boundary check, which also rejects `:` to prevent
/// inner path segments from matching the `libc::` prefix.
fn line_contains_anchored_ptr_path(line: &str, suffix: &str) -> bool {
    let needle = format!("ptr::{suffix}");
    let mut cursor = line;
    let mut offset = 0usize;
    while let Some(pos) = cursor.find(needle.as_str()) {
        let absolute = offset + pos;
        let before = line[..absolute].chars().next_back();
        // Reject only ident-continue chars: these turn `ptr` into the tail of
        // a longer identifier (e.g. `registry_ptr`).  Colons are allowed so
        // that `std::ptr::read` and `core::ptr::read` still match.
        let starts_on_boundary = before.is_none_or(|ch| !is_ident_continue(ch));
        if starts_on_boundary {
            return true;
        }
        let skip = pos + needle.len();
        offset += skip;
        cursor = &cursor[skip..];
    }
    false
}

fn operation_block_starts(parsed: &ParsedSource<'_>) -> BTreeSet<usize> {
    parsed
        .nodes
        .iter()
        .filter_map(|fact| {
            let UnsafeScope::Block(start) = fact.scope else {
                return None;
            };
            is_syntax_operation(fact).then_some(start)
        })
        .collect()
}

fn is_syntax_operation(fact: &SyntaxNodeFact<'_>) -> bool {
    match fact.kind {
        SyntaxKind::PREFIX_EXPR => is_raw_pointer_deref(&one_line(fact.snippet)),
        SyntaxKind::CALL_EXPR | SyntaxKind::METHOD_CALL_EXPR | SyntaxKind::MACRO_EXPR => {
            matches!(
                detect_site(&syntax_detection_text(&one_line(fact.snippet))),
                Some((UnsafeSiteKind::Operation, _family))
            )
        }
        _ => false,
    }
}

fn normalize_call_spacing(text: &str) -> String {
    text.replace(" (", "(")
}

fn syntax_detection_text(compact: &str) -> String {
    let mut state = LineCommentState::default();
    normalize_call_spacing(line_for_text_detection(compact, &mut state).trim())
}

fn site_key(
    line: usize,
    kind: &UnsafeSiteKind,
    family: &OperationFamily,
) -> (usize, String, String) {
    (line, kind.as_str().to_string(), family.as_str().to_string())
}

fn visibility_for_snippet(snippet: &str) -> &'static str {
    let compact = one_line(snippet);
    if is_restricted_pub_visibility(&compact) {
        // pub(crate), pub(super), pub(in path) — visible within the crate or
        // module but not part of the public API surface.
        "restricted"
    } else if compact.starts_with("pub ") || compact.contains(" pub ") {
        "public"
    } else {
        "private"
    }
}

/// Returns `true` for `pub(crate)`, `pub(super)`, and `pub(in …)` qualifiers.
/// These restrict visibility below the crate boundary and are NOT public API —
/// Clippy's `missing_safety_doc` lint only fires for unrestricted `pub`.
fn is_restricted_pub_visibility(compact: &str) -> bool {
    compact.starts_with("pub(crate)")
        || compact.starts_with("pub(super)")
        || compact.starts_with("pub(in ")
        || compact.contains(" pub(crate)")
        || compact.contains(" pub(super)")
        || compact.contains(" pub(in ")
}

fn is_public_api_surface(kind: &UnsafeSiteKind, snippet: &str) -> bool {
    if !matches!(
        kind,
        UnsafeSiteKind::UnsafeFn
            | UnsafeSiteKind::UnsafeTrait
            | UnsafeSiteKind::UnsafeImpl
            | UnsafeSiteKind::UnsafeImplSend
            | UnsafeSiteKind::UnsafeImplSync
    ) {
        return false;
    }
    // Only unrestricted `pub` is the public API surface.  `pub(crate)`,
    // `pub(super)`, and `pub(in …)` are restricted-visibility and must not be
    // reported as public API.
    let compact = one_line(snippet);
    !is_restricted_pub_visibility(&compact)
        && (compact.starts_with("pub ") || compact.contains(" pub "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEMP_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn duplicate_operation_pruning_removes_containing_parent_operation() {
        let parent = DetectedSyntaxSite {
            line: 1,
            end_line: 1,
            column: 1,
            start: 10,
            end: 100,
            kind: UnsafeSiteKind::Operation,
            family: OperationFamily::RawPointerRead,
            card_snippet: "unsafe { ptr.read() }".to_string(),
            source_snippet: "unsafe { ptr.read() }",
        };
        let child = DetectedSyntaxSite {
            line: 1,
            end_line: 1,
            column: 10,
            start: 25,
            end: 45,
            kind: UnsafeSiteKind::Operation,
            family: OperationFamily::RawPointerRead,
            card_snippet: "ptr.read()".to_string(),
            source_snippet: "ptr.read()",
        };

        let sites = without_parent_duplicate_operations(vec![parent, child]);

        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].card_snippet, "ptr.read()");
    }

    #[test]
    fn deref_of_get_unchecked_call_is_recognized() {
        for compact in [
            "*slice.get_unchecked(i)",
            "*slice.get_unchecked_mut(i)",
            "*(slice.get_unchecked(i))",
            "&mut *slice.get_unchecked_mut(i)",
            "*slice.get_unchecked(i + 1)",
        ] {
            assert!(
                deref_operand_is_get_unchecked_call(compact),
                "`{compact}` should count as deref-of-get_unchecked"
            );
        }
    }

    #[test]
    fn deref_of_other_expressions_is_not_get_unchecked() {
        for compact in [
            // Genuine raw deref: no get_unchecked call at all.
            "*ptr",
            // Nested call: the dereferenced value is whatever `foo` returns.
            "*foo(bar.get_unchecked(i))",
            // Marker inside a string literal must not suppress the card.
            "*ptr /* .get_unchecked(i) */",
            // get_unchecked with trailing tokens is not a bare deref of the call.
            "*slice.get_unchecked(i).field",
        ] {
            assert!(
                !deref_operand_is_get_unchecked_call(compact),
                "`{compact}` must still card as a deref"
            );
        }
    }

    #[test]
    fn text_detection_ignores_comment_only_unsafe_tokens() {
        let mut state = LineCommentState::default();

        let line = line_for_text_detection("// unsafe { ptr::read(ptr) }", &mut state);

        assert!(line.trim().is_empty());
        assert_eq!(detect_site(line.trim()), None);
    }

    #[test]
    fn text_detection_ignores_block_comment_unsafe_tokens() {
        let mut state = LineCommentState::default();

        let first = line_for_text_detection("/* unsafe {", &mut state);
        let second = line_for_text_detection("ptr::read(ptr); */ pub fn safe() {}", &mut state);

        assert!(first.trim().is_empty());
        assert_eq!(second.trim(), "pub fn safe() {}");
        assert_eq!(detect_site(second.trim()), None);
    }

    #[test]
    fn text_detection_ignores_string_literal_unsafe_tokens_but_preserves_extern_abi() {
        let mut state = LineCommentState::default();

        let string_line = line_for_text_detection(
            "let text = \"unsafe { core::ptr::read(ptr) }\";",
            &mut state,
        );
        let extern_line = line_for_text_detection("unsafe extern \"C\" {", &mut state);

        assert_eq!(detect_site(string_line.trim()), None);
        assert_eq!(
            detect_site(extern_line.trim()),
            Some((UnsafeSiteKind::ExternBlock, OperationFamily::Ffi))
        );
    }

    #[test]
    fn text_detection_ignores_unsafe_substrings_in_safe_identifiers() {
        assert_eq!(
            detect_site("let output = unsafe_review_core::analyze(AnalyzeInput { root, scope })?;"),
            None
        );
        assert_eq!(
            detect_site("after_unsafe.split_once('{').map(|(_open, after)| after)"),
            None
        );
        assert_eq!(
            detect_site("unsafe { ffi::call(ptr) }"),
            Some((UnsafeSiteKind::Operation, OperationFamily::UnsafeFnCall))
        );
    }

    #[test]
    fn text_detection_does_not_classify_extern_crate_as_ffi() {
        assert_eq!(detect_site("extern crate std;"), None);
        assert_eq!(detect_site("pub extern crate alloc;"), None);
        assert_eq!(
            detect_site("unsafe extern \"C\" {"),
            Some((UnsafeSiteKind::ExternBlock, OperationFamily::Ffi))
        );
    }

    #[test]
    fn syntax_detection_classifies_known_extern_calls_as_ffi_calls() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "unsafe extern \"C\" {\n    fn strlen(ptr: *const u8) -> usize;\n}\n\npub fn len(ptr: *const u8) -> usize {\n    // SAFETY: caller provides a C string pointer.\n    unsafe { strlen(ptr) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -7,1 +7,1 @@\n+    unsafe { strlen(ptr) }\n",
        );

        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(sites.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(sites[0].site.kind, UnsafeSiteKind::FfiCall);
        assert_eq!(sites[0].operation.family, OperationFamily::Ffi);
        assert_eq!(sites[0].site.owner, Some("len".to_string()));
        assert_eq!(sites[0].site.snippet, "unsafe { strlen(ptr) }");
        Ok(())
    }

    #[test]
    fn extern_static_names_distinguish_mutability() {
        let lines: Vec<&str> = vec![
            "unsafe extern \"C\" {",
            "    static ERRNO: i32;",
            "    pub static mut COUNTER: u32;",
            "    fn strlen(ptr: *const u8) -> usize;",
            "}",
            "static SAFE: i32 = 0;",
        ];
        let statics = extern_static_names(&lines);
        assert!(statics.immutable.contains("ERRNO"));
        assert!(statics.mutable.contains("COUNTER"));
        assert!(!statics.immutable.contains("SAFE"));
        assert!(!statics.mutable.contains("ERRNO"));
    }

    #[test]
    fn extern_collectors_ignore_fn_pointer_statics_and_following_locals() {
        let lines = vec![
            "static CB: extern \"C\" fn() = cb;",
            "static LOCAL: i32 = 0;",
            "extern \"C\" fn helper() {}",
            "static ALSO_LOCAL: u32 = 0;",
        ];
        let statics = extern_static_names(&lines);
        assert!(statics.immutable.is_empty(), "{statics:?}");
        assert!(statics.mutable.is_empty(), "{statics:?}");
        assert!(extern_fn_names(&lines).is_empty());
    }

    #[test]
    fn shadowed_local_names_include_params_after_fn_pointer_params() -> Result<(), String> {
        let source = "pub fn f(cb: fn(i32), ERRNO: i32) -> i32 { unsafe { ERRNO } }";
        let start = source
            .find("unsafe {")
            .ok_or("test source must contain an unsafe block")?;
        let names = shadowed_local_names(source, start);
        assert!(names.contains("ERRNO"), "{names:?}");
        assert!(names.contains("cb"), "{names:?}");
        Ok(())
    }

    #[test]
    fn extern_static_immutable_bare_read_cards_as_ffi() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "unsafe extern \"C\" {\n    static ERRNO: i32;\n}\n\npub fn current_errno() -> i32 {\n    // SAFETY: ERRNO is set by the foreign runtime before this read.\n    unsafe { ERRNO }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -7,1 +7,1 @@\n+    unsafe { ERRNO }\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(sites.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(sites[0].site.kind, UnsafeSiteKind::Operation);
        assert_eq!(sites[0].operation.family, OperationFamily::Ffi);
        assert_eq!(sites[0].site.snippet, "unsafe { ERRNO }");
        Ok(())
    }

    #[test]
    fn extern_static_mut_bare_use_cards_as_static_mut() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "unsafe extern \"C\" {\n    static mut COUNTER: u32;\n}\n\npub fn bump() -> u32 {\n    // SAFETY: callers serialize access to COUNTER.\n    unsafe { COUNTER += 1; COUNTER }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -7,1 +7,1 @@\n+    unsafe { COUNTER += 1; COUNTER }\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(sites.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(sites[0].site.kind, UnsafeSiteKind::Operation);
        assert_eq!(sites[0].operation.family, OperationFamily::StaticMut);
        Ok(())
    }

    #[test]
    fn extern_static_same_name_safe_binding_does_not_route() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "unsafe extern \"C\" {\n    static ERRNO: i32;\n}\n\npub fn local_errno() -> i32 {\n    let ERRNO = 7;\n    // SAFETY: reads only the local binding above.\n    unsafe { ERRNO }\n}\n\npub fn plain_errno() -> i32 {\n    let ERRNO = 3;\n    ERRNO\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -8,1 +8,1 @@\n+    unsafe { ERRNO }\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            sites
                .iter()
                .all(|site| site.operation.family != OperationFamily::Ffi
                    && site.operation.family != OperationFamily::StaticMut),
            "shadowed binding must not route to extern static families: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn extern_static_declaration_line_is_not_a_bare_use() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "unsafe extern \"C\" {\n    static ERRNO: i32;\n    static mut COUNTER: u32;\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,4 +1,4 @@\n+unsafe extern \"C\" {\n+    static ERRNO: i32;\n+    static mut COUNTER: u32;\n+}\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            sites
                .iter()
                .all(|site| site.site.kind != UnsafeSiteKind::Operation),
            "declaration lines must not double-card as bare uses: {sites:#?}"
        );
        assert!(
            sites
                .iter()
                .any(|site| site.site.kind == UnsafeSiteKind::ExternBlock),
            "extern block declaration card is expected: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn extern_static_bare_use_outside_unsafe_block_does_not_route() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "unsafe extern \"C\" {\n    static ERRNO: i32;\n    static mut COUNTER: u32;\n}\n\npub fn plain_read() -> i32 {\n    { ERRNO }\n}\n\npub fn plain_bump() {\n    { COUNTER += 1; }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -7,1 +7,1 @@\n+    { ERRNO }\n@@ -11,1 +11,1 @@\n+    { COUNTER += 1; }\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            sites
                .iter()
                .all(|site| site.operation.family != OperationFamily::Ffi
                    && site.operation.family != OperationFamily::StaticMut),
            "bare uses outside an unsafe block must not route to extern static families: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn static_mut_names_collect_only_file_local_mutable_statics() {
        let lines: Vec<&str> = vec![
            "unsafe extern \"C\" {",
            "    static mut EXTERNAL: u32;",
            "}",
            "static mut LOCAL: u32 = 0;",
            "pub static mut PUBLIC_MUT: u32 = 0;",
            "static IMMUTABLE: u32 = 0;",
            "mod inner {",
            "    static mut INNER: u32 = 0;",
            "}",
        ];
        let names = static_mut_names(&lines);
        assert!(names.contains("LOCAL"), "{names:?}");
        assert!(names.contains("PUBLIC_MUT"), "{names:?}");
        assert!(names.contains("inner::INNER"), "{names:?}");
        assert!(!names.contains("EXTERNAL"), "{names:?}");
        assert!(!names.contains("IMMUTABLE"), "{names:?}");
    }

    #[test]
    fn local_static_mut_bare_use_cards_as_static_mut() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "static mut COUNTER: u32 = 0;\n\npub fn bump() -> u32 {\n    // SAFETY: callers serialize access to COUNTER.\n    unsafe { COUNTER += 1; COUNTER }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -6,1 +6,1 @@\n+    unsafe { COUNTER += 1; COUNTER }\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(sites.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(sites[0].site.kind, UnsafeSiteKind::Operation);
        assert_eq!(sites[0].operation.family, OperationFamily::StaticMut);
        assert_eq!(sites[0].site.snippet, "unsafe { COUNTER += 1; COUNTER }");
        Ok(())
    }

    #[test]
    fn local_immutable_static_bare_use_does_not_route() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "static VALUE: u32 = 42;\n\npub fn read() -> u32 {\n    unsafe { VALUE }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -4,1 +4,1 @@\n+    unsafe { VALUE }\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            sites
                .iter()
                .all(|site| site.operation.family != OperationFamily::StaticMut
                    && site.operation.family != OperationFamily::Ffi),
            "immutable file-local static must not route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn local_static_mut_same_name_safe_binding_does_not_route() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "static mut COUNTER: u32 = 0;\n\npub fn local_counter() -> u32 {\n    let COUNTER = 7;\n    // SAFETY: reads only the local binding above.\n    unsafe { COUNTER }\n}\n\npub fn param_counter(COUNTER: u32) -> u32 {\n    unsafe { COUNTER }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -6,1 +6,1 @@\n+    unsafe { COUNTER }\n@@ -10,1 +10,1 @@\n+    unsafe { COUNTER }\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            sites
                .iter()
                .all(|site| !(site.site.kind == UnsafeSiteKind::Operation
                    && site.operation.family == OperationFamily::StaticMut)),
            "shadowed binding must not route to StaticMut: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn local_static_mut_declaration_line_is_not_a_bare_use() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), "static mut COUNTER: u32 = 0;\n")
            .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,1 +1,1 @@\n+static mut COUNTER: u32 = 0;\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            sites
                .iter()
                .all(|site| site.site.kind != UnsafeSiteKind::Operation),
            "declaration line must not double-card as a bare use: {sites:#?}"
        );
        assert!(
            sites
                .iter()
                .any(|site| site.site.kind == UnsafeSiteKind::StaticMut),
            "static mut declaration card is expected: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn local_static_mut_bare_use_outside_unsafe_block_does_not_route() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "static mut COUNTER: u32 = 0;\n\npub fn plain_bump() {\n    { COUNTER += 1; }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -4,1 +4,1 @@\n+    { COUNTER += 1; }\n",
        );
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            sites
                .iter()
                .all(|site| !(site.site.kind == UnsafeSiteKind::Operation
                    && site.operation.family == OperationFamily::StaticMut)),
            "bare use outside an unsafe block must not route to StaticMut: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn syntax_detection_classifies_qualified_same_file_extern_calls_as_ffi_calls()
    -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "mod ffi {\n    unsafe extern \"C\" {\n        pub(super) fn strlen(ptr: *const u8) -> usize;\n    }\n}\n\npub fn len(ptr: *const u8) -> usize {\n    // SAFETY: caller provides a C string pointer.\n    unsafe { ffi::strlen(ptr) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -9,1 +9,1 @@\n+    unsafe { ffi::strlen(ptr) }\n",
        );

        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(sites.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(sites[0].site.kind, UnsafeSiteKind::FfiCall);
        assert_eq!(sites[0].operation.family, OperationFamily::Ffi);
        assert_eq!(sites[0].site.owner, Some("len".to_string()));
        assert_eq!(sites[0].site.snippet, "unsafe { ffi::strlen(ptr) }");
        Ok(())
    }

    #[test]
    fn syntax_detection_classifies_libc_path_calls_as_ffi_calls() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn len(ptr: *const i8) -> usize {\n    // SAFETY: caller provides a C string pointer.\n    unsafe { libc::strlen(ptr) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -3,1 +3,1 @@\n+    unsafe { libc::strlen(ptr) }\n",
        );

        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(sites.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(sites[0].site.kind, UnsafeSiteKind::FfiCall);
        assert_eq!(sites[0].operation.family, OperationFamily::Ffi);
        assert_eq!(sites[0].site.owner, Some("len".to_string()));
        assert_eq!(sites[0].site.snippet, "unsafe { libc::strlen(ptr) }");
        Ok(())
    }

    #[test]
    fn syntax_detection_keeps_local_libc_module_calls_generic() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "mod libc {\n    pub unsafe fn strlen(_ptr: *const i8) -> usize { 0 }\n}\n\npub fn len(ptr: *const i8) -> usize {\n    // SAFETY: fixture exercises a local module named libc, not a foreign call.\n    unsafe { libc::strlen(ptr) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -7,1 +7,1 @@\n+    unsafe { libc::strlen(ptr) }\n",
        );

        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(sites.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(sites[0].site.kind, UnsafeSiteKind::Operation);
        assert_eq!(sites[0].operation.family, OperationFamily::UnsafeFnCall);
        assert_eq!(sites[0].site.owner, Some("len".to_string()));
        assert_eq!(sites[0].site.snippet, "unsafe { libc::strlen(ptr) }");
        Ok(())
    }

    #[test]
    fn syntax_detection_keeps_non_boundary_libc_text_as_generic_unsafe_call() -> Result<(), String>
    {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "unsafe extern \"C\" {\n    fn strlen(ptr: *const i8) -> usize;\n}\n\nmod mylibc {\n    pub unsafe fn strlen(_ptr: *const i8) -> usize { 0 }\n}\n\npub fn len(ptr: *const i8) -> usize {\n    // SAFETY: fixture exercises a local module whose name merely contains libc.\n    unsafe { mylibc::strlen(ptr) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -11,1 +11,1 @@\n+    unsafe { mylibc::strlen(ptr) }\n",
        );

        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().collect();

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(sites.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(sites[0].site.kind, UnsafeSiteKind::Operation);
        assert_eq!(sites[0].operation.family, OperationFamily::UnsafeFnCall);
        assert_eq!(sites[0].site.owner, Some("len".to_string()));
        Ok(())
    }

    #[test]
    fn text_detection_does_not_classify_imported_operation_paths() {
        assert_eq!(detect_site("use core::ptr::copy_nonoverlapping;"), None);
        assert_eq!(
            detect_site("pub use core::mem::transmute as cast_value;"),
            None
        );
        assert_eq!(
            detect_site("pub use core::mem::transmute_copy as copy_bits;"),
            None
        );
        assert_eq!(
            detect_site("core::ptr::copy_nonoverlapping(src, dst, len);"),
            Some((
                UnsafeSiteKind::Operation,
                OperationFamily::CopyNonOverlapping
            ))
        );
        assert_eq!(
            detect_site("core::ptr::copy(src, dst, len);"),
            Some((UnsafeSiteKind::Operation, OperationFamily::PtrCopy))
        );
        assert_eq!(
            detect_site("core::ptr::replace(dst, value);"),
            Some((UnsafeSiteKind::Operation, OperationFamily::PtrReplace))
        );
        assert_eq!(
            detect_site("core::mem::transmute_copy::<u8, bool>(&value);"),
            Some((UnsafeSiteKind::Operation, OperationFamily::Transmute))
        );
        assert_eq!(
            detect_site("unsafe { slot.assume_init_read() }"),
            Some((
                UnsafeSiteKind::Operation,
                OperationFamily::MaybeUninitAssumeInit
            ))
        );
        assert_eq!(
            detect_site("unsafe { MaybeUninit::array_assume_init(buf) }"),
            Some((
                UnsafeSiteKind::Operation,
                OperationFamily::MaybeUninitAssumeInit
            ))
        );
    }

    #[test]
    fn parses_generic_unsafe_impl_owner() {
        assert_eq!(
            parse_impl_owner("unsafe impl<T: Send> Send for Sender<T> {}").as_deref(),
            Some("Sender")
        );
        assert_eq!(
            parse_impl_owner("unsafe impl<'a, T: Sync> Sync for Receiver<'a, T> {}").as_deref(),
            Some("Receiver")
        );
        assert_eq!(
            parse_impl_owner("impl<T> Buffer<T> {").as_deref(),
            Some("Buffer")
        );
    }

    #[test]
    fn parses_generic_unsafe_impl_trait_name() {
        assert_eq!(
            parse_impl_trait_name("unsafe impl<T: Send> Sync for Sender<T> {}").as_deref(),
            Some("Sync")
        );
        assert_eq!(
            parse_impl_trait_name("unsafe impl<T: Sync> core::marker::Send for Sender<T> {}")
                .as_deref(),
            Some("Send")
        );
        assert_eq!(parse_impl_trait_name("impl<T> Buffer<T> {"), None);
    }

    #[test]
    fn text_detection_uses_implemented_send_sync_trait_not_bounds() {
        assert_eq!(
            detect_site("unsafe impl<T: Send> Sync for Sender<T> {}"),
            Some((
                UnsafeSiteKind::UnsafeImplSync,
                OperationFamily::UnsafeImplSendSync
            ))
        );
        assert_eq!(
            detect_site("unsafe impl<T: Sync> Send for Sender<T> {}"),
            Some((
                UnsafeSiteKind::UnsafeImplSend,
                OperationFamily::UnsafeImplSendSync
            ))
        );
    }

    #[test]
    fn text_detection_distinguishes_target_feature_attributes_from_cfg_checks() {
        assert_eq!(detect_site("#[cfg(target_feature = \"neon\")]"), None);
        assert_eq!(detect_site("#[cfg(not(target_feature = \"neon\"))]"), None);
        assert_eq!(
            detect_site("#[target_feature(enable = \"neon\")]"),
            Some((UnsafeSiteKind::Operation, OperationFamily::TargetFeature))
        );
        assert_eq!(
            detect_site(
                "#[cfg_attr(target_arch = \"aarch64\", target_feature(enable = \"neon\"))]"
            ),
            Some((UnsafeSiteKind::Operation, OperationFamily::TargetFeature))
        );
    }

    #[test]
    fn target_feature_owner_inference_uses_following_function() {
        let site = DetectedSyntaxSite {
            line: 5,
            end_line: 5,
            column: 1,
            kind: UnsafeSiteKind::Operation,
            family: OperationFamily::TargetFeature,
            source_snippet: "#[target_feature(enable = \"sse2\")]",
            card_snippet: "#[target_feature(enable = \"sse2\")]".to_string(),
            start: 0,
            end: 0,
        };
        let lines = [
            "/// Runs a target-feature-specific path.",
            "///",
            "/// # Safety",
            "/// Callers must check SSE2.",
            "#[target_feature(enable = \"sse2\")]",
            "#[inline]",
            "pub unsafe fn find_raw(data: &[u8]) -> usize {",
            "    data.len()",
            "}",
        ];

        assert_eq!(syntax_owner(&site, &lines, 4), Some("find_raw".to_string()));
    }

    #[test]
    fn owner_inference_ignores_comment_text_when_scanning_backwards() {
        let lines = [
            "fn keep_rest(&mut self) {",
            "    unsafe {",
            "        // Normally `Drop` impl would drop [tail].",
            "        let src = ptr.add(this.idx);",
            "    }",
            "}",
        ];

        assert_eq!(find_owner(&lines, 3), Some("keep_rest".to_string()));
    }

    #[test]
    fn owner_inference_prefers_fn_over_impl_trait_parameters() {
        let lines = [
            "pub fn with_byte(ptr: *mut u8, f: impl FnOnce(&mut u8)) {",
            "    f(unsafe { &mut *ptr });",
            "}",
        ];

        assert_eq!(find_owner(&lines, 1), Some("with_byte".to_string()));
        assert_eq!(find_owner_declaration_index(&lines, 1), Some(0));
    }

    #[test]
    fn owner_inference_ignores_multiline_impl_trait_bounds() {
        let lines = [
            "pub fn try_reserve(",
            "    &mut self,",
            "    hasher: impl Fn(&u8) -> u64,",
            ") {",
            "    unsafe { self.reserve_rehash(hasher) }",
            "}",
        ];

        assert_eq!(find_owner(&lines, 4), Some("try_reserve".to_string()));
        assert_eq!(find_owner_declaration_index(&lines, 4), Some(0));
    }

    #[test]
    fn owner_inference_handles_long_function_bodies() {
        let mut lines = vec!["pub unsafe fn run(ptr: *mut u8) {".to_string()];
        lines.extend((0..120).map(|idx| format!("    let _pad_{idx} = ptr;")));
        lines.push("    unsafe { ptr.drop_in_place() };".to_string());
        lines.push("}".to_string());
        let borrowed = lines.iter().map(String::as_str).collect::<Vec<_>>();

        assert_eq!(find_owner(&borrowed, 121), Some("run".to_string()));
        assert_eq!(find_owner_declaration_index(&borrowed, 121), Some(0));
    }

    #[test]
    fn owner_inference_does_not_cross_closed_function() {
        let mut lines = vec![
            "pub unsafe fn previous(ptr: *mut u8) {".to_string(),
            "    unsafe { ptr.drop_in_place() };".to_string(),
            "}".to_string(),
        ];
        lines.extend((0..12).map(|idx| format!("// gap {idx}")));
        lines.push("unsafe { core::ptr::read(0 as *const u8) };".to_string());
        let borrowed = lines.iter().map(String::as_str).collect::<Vec<_>>();

        assert_eq!(find_owner(&borrowed, 15), None);
        assert_eq!(find_owner_declaration_index(&borrowed, 15), None);
    }

    #[test]
    fn owner_inference_uses_macro_rules_owner() {
        let lines = [
            "macro_rules! spawn_unchecked {",
            "    ($ptr:ident) => {{",
            "        let runnable = unsafe { Runnable::from_raw($ptr) };",
            "        runnable",
            "    }};",
            "}",
        ];

        assert_eq!(find_owner(&lines, 2), Some("spawn_unchecked".to_string()));
        assert_eq!(find_owner_declaration_index(&lines, 2), Some(0));
    }

    #[test]
    fn text_detection_does_not_classify_deref_assignments_as_writes() {
        assert_eq!(detect_site("*ptr = value;"), None);
        assert_eq!(detect_site("*ptr += 1;"), None);
        assert_eq!(detect_site("*next += 1;"), None);
        assert_eq!(detect_site("*ptr == value;"), None);
    }

    #[test]
    fn text_detection_classifies_raw_pointer_write_bytes_as_write() {
        for line in [
            "unsafe { ptr.write_bytes(byte, len) }",
            "unsafe { self.as_mut_ptr().write_bytes(tag.0, self.len()) }",
            "unsafe { core::ptr::write_bytes(ptr, byte, len) }",
        ] {
            assert_eq!(
                detect_site(line),
                Some((UnsafeSiteKind::Operation, OperationFamily::RawPointerWrite)),
                "{line} should be classified as a raw pointer write"
            );
        }
    }

    #[test]
    fn text_detection_classifies_raw_pointer_write_method_forms() {
        for line in [
            "unsafe { ptr.write(value) }",
            "unsafe { buf.as_mut_ptr().write(value) }",
            "unsafe { ptr.cast_mut().write(value) }",
            "unsafe { ptr.cast::<u8>().write(value) }",
        ] {
            assert_eq!(
                detect_site(line),
                Some((UnsafeSiteKind::Operation, OperationFamily::RawPointerWrite)),
                "{line} should be classified as a raw pointer write"
            );
        }
        assert_eq!(detect_site("writer.write_all(bytes)"), None);
    }

    #[test]
    fn text_detection_classifies_unaligned_pointer_write_separately() {
        for line in [
            "unsafe { ptr.write_unaligned(value) }",
            "unsafe { core::ptr::write_unaligned(ptr, value) }",
        ] {
            assert_eq!(
                detect_site(line),
                Some((
                    UnsafeSiteKind::Operation,
                    OperationFamily::RawPointerWriteUnaligned
                )),
                "{line} should be classified as an unaligned raw pointer write"
            );
        }
    }

    #[test]
    fn text_detection_classifies_volatile_pointer_write_as_raw_write() {
        for line in [
            "unsafe { register.write_volatile(value) }",
            "unsafe { core::ptr::write_volatile(register, value) }",
        ] {
            assert_eq!(
                detect_site(line),
                Some((UnsafeSiteKind::Operation, OperationFamily::RawPointerWrite)),
                "{line} should be classified as a raw pointer write"
            );
        }
    }

    #[test]
    fn text_detection_classifies_volatile_pointer_read_as_raw_read() {
        assert_eq!(
            detect_site("unsafe { register.read_volatile() }"),
            Some((UnsafeSiteKind::Operation, OperationFamily::RawPointerRead))
        );
    }

    #[test]
    fn text_detection_classifies_atomic_pointer_null_swap_as_state_transition() {
        assert_eq!(
            detect_site("block = self.head.block.swap(ptr::null_mut(), Ordering::AcqRel);"),
            Some((
                UnsafeSiteKind::Operation,
                OperationFamily::AtomicPointerState
            ))
        );
        assert_eq!(
            detect_site("block = self.head.block.load(Ordering::Acquire);"),
            None
        );
    }

    #[test]
    fn text_detection_classifies_atomic_pointer_fetch_state_transitions() {
        for line in [
            "Shared::from_ptr(self.data.fetch_and(val, order))",
            "Shared::from_ptr(self.data.fetch_or(val, order))",
            "Shared::from_ptr(self.data.fetch_xor(val, order) as *mut ())",
        ] {
            assert_eq!(
                detect_site(line),
                Some((
                    UnsafeSiteKind::Operation,
                    OperationFamily::AtomicPointerState
                )),
                "{line} should be classified as an atomic pointer state transition"
            );
        }
        assert_eq!(detect_site("bits.fetch_and(mask, Ordering::AcqRel);"), None);
    }

    #[test]
    fn text_detection_prefers_inline_asm_over_generic_unsafe_call_wrapper() {
        assert_eq!(
            detect_site("unsafe { core::arch::asm!(\"nop\") }"),
            Some((UnsafeSiteKind::Operation, OperationFamily::InlineAsm))
        );
    }

    #[test]
    fn text_detection_only_classifies_nonnull_new_unchecked_as_nonnull() {
        assert_eq!(
            detect_site("unsafe { NonNull::new_unchecked(ptr) }"),
            Some((UnsafeSiteKind::Operation, OperationFamily::NonNullUnchecked))
        );
        assert_eq!(
            detect_site("unsafe { Pin::new_unchecked(value) }"),
            Some((UnsafeSiteKind::Operation, OperationFamily::PinUnchecked))
        );
        assert_eq!(
            detect_site("unsafe { Some(One::new_unchecked(needle)) }"),
            Some((UnsafeSiteKind::Operation, OperationFamily::UnsafeFnCall))
        );
    }

    #[test]
    fn syntax_detection_classifies_unsafe_raw_pointer_assignments_as_writes() -> Result<(), String>
    {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn write_byte(ptr: *mut u8, value: u8) {\n    unsafe {\n        *ptr = value;\n    }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let operations = sites
            .iter()
            .filter(|site| site.site.kind == UnsafeSiteKind::Operation)
            .collect::<Vec<_>>();
        assert_eq!(operations.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(
            operations[0].operation.family,
            OperationFamily::RawPointerWrite
        );
        assert_eq!(operations[0].site.snippet, "*ptr = value;");
        Ok(())
    }

    #[test]
    fn scan_file_does_not_emit_cards_for_extern_crate_or_unsafe_import_paths() -> Result<(), String>
    {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "extern crate std;\n\nuse core::ptr::copy_nonoverlapping;\npub use core::mem::transmute as cast_value;\n\npub fn len(bytes: &[u8]) -> usize { bytes.len() }\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(sites.is_empty(), "unexpected sites: {sites:#?}");
        Ok(())
    }

    #[test]
    fn scan_file_does_not_emit_cards_for_unsafe_words_in_comments_or_strings() -> Result<(), String>
    {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn safe_text() -> &'static str {\n    /* unsafe { core::ptr::read(ptr) } */\n    \"unsafe { core::ptr::read(ptr) }\"\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(sites.is_empty(), "unexpected sites: {sites:#?}");
        Ok(())
    }

    #[test]
    fn syntax_first_homonym_new_unchecked_is_clean_miss_not_resurrected() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn build(p: *mut u8) -> *mut u8 {\n    unsafe { my_NonNull::new_unchecked(p) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        // The legacy line-substring rule still fires on this homonym; that is
        // exactly the resurrection the structural disposition must suppress.
        assert_eq!(
            nonnull_operation_family("unsafe { my_NonNull::new_unchecked(p) }"),
            Some(OperationFamily::NonNullUnchecked)
        );

        let result = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            result
                .sites
                .iter()
                .all(|site| site.operation.family != OperationFamily::NonNullUnchecked),
            "homonym resurrected NonNullUnchecked: {:#?}",
            result.sites
        );
        let entries: Vec<_> = result
            .fallback_entries
            .iter()
            .filter(|entry| entry.family == OperationFamily::NonNullUnchecked)
            .collect();
        assert_eq!(entries.len(), 1, "entries: {:#?}", result.fallback_entries);
        assert!(!entries[0].entered);
        assert_eq!(entries[0].reason, "structural clean miss");
        Ok(())
    }

    #[test]
    fn syntax_first_nested_homonym_keeps_outer_card_only() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "use core::ptr::NonNull;\n\npub fn nested(p: *mut u8) -> NonNull<u8> {\n    unsafe { NonNull::new_unchecked(\n    my_NonNull::new_unchecked(p)\n) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let result = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let nonnull: Vec<_> = result
            .sites
            .iter()
            .filter(|site| site.operation.family == OperationFamily::NonNullUnchecked)
            .collect();
        assert_eq!(nonnull.len(), 1, "sites: {:#?}", result.sites);
        assert!(
            !nonnull[0].operation.expression.contains("my_NonNull"),
            "homonym kept instead of the real call: {:#?}",
            nonnull[0]
        );
        Ok(())
    }

    #[test]
    fn syntax_first_real_nonnull_call_stays_detected_with_entry() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "use core::ptr::NonNull;\n\npub fn build(p: *mut u8) -> NonNull<u8> {\n    unsafe { NonNull::new_unchecked(p) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let result = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let nonnull: Vec<_> = result
            .sites
            .iter()
            .filter(|site| site.operation.family == OperationFamily::NonNullUnchecked)
            .collect();
        assert_eq!(nonnull.len(), 1, "sites: {:#?}", result.sites);
        let entries: Vec<_> = result
            .fallback_entries
            .iter()
            .filter(|entry| entry.family == OperationFamily::NonNullUnchecked)
            .collect();
        assert_eq!(entries.len(), 1, "entries: {:#?}", result.fallback_entries);
        assert!(entries[0].entered);
        Ok(())
    }

    #[test]
    fn syntax_first_other_new_unchecked_keeps_own_family_without_nonnull_card() -> Result<(), String>
    {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn build(x: u8) -> u8 {\n    unsafe { Foo::new_unchecked(x) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let result = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            result
                .sites
                .iter()
                .all(|site| site.operation.family != OperationFamily::NonNullUnchecked),
            "unexpected NonNull card: {:#?}",
            result.sites
        );
        assert!(
            result
                .sites
                .iter()
                .any(|site| site.operation.family == OperationFamily::UnsafeFnCall),
            "Foo::new_unchecked must keep its own family card: {:#?}",
            result.sites
        );
        Ok(())
    }

    #[test]
    fn scan_file_ignores_nested_block_comments_and_raw_strings() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn safe_text() -> &'static str {\n    /* outer /* unsafe impl Send for Nope {} */ unsafe { core::ptr::read(ptr) } */\n    r#\"unsafe { core::ptr::read(ptr) }\"#\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            sites.is_empty(),
            "nested comments or raw strings should not emit cards: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn text_detection_keeps_code_before_trailing_comment() {
        let mut state = LineCommentState::default();
        let detection_line = line_for_text_detection(
            "    unsafe { core::ptr::read(ptr) } // mention transmute::<u8, bool>",
            &mut state,
        );

        assert_eq!(detection_line.trim(), "unsafe { core::ptr::read(ptr) }");
        assert_eq!(state.block_depth, 0);
        assert_eq!(
            detect_site(detection_line.trim()),
            Some((UnsafeSiteKind::Operation, OperationFamily::RawPointerRead))
        );
    }

    #[test]
    fn scan_file_infers_extern_block_owner_from_declared_function() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "unsafe extern \"C\" {\n    fn strlen(ptr: *const u8) -> usize;\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let extern_block = sites
            .iter()
            .find(|site| site.site.kind == UnsafeSiteKind::ExternBlock)
            .ok_or_else(|| format!("expected extern block site: {sites:#?}"))?;
        assert_eq!(extern_block.operation.family, OperationFamily::Ffi);
        assert_eq!(extern_block.site.owner.as_deref(), Some("strlen"));
        Ok(())
    }

    #[test]
    fn scan_file_does_not_classify_static_lifetime_mut_reference_as_static_mut()
    -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn expose_mut(ptr: *mut u8, len: usize) -> &'static mut [u8] {\n    unsafe { core::slice::from_raw_parts_mut(ptr, len) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(
            sites
                .iter()
                .all(|site| site.site.kind != UnsafeSiteKind::StaticMut),
            "static lifetime in mutable reference should not be a static mut item: {sites:#?}"
        );
        assert_eq!(
            sites
                .iter()
                .filter(|site| site.operation.family == OperationFamily::SliceFromRawParts)
                .count(),
            1,
            "slice operation should still be detected: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn scan_file_classifies_static_mut_items() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "static mut ROOT: usize = 0;\npub static mut PUBLIC: usize = 0;\npub(crate) static mut RESTRICTED: usize = 0;\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let static_mut_sites = sites
            .iter()
            .filter(|site| site.site.kind == UnsafeSiteKind::StaticMut)
            .collect::<Vec<_>>();
        assert_eq!(
            static_mut_sites.len(),
            3,
            "expected each static mut item to be detected: {sites:#?}"
        );
        assert!(
            static_mut_sites
                .iter()
                .all(|site| site.operation.family == OperationFamily::StaticMut),
            "static mut sites should keep the static_mut operation family: {sites:#?}"
        );
        assert_eq!(static_mut_sites[0].site.owner.as_deref(), Some("ROOT"));
        assert_eq!(static_mut_sites[1].site.owner.as_deref(), Some("PUBLIC"));
        assert_eq!(
            static_mut_sites[2].site.owner.as_deref(),
            Some("RESTRICTED")
        );
        Ok(())
    }

    #[test]
    fn syntax_detection_ignores_unsafe_words_inside_call_string_literals() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn detector_text(line: &str) -> bool {\n    line.contains(\"get_unchecked\") || line.contains(\"ptr::read_unaligned\")\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(sites.is_empty(), "unexpected sites: {sites:#?}");
        Ok(())
    }

    #[test]
    fn syntax_detection_survives_unrelated_parse_errors() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn read_byte(ptr: *const u8) -> u8 {\n    // SAFETY: caller provides a valid pointer.\n    unsafe {\n        ptr\n            .read ()\n    }\n}\n\npub fn broken( {\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let operations = sites
            .iter()
            .filter(|site| site.site.kind == UnsafeSiteKind::Operation)
            .collect::<Vec<_>>();
        assert_eq!(operations.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(
            operations[0].operation.family,
            OperationFamily::RawPointerRead
        );
        assert!(
            sites.iter().all(|site| {
                !(site.site.kind == UnsafeSiteKind::UnsafeBlock
                    && site.operation.family == OperationFamily::Unknown)
            }),
            "concrete syntax operation should suppress wrapper unknown unsafe block"
        );
        Ok(())
    }

    #[test]
    fn scan_file_suppresses_unknown_wrapper_when_concrete_operation_exists() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(sites.len(), 1, "unexpected sites: {sites:#?}");
        assert_eq!(sites[0].site.kind, UnsafeSiteKind::Operation);
        assert_eq!(sites[0].operation.family, OperationFamily::RawPointerDeref);
        assert_eq!(sites[0].site.owner, Some("read_byte".to_string()));
        Ok(())
    }

    #[test]
    fn scan_file_suppresses_multiline_unknown_wrapper_when_specific_operation_exists()
    -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "use core::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};\n\
pub struct Shared<T>(*mut T);\n\
impl<T> Shared<T> { fn from_ptr(ptr: *mut T) -> Self { Self(ptr) } }\n\
pub struct Tagged<T> { data: AtomicPtr<T> }\n\
impl<T> Tagged<T> {\n\
    pub fn fetch_and_tag(&self, val: usize, order: Ordering) -> Shared<T> {\n\
        unsafe {\n\
            Shared::from_ptr(\n\
                (*(&self.data as *const AtomicPtr<_> as *const AtomicUsize))\n\
                    .fetch_and(val, order) as *mut T,\n\
            )\n\
        }\n\
    }\n\
}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let atomic_sites = sites
            .iter()
            .filter(|site| site.operation.family == OperationFamily::AtomicPointerState)
            .collect::<Vec<_>>();
        assert_eq!(atomic_sites.len(), 1, "unexpected sites: {sites:#?}");
        assert!(
            sites.iter().all(|site| {
                !(site.site.kind == UnsafeSiteKind::UnsafeBlock
                    && site.operation.family == OperationFamily::Unknown)
            }),
            "specific operation should suppress wrapper unknown unsafe block"
        );
        Ok(())
    }

    #[test]
    fn scan_file_keeps_public_surface_on_unsafe_api_not_operations() -> Result<(), String> {
        // This test uses `pub unsafe fn` (unrestricted) for the public-API check,
        // and confirms that `pub(crate)` sets visibility="restricted" /
        // public_api_surface=false, and that inner operations are never public API.
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn expose(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n\npub(crate) unsafe fn internal(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n\nunsafe impl Send for LocalType {}\n\nstruct LocalType;\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;

        // Unrestricted `pub unsafe fn` → public API surface.
        let public_fn = sites
            .iter()
            .find(|site| {
                site.site.kind == UnsafeSiteKind::UnsafeFn
                    && site.site.owner.as_deref() == Some("expose")
            })
            .ok_or_else(|| format!("expected public unsafe fn site: {sites:#?}"))?;
        assert_eq!(public_fn.site.visibility, "public");
        assert!(public_fn.site.public_api_surface);

        // `pub(crate) unsafe fn` → restricted visibility, NOT public API surface.
        let restricted_fn = sites
            .iter()
            .find(|site| {
                site.site.kind == UnsafeSiteKind::UnsafeFn
                    && site.site.owner.as_deref() == Some("internal")
            })
            .ok_or_else(|| format!("expected pub(crate) unsafe fn site: {sites:#?}"))?;
        assert_eq!(restricted_fn.site.visibility, "restricted");
        assert!(!restricted_fn.site.public_api_surface);

        // Inner raw-pointer deref operations are never public API surface.
        for deref in sites
            .iter()
            .filter(|site| site.operation.family == OperationFamily::RawPointerDeref)
        {
            assert!(!deref.site.public_api_surface);
        }

        // `unsafe impl Send` (no `pub`) → private, not public API surface.
        let unsafe_impl = sites
            .iter()
            .find(|site| site.site.kind == UnsafeSiteKind::UnsafeImplSend)
            .ok_or_else(|| format!("expected unsafe impl Send site: {sites:#?}"))?;
        assert_eq!(
            unsafe_impl.operation.family,
            OperationFamily::UnsafeImplSendSync
        );
        assert_eq!(unsafe_impl.site.visibility, "private");
        assert!(!unsafe_impl.site.public_api_surface);
        Ok(())
    }

    #[test]
    fn scan_file_keeps_declaration_and_concrete_operations_without_comment_noise()
    -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub unsafe fn expose(ptr: *const u8) -> u8 {\n    // core::mem::transmute in a comment must not be reported.\n    unsafe {\n        *ptr\n    }\n}\n\npub fn read_byte(ptr: *const u8) -> u8 {\n    unsafe { core::ptr::read(ptr) }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        let families = sites
            .iter()
            .map(|site| site.operation.family.clone())
            .collect::<Vec<_>>();
        assert!(
            families.contains(&OperationFamily::UnsafeDeclaration),
            "unsafe function declaration should remain visible: {sites:#?}"
        );
        assert!(
            families.contains(&OperationFamily::RawPointerDeref),
            "raw pointer deref operation should remain visible: {sites:#?}"
        );
        assert!(
            families.contains(&OperationFamily::RawPointerRead),
            "raw pointer read operation should remain visible: {sites:#?}"
        );
        assert!(
            sites
                .iter()
                .all(|site| site.site.kind != UnsafeSiteKind::UnsafeBlock),
            "concrete operations should suppress wrapper unsafe-block cards: {sites:#?}"
        );
        assert!(
            sites
                .iter()
                .all(|site| !site.operation.expression.contains("comment")),
            "comment text should not be reported as an operation: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn scan_file_filters_to_diff_neighborhood_unless_repo_mode() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn first(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n\n\n\n\n\n\n\n\npub fn second(ptr: *const u8) -> u8 {\n    unsafe { *ptr }\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;
        let diff = crate::input::diff::parse_unified_diff(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n+pub fn first(ptr: *const u8) -> u8 {\n",
        );

        let rel = PathBuf::from("src/lib.rs");
        let scanned = scan_file(&root, &rel, Some(&diff), false)?;
        let diff_sites: Vec<_> = scanned.in_scope().collect();
        assert_eq!(scanned.sites.len(), 2);
        let repo_sites = scan_file(&root, &rel, Some(&diff), true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert_eq!(
            diff_sites.len(),
            1,
            "unexpected diff sites: {diff_sites:#?}"
        );
        assert_eq!(diff_sites[0].site.owner, Some("first".to_string()));
        assert_eq!(
            repo_sites.len(),
            2,
            "unexpected repo sites: {repo_sites:#?}"
        );
        assert_eq!(repo_sites[1].site.owner, Some("second".to_string()));
        Ok(())
    }

    #[test]
    fn syntax_detection_ignores_unsafe_declarations_inside_function_bodies() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn safe_text() -> &'static str {\n    r#\"pub unsafe fn fake() {}\"#\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(sites.is_empty(), "unexpected sites: {sites:#?}");
        Ok(())
    }

    #[test]
    fn scan_file_ignores_multiline_string_literal_unsafe_text() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn fixture_text() -> (&'static str, &'static str) {\n    let raw = r#\"\n        pub unsafe fn fake_api(ptr: *const u8) -> u8 {\n            unsafe { core::ptr::read(ptr) }\n        }\n    \"#;\n    let cooked = \"\n        unsafe { core::mem::transmute::<u32, i32>(value) }\n    \";\n    (raw, cooked)\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(sites.is_empty(), "unexpected sites: {sites:#?}");
        Ok(())
    }

    #[test]
    fn scan_file_does_not_report_detector_literal_matchers() -> Result<(), String> {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let sites = scan_file(&root, &PathBuf::from("src/analysis/scanner.rs"), None, true)?.sites;

        assert!(
            sites.iter().all(|site| {
                !(site.site.owner.as_deref() == Some("detect_site")
                    && site.site.snippet.starts_with("if line.contains("))
            }),
            "detector literal matchers should not be reported: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn scan_file_ignores_unsafe_words_inside_contains_string_literals() -> Result<(), String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(
            root.join("src/lib.rs"),
            "pub fn detector(line: &str) -> bool {\n    if line.contains(\"unsafe impl\") { return true; }\n    line.contains(\"ptr::read\")\n}\n",
        )
        .map_err(|err| format!("write temp source failed: {err}"))?;

        let sites = scan_file(&root, &PathBuf::from("src/lib.rs"), None, true)?.sites;

        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        assert!(sites.is_empty(), "unexpected sites: {sites:#?}");
        Ok(())
    }

    #[test]
    fn text_detection_strips_inline_string_literals() {
        let mut state = LineCommentState::default();

        assert_eq!(
            line_for_text_detection("if line.contains(\"unsafe impl\") {", &mut state),
            "if line.contains(\"\") {"
        );
        assert_eq!(
            syntax_detection_text("line.contains ( \"ptr::read\" )"),
            "line.contains( \"\" )"
        );
    }

    #[test]
    fn declaration_prefix_limits_declaration_detection_to_header() {
        assert_eq!(
            declaration_prefix("pub fn safe() { let text = \"pub unsafe fn fake() {}\"; }"),
            "pub fn safe()"
        );
        assert_eq!(
            declaration_prefix("pub unsafe fn real() { }"),
            "pub unsafe fn real()"
        );
    }

    #[test]
    fn restricted_visibility_is_not_public_surface() {
        // pub(crate), pub(super), pub(in…) are restricted — not public API.
        for snippet in [
            "pub(crate) unsafe fn expose() {}",
            "pub(super) unsafe trait Token {}",
            "pub(in crate::ffi) unsafe fn expose() {}",
        ] {
            assert_eq!(visibility_for_snippet(snippet), "restricted");
        }
    }

    #[test]
    fn unrestricted_pub_is_public_surface() {
        for snippet in ["pub unsafe fn expose() {}", "pub unsafe trait Token {}"] {
            assert_eq!(visibility_for_snippet(snippet), "public");
        }
    }

    #[test]
    fn unsafe_api_surface_excludes_restricted_pub_items() {
        // Restricted-visibility items are NOT public API surface.
        assert!(!is_public_api_surface(
            &UnsafeSiteKind::UnsafeFn,
            "pub(crate) unsafe fn expose() {}"
        ));
        assert!(!is_public_api_surface(
            &UnsafeSiteKind::UnsafeTrait,
            "pub(super) unsafe trait Token {}"
        ));
        // Unrestricted pub IS public API surface.
        assert!(is_public_api_surface(
            &UnsafeSiteKind::UnsafeFn,
            "pub unsafe fn expose() {}"
        ));
        assert!(is_public_api_surface(
            &UnsafeSiteKind::UnsafeTrait,
            "pub unsafe trait Token {}"
        ));
        // Non-fn/trait kinds are never public API surface.
        assert!(!is_public_api_surface(
            &UnsafeSiteKind::Operation,
            "pub(crate) unsafe { *ptr }"
        ));
        assert!(!is_public_api_surface(
            &UnsafeSiteKind::Operation,
            "pub unsafe { *ptr }"
        ));
    }

    #[test]
    fn text_detection_does_not_card_unsafe_fn_pointer_type_in_field_position() {
        // Fn-pointer types: `unsafe fn(` — no identifier after `fn`, must NOT card.
        assert_eq!(
            detect_site("call: unsafe fn(*mut u8),"),
            None,
            "fn-pointer type in a field should not be detected as an unsafe fn site"
        );
        assert_eq!(
            detect_site("    handler: unsafe fn(usize) -> bool,"),
            None,
            "fn-pointer type as a struct field should not be detected as an unsafe fn site"
        );
        assert_eq!(
            detect_site("    f: Option<unsafe fn(*mut u8)>,"),
            None,
            "fn-pointer type inside Option should not be detected as an unsafe fn site"
        );
        // Named declarations: `unsafe fn foo(` — identifier after `fn`, MUST card.
        assert_eq!(
            detect_site("pub unsafe fn caller_must_uphold(ptr: *const u8) -> usize {"),
            Some((UnsafeSiteKind::UnsafeFn, OperationFamily::UnsafeDeclaration)),
            "named unsafe fn declaration must still be detected"
        );
        assert_eq!(
            detect_site("unsafe fn internal_helper() {"),
            Some((UnsafeSiteKind::UnsafeFn, OperationFamily::UnsafeDeclaration)),
            "private named unsafe fn declaration must still be detected"
        );
        assert_eq!(
            detect_site("pub(crate) unsafe fn restricted(ptr: *mut u8) {"),
            Some((UnsafeSiteKind::UnsafeFn, OperationFamily::UnsafeDeclaration)),
            "restricted-visibility named unsafe fn declaration must still be detected"
        );
    }

    fn scan_changed_source(source: &str) -> Result<Vec<ScannedSite>, String> {
        let root = unique_temp_dir()?;
        fs::create_dir_all(root.join("src"))
            .map_err(|err| format!("create temp src failed: {err}"))?;
        fs::write(root.join("src/lib.rs"), source)
            .map_err(|err| format!("write temp source failed: {err}"))?;
        let added = source
            .lines()
            .map(|line| format!("+{line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let diff_text = format!(
            "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -0,0 +1,{} @@\n{added}\n",
            source.lines().count()
        );
        let diff = crate::input::diff::parse_unified_diff(&diff_text);
        let rel = PathBuf::from("src/lib.rs");
        let scan = scan_file(&root, &rel, Some(&diff), false)?;
        let sites: Vec<_> = scan.in_scope().cloned().collect();
        fs::remove_dir_all(&root).map_err(|err| format!("remove temp dir failed: {err}"))?;
        Ok(sites)
    }

    #[test]
    fn unsafe_scope_uses_rust_tokens_across_whitespace_and_comments() -> Result<(), String> {
        for separator in ["", " ", "\t", "\n", "/* { } */", " // ｛\n  "] {
            for (body, expected) in [
                ("*p", OperationFamily::RawPointerDeref),
                ("p.add(1)", OperationFamily::PointerArithmetic),
                (
                    "NonNull::new_unchecked(p)",
                    OperationFamily::NonNullUnchecked,
                ),
                ("foreign()", OperationFamily::UnsafeFnCall),
                ("libc::strlen(p)", OperationFamily::Ffi),
                ("", OperationFamily::Unknown),
            ] {
                let source = format!("fn f(p: *mut u8) {{ unsafe{separator}{{ {body} }}; }}\n");
                let sites = scan_changed_source(&source)?;
                assert_eq!(sites.len(), 1, "{source:?} generated {sites:#?}");
                assert_eq!(sites[0].operation.family, expected, "{source:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn unsafe_scope_requires_a_real_function_modifier() -> Result<(), String> {
        for source in [
            "fn safe(flag: Flag) { let text = \"unsafe fn fake\"; flag.add(1); }",
            "fn safe(flag: Flag) { /* unsafe fn fake */ flag.add(1); }",
            "/// See unsafe fn fake for details.\nfn safe(flag: Flag) { flag.add(1); }",
            "fn safe(flag: Flag, cb: unsafe fn()) { flag.add(1); }",
            "#[doc = \"unsafe fn fake\"]\nfn safe(flag: Flag) { flag.add(1); }",
        ] {
            let sites = scan_changed_source(source)?;
            assert!(sites.is_empty(), "{source:?} generated {sites:#?}");
        }
        Ok(())
    }

    #[test]
    fn unsafe_scope_tracks_the_innermost_function() -> Result<(), String> {
        for source in [
            "fn outer(flag: Flag) { unsafe fn inner() {} flag.add(1); }",
            "unsafe fn outer() {\n    fn inner(flag: Flag) {\n        flag.add(1);\n    }\n}",
            "fn outer() { unsafe {\n    fn inner(flag: Flag) {\n        flag.add(1);\n    }\n} }",
        ] {
            let sites = scan_changed_source(source)?;
            assert!(
                !sites
                    .iter()
                    .any(|site| site.operation.family == OperationFamily::PointerArithmetic),
                "{source:?} generated {sites:#?}"
            );
        }
        Ok(())
    }

    #[test]
    fn unsafe_scope_includes_a_function_with_nonstandard_spacing() -> Result<(), String> {
        for separator in [" ", "\n  ", "/*comment*/", " // note\n "] {
            let source = format!("pub unsafe{separator}fn read(p: *const u8) {{ p.add(1); }}\n");
            let sites = scan_changed_source(&source)?;
            assert_eq!(sites.len(), 2, "{source:?} generated {sites:#?}");
            assert_eq!(
                sites[0].operation.family,
                OperationFamily::UnsafeDeclaration
            );
            assert_eq!(sites[0].site.owner.as_deref(), Some("read"));
            assert!(sites[0].site.public_api_surface);
            assert_eq!(
                sites[1].operation.family,
                OperationFamily::PointerArithmetic
            );
        }
        Ok(())
    }

    #[test]
    fn unsafe_scope_keeps_documented_declarations_on_their_header() -> Result<(), String> {
        for separator in [" ", "/* note */", "\n  "] {
            let source = format!(
                "/// # Safety\n/// Needs a live pointer.\npub unsafe{separator}fn read(p: *const u8) {{\n    p.add(1);\n}}\n"
            );
            let sites = scan_changed_source(&source)?;
            assert_eq!(sites.len(), 2, "{source:?} generated {sites:#?}");
            assert_eq!(
                sites[0].operation.family,
                OperationFamily::UnsafeDeclaration
            );
            assert_eq!(sites[0].site.location.line, 3);
            assert_eq!(sites[0].site.owner.as_deref(), Some("read"));
            assert!(sites[0].site.public_api_surface);
            assert_eq!(
                sites[1].operation.family,
                OperationFamily::PointerArithmetic
            );
        }
        Ok(())
    }

    #[test]
    fn unsafe_scope_preserves_a_single_foreign_abi_boundary() -> Result<(), String> {
        for source in [
            "pub unsafe extern \"C\" fn foreign() {}",
            "fn f() { \n    unsafe { // strlen contract\n        libc::strlen(p)\n    }\n}",
            "fn f() { \n    unsafe // strlen contract\n    { libc::strlen(p) }\n}",
        ] {
            let sites = scan_changed_source(source)?;
            assert_eq!(sites.len(), 1, "{source:?} generated {sites:#?}");
            assert_eq!(
                sites[0].operation.family,
                OperationFamily::Ffi,
                "{source:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn unsafe_scope_separates_adjacent_safe_calls_without_losing_wrapped_calls()
    -> Result<(), String> {
        for source in [
            "fn f(flag: Flag) {\n    flag.add(3); unsafe { other() }\n}",
            "fn f(flag: Flag) {\n    unsafe{other();} flag.add(3);\n}",
        ] {
            let sites = scan_changed_source(source)?;
            assert_eq!(sites.len(), 1, "{source:?} generated {sites:#?}");
            assert_eq!(sites[0].operation.family, OperationFamily::UnsafeFnCall);
        }
        let source = "fn f(p: *const u8) {\n    Ok(unsafe { p.add(1) })\n}";
        let sites = scan_changed_source(source)?;
        assert_eq!(sites.len(), 1);
        assert_eq!(
            sites[0].operation.family,
            OperationFamily::PointerArithmetic
        );
        assert_eq!(sites[0].site.snippet, "Ok(unsafe { p.add(1) })");
        Ok(())
    }

    fn has_union_family(sites: &[ScannedSite]) -> bool {
        sites
            .iter()
            .any(|site| site.operation.family == OperationFamily::UnionFieldRead)
    }

    #[test]
    fn union_field_typed_receiver_read_routes() -> Result<(), String> {
        let param_src = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn read_param(w: Word) -> u64 {\n    // SAFETY: caller ensures bits is the active variant.\n    unsafe { w.bits }\n}\n";
        let sites = scan_changed_source(param_src)?;
        assert!(
            has_union_family(&sites),
            "param receiver must route: {sites:#?}"
        );
        assert!(
            sites
                .iter()
                .any(|site| site.site.kind == UnsafeSiteKind::Operation
                    && site.operation.family == OperationFamily::UnionFieldRead),
            "{sites:#?}"
        );
        let annotated_src = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn read_annotated() -> u64 {\n    let w: Word = Word { bits: 1 };\n    unsafe { w.bits }\n}\n";
        let sites = scan_changed_source(annotated_src)?;
        assert!(
            has_union_family(&sites),
            "annotated receiver must route: {sites:#?}"
        );
        let literal_src = "union Word { bits: u64, bytes: [u8; 8] }\n\npub fn read_literal() -> u64 {\n    let w = Word { bits: 2 };\n    unsafe { w.bytes[0] as u64 }\n}\n";
        let sites = scan_changed_source(literal_src)?;
        assert!(
            has_union_family(&sites),
            "literal-init receiver must route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_write_routes() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn write_field(mut w: Word) -> Word {\n    unsafe { w.bits = 42; }\n    w\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(has_union_family(&sites), "write must route: {sites:#?}");
        Ok(())
    }

    #[test]
    fn union_field_struct_receiver_same_named_field_does_not_route() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub struct Holder { bits: u64 }\n\npub fn read_struct() -> u64 {\n    let s: Holder = Holder { bits: 1 };\n    unsafe { s.bits }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            !has_union_family(&sites),
            "struct receiver must not route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_scope_exited_union_let_does_not_route() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub struct Holder { pub bits: u64 }\n\npub fn read_outer(s: Holder) -> u64 {\n    { let s: Word = Word { bits: 1 }; let _ = s; }\n    unsafe { s.bits }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            !has_union_family(&sites),
            "scope-exited union let must not retype outer struct receiver: {sites:#?}"
        );
        // Same construct inside the unsafe block: inner let popped before access.
        let source2 = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub struct Holder { pub bits: u64 }\n\npub fn read_outer2(s: Holder) -> u64 {\n    unsafe { { let s: Word = Word { bits: 1 }; let _ = s; } s.bits }\n}\n";
        let sites = scan_changed_source(source2)?;
        assert!(
            !has_union_family(&sites),
            "in-block scope-exited union let must not route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_reference_receiver_does_not_route() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn read_ref(w: &Word) -> u64 {\n    unsafe { w.bits }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            !has_union_family(&sites),
            "reference receiver is out of scope and must not route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_if_let_pattern_shadows_receiver() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub struct Holder { pub bits: u64 }\n\npub fn read_shadowed(s: Word, o: Option<Holder>) -> u64 {\n    if let Some(s) = o { unsafe { s.bits } } else { 0 }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            !has_union_family(&sites),
            "if-let pattern binding must shadow the union parameter: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_param_before_generic_typed_param_routes() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn read_gen(w: Word, v: Vec<u8>) -> u64 {\n    let _ = v;\n    unsafe { w.bits }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            has_union_family(&sites),
            "union param before a generic-typed param must route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_untyped_receiver_does_not_route() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn unknown_maker() -> u64 { 0 }\n\npub fn read_unknown() -> u64 {\n    let w = unknown_maker();\n    unsafe { w.bits }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            !has_union_family(&sites),
            "untyped receiver must not route: {sites:#?}"
        );
        // Unknown-name receiver with no binding at all also must not route.
        let source2 = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn read_ghost() -> u64 {\n    unsafe { ghost.bits }\n}\n";
        let sites = scan_changed_source(source2)?;
        assert!(
            !has_union_family(&sites),
            "unknown receiver must not route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_rebound_receiver_does_not_route() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub struct Holder { bits: u64 }\n\npub fn read_rebound() -> u64 {\n    let w: Word = Word { bits: 1 };\n    let w: Holder = Holder { bits: 2 };\n    unsafe { w.bits }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            !has_union_family(&sites),
            "rebound receiver must not route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_not_declared_on_that_union_does_not_route() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn read_wrong(w: Word) -> u64 {\n    unsafe { w.missing }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            !has_union_family(&sites),
            "undeclared field must not route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_outside_unsafe_block_does_not_route() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn read_plain(w: Word) -> u64 {\n    { w.bits }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            !has_union_family(&sites),
            "outside unsafe must not route: {sites:#?}"
        );
        Ok(())
    }

    #[test]
    fn union_field_manuallydrop_escape_keeps_raw_pointer_read() -> Result<(), String> {
        let source = "pub union Word { bits: u64, bytes: [u8; 8] }\n\npub fn escape(w: Word) -> u64 {\n    let md = std::mem::ManuallyDrop::new(w);\n    unsafe { std::ptr::read(&md.bits) }\n}\n";
        let sites = scan_changed_source(source)?;
        assert!(
            sites
                .iter()
                .any(|site| site.operation.family == OperationFamily::RawPointerRead),
            "ManuallyDrop escape must keep raw_pointer_read: {sites:#?}"
        );
        assert!(
            !has_union_family(&sites),
            "ManuallyDrop escape must not route to union: {sites:#?}"
        );
        Ok(())
    }

    fn unique_temp_dir() -> Result<PathBuf, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|err| format!("system clock before UNIX_EPOCH: {err}"))?
            .as_nanos();
        let counter = TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let process = std::process::id();
        Ok(std::env::temp_dir().join(format!(
            "unsafe-review-scanner-test-{process}-{nanos}-{counter}"
        )))
    }
}
