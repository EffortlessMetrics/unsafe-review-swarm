use super::super::target_feature::{callee_target_feature, target_feature_callees};
use super::{
    ScannedSite, disposition, extern_fn_names, extern_static_names, fallback_scan, js_context,
    local_module_names, static_mut_names, syntax_detection::detect_syntax_sites, syntax_scan,
    text_detection::masked_lines, union_declarations,
};
use crate::domain::OperationFamily;
use crate::input::diff::DiffIndex;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Result of scanning a single file: the detected sites and the wall-clock
/// milliseconds spent on parse + site detection.
#[derive(Debug)]
pub(crate) struct FileScanResult {
    /// Source-ordered candidates, including identities outside the diff.
    /// Use in_scope() when counting the sites selected for review.
    pub(crate) sites: Vec<ScannedSite>,
    /// Earlier versions emitted one whole-line card for these operations.
    /// Retain its identity for comparisons only, never as current evidence.
    pub(crate) split_fallbacks: Vec<ScannedSite>,
    pub(crate) parse_errors: bool,
    /// Wall-clock milliseconds for parse + all detection passes on this file.
    /// Diagnostic only — not a proof, coverage claim, or performance guarantee.
    pub(crate) scan_ms: u64,
    /// Bytes read for this file. Deterministic for identical inputs.
    pub(crate) bytes: u64,
    /// Lines parsed for this file. Deterministic for identical inputs.
    pub(crate) lines: u64,
    /// Per-line record of whether text fallback entered for the
    /// syntax-first `NonNullUnchecked` slice and why. Proves a structural
    /// clean miss was not resurrected by the text path. Read by focused
    /// tests in PR1; canonical card/coverage projection follows in PR3.
    #[allow(dead_code, reason = "read by focused tests in PR1; projected in PR3")]
    pub(crate) fallback_entries: Vec<disposition::FallbackEntry>,
}

impl FileScanResult {
    pub(crate) fn in_scope(&self) -> impl Iterator<Item = &ScannedSite> {
        self.sites.iter().filter(|site| site.in_scope)
    }
}

pub(crate) fn scan_file(
    root: &Path,
    rel: &PathBuf,
    diff: Option<&DiffIndex>,
    repo_mode: bool,
) -> Result<FileScanResult, String> {
    let file_start = Instant::now();
    let abs = root.join(rel);
    let text =
        fs::read_to_string(&abs).map_err(|err| format!("read {} failed: {err}", abs.display()))?;
    let parsed = super::super::syntax::parse_source(&text);
    let lines: Vec<&str> = parsed.text.lines().collect();
    let masked = masked_lines(&lines);
    let extern_names = extern_fn_names(&lines);
    let extern_statics = extern_static_names(&lines);
    let local_static_muts = static_mut_names(&lines);
    let local_modules = local_module_names(&lines);
    let unions = union_declarations(&lines);
    let (syntax_sites, nonnull, syntax_index) = detect_syntax_sites(
        &parsed,
        &extern_names,
        &extern_statics,
        &local_static_muts,
        &local_modules,
        &unions,
    );
    let mut seen = BTreeSet::new();

    let mut dispatch = disposition::FallbackDispatch {
        syntax_sites: &syntax_sites,
        syntax_index: &syntax_index,
        nonnull: &nonnull,
        entries: Vec::new(),
        split_fallbacks: Vec::new(),
    };
    let mut out = fallback_scan::sites(
        rel,
        diff,
        repo_mode,
        &lines,
        &masked,
        &mut dispatch,
        &mut seen,
    );
    let fallback_entries = dispatch.entries;
    let split_fallbacks = dispatch.split_fallbacks;
    out.extend(syntax_scan::backfill_sites(
        rel,
        diff,
        repo_mode,
        &lines,
        syntax_sites,
        &syntax_index,
        &mut seen,
    ));
    super::source_role::assign(rel, &lines, &mut out);
    out.extend(js_context::sites(rel, diff, repo_mode, &lines, &masked));
    let callees = target_feature_callees(&lines);
    if !callees.is_empty() {
        for site in &mut out {
            if site.operation.family == OperationFamily::UnsafeFnCall {
                site.callee_target_feature =
                    callee_target_feature(&site.operation.expression, &callees);
            }
        }
    }
    out.sort_by(|left, right| {
        left.site
            .location
            .line
            .cmp(&right.site.location.line)
            .then(left.site.location.column.cmp(&right.site.location.column))
    });
    let scan_ms = file_start
        .elapsed()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX);
    Ok(FileScanResult {
        sites: out,
        split_fallbacks,
        parse_errors: !parsed.parse_errors.is_empty(),
        scan_ms,
        bytes: parsed.text.len() as u64,
        lines: lines.len() as u64,
        fallback_entries,
    })
}
