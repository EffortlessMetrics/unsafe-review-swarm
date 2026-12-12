use super::{ScannedSite, fallback_unsafe_block_contains_specific_operation};
use super::{operation_block_start_lines, scan_site, site_key};
use crate::analysis::syntax::FunctionRange;
use crate::domain::{OperationFamily, UnsafeSiteKind};
use crate::input::diff::DiffIndex;
use std::collections::BTreeSet;
use std::path::PathBuf;

pub(crate) struct SyntaxSiteIndex<'a> {
    owners: Vec<Option<&'a FunctionRange>>,
    shared: BTreeSet<super::SiteKey>,
    operation_lines: BTreeSet<usize>,
    operation_block_lines: BTreeSet<usize>,
}

impl<'a> SyntaxSiteIndex<'a> {
    pub(super) fn new(
        parsed: &'a super::ParsedSource,
        syntax_sites: &[super::DetectedSyntaxSite],
    ) -> Self {
        // Both lists are in source order. A stack keeps the exact enclosing
        // item even when a nested declaration opens and closes on this line.
        let mut functions = parsed.functions.iter().peekable();
        let mut active: Vec<&FunctionRange> = Vec::new();
        let mut owners = Vec::with_capacity(syntax_sites.len());
        // An inner item's opening or closing line may contain an outer
        // operation even if there is only one matching syntax site.
        let mut boundaries = BTreeSet::new();
        let mut last_end = 0;
        for function in &parsed.functions {
            if function.start_line <= last_end {
                boundaries.insert(function.start_line);
            }
            if function.end_line <= last_end {
                boundaries.insert(function.end_line);
            }
            last_end = last_end.max(function.end_line);
        }
        let mut shared = BTreeSet::new();
        let mut operation_lines = BTreeSet::new();
        for site in syntax_sites {
            while active.last().is_some_and(|f| f.end <= site.start) {
                active.pop();
            }
            while let Some(function) = functions.next_if(|f| f.start <= site.start) {
                if function.end > site.start {
                    active.push(function);
                }
            }
            let function = active.last().copied().filter(|f| site.end <= f.end);
            owners.push(function);
            if boundaries.contains(&site.line) {
                shared.insert(site_key(site.line, &site.kind, &site.family));
            }
            if site.kind == UnsafeSiteKind::Operation {
                operation_lines.insert(site.line);
            }
        }
        Self {
            owners,
            shared,
            operation_lines,
            operation_block_lines: operation_block_start_lines(parsed),
        }
    }

    pub(super) fn shares_key(&self, key: super::SiteKey) -> bool {
        self.shared.contains(&key)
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
    fallback_keys: &BTreeSet<super::SiteKey>,
) -> Vec<ScannedSite> {
    let mut out = Vec::new();
    let mut emitted = BTreeSet::new();
    for (detected, &function) in syntax_sites.into_iter().zip(&syntax_index.owners) {
        if detected.kind == UnsafeSiteKind::UnsafeBlock
            && detected.family == OperationFamily::Unknown
            && syntax_index.operation_lines.contains(&detected.line)
        {
            continue;
        }
        // A filtered-out site never consumes its neighbor's key.
        let key = site_key(detected.line, &detected.kind, &detected.family);
        let candidate = (key, function.map(|f| f.start));
        if fallback_keys.contains(&key) || emitted.contains(&candidate) {
            continue;
        }
        if let Some(site) = scan_site::syntax_site(rel, diff, repo_mode, lines, detected, function)
        {
            emitted.insert(candidate);
            out.push(site);
        }
    }
    out
}
