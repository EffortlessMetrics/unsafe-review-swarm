use super::{ScannedSite, fallback_unsafe_block_contains_specific_operation};
use super::{operation_block_start_lines, scan_site, site_key};
use crate::analysis::syntax::FunctionRange;
use crate::domain::{OperationFamily, UnsafeSiteKind};
use crate::input::diff::DiffIndex;
use std::collections::BTreeSet;
use std::path::PathBuf;

pub(crate) struct SyntaxSiteIndex<'a> {
    functions: &'a [FunctionRange],
    operation_lines: BTreeSet<usize>,
    operation_block_lines: BTreeSet<usize>,
}

impl<'a> SyntaxSiteIndex<'a> {
    pub(super) fn new(
        parsed: &'a super::ParsedSource,
        syntax_sites: &[super::DetectedSyntaxSite],
    ) -> Self {
        let operation_lines = syntax_sites
            .iter()
            .filter(|site| site.kind == UnsafeSiteKind::Operation)
            .map(|site| site.line)
            .collect::<BTreeSet<_>>();
        let operation_block_lines = operation_block_start_lines(parsed);
        Self {
            functions: &parsed.functions,
            operation_lines,
            operation_block_lines,
        }
    }

    pub(super) fn covers_specific_operation(
        &self,
        line_no: usize,
        lines: &[&str],
        idx: usize,
    ) -> bool {
        self.operation_lines.contains(&line_no)
            || self.operation_block_lines.contains(&line_no)
            || fallback_unsafe_block_contains_specific_operation(lines, idx)
    }
}

pub(super) fn backfill_sites(
    rel: &PathBuf,
    diff: Option<&DiffIndex>,
    repo_mode: bool,
    lines: &[&str],
    syntax_sites: Vec<super::DetectedSyntaxSite>,
    syntax_index: &SyntaxSiteIndex<'_>,
    seen: &mut BTreeSet<(usize, String, String)>,
) -> Vec<ScannedSite> {
    let mut out = Vec::new();
    // Both lists are in source order. A stack keeps the exact enclosing
    // item even when a nested declaration opens and closes on this line.
    let mut functions = syntax_index.functions.iter().peekable();
    let mut active: Vec<&FunctionRange> = Vec::new();
    for detected in syntax_sites {
        while active.last().is_some_and(|f| f.end <= detected.start) {
            active.pop();
        }
        while let Some(function) = functions.next_if(|f| f.start <= detected.start) {
            if function.end > detected.start {
                active.push(function);
            }
        }
        let function = active.last().copied().filter(|f| detected.end <= f.end);

        if detected.kind == UnsafeSiteKind::UnsafeBlock
            && detected.family == OperationFamily::Unknown
            && syntax_index.operation_lines.contains(&detected.line)
        {
            continue;
        }
        // Every syntax function is a distinct declaration. Line-only
        // deduplication can let an unchanged outer function hide an edited
        // inner declaration. The fallback already defers to syntax for FN.
        if detected.kind != UnsafeSiteKind::UnsafeFn
            && !seen.insert(site_key(detected.line, &detected.kind, &detected.family))
        {
            continue;
        }
        if let Some(site) = scan_site::syntax_site(rel, diff, repo_mode, lines, detected, function)
        {
            out.push(site);
        }
    }
    out
}
