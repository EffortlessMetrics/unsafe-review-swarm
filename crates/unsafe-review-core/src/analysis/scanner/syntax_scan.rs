use super::{ScannedSite, fallback_unsafe_block_contains_specific_operation};
use super::{scan_site, site_key};
use crate::domain::{OperationFamily, UnsafeSiteKind};
use crate::input::diff::DiffIndex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub(crate) struct SyntaxSiteIndex {
    operation_lines: BTreeSet<usize>,
    repeated: BTreeSet<super::SiteKey>,
    operation_block_lines: BTreeSet<usize>,
    outside_scope: BTreeSet<(usize, &'static str)>,
}

impl SyntaxSiteIndex {
    pub(super) fn new(
        syntax_sites: &[super::DetectedSyntaxSite<'_>],
        operation_block_lines: BTreeSet<usize>,
        outside_scope: BTreeSet<(usize, &'static str)>,
    ) -> Self {
        let operation_lines = syntax_sites
            .iter()
            .filter(|site| {
                matches!(
                    site.kind,
                    UnsafeSiteKind::Operation | UnsafeSiteKind::FfiCall
                )
            })
            .map(|site| site.line)
            .collect::<BTreeSet<_>>();
        // In source order, a second disjoint span with the same key
        // proves that a single line-level fallback would lose a site.
        let mut ends = BTreeMap::new();
        let mut repeated = BTreeSet::new();
        for site in syntax_sites {
            let key = site_key(site.line, &site.kind, &site.family);
            let end = ends.entry(key).or_insert(site.end);
            if *end <= site.start {
                repeated.insert(key);
                *end = site.end;
            }
        }
        Self {
            repeated,
            operation_lines,
            operation_block_lines,
            outside_scope,
        }
    }

    pub(super) fn has_multiple_spans(&self, key: &super::SiteKey) -> bool {
        self.repeated.contains(key)
    }

    pub(super) fn rejected_by_scope(&self, line: usize, family: &OperationFamily) -> bool {
        self.outside_scope.contains(&(line, family.as_str()))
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
    syntax_sites: Vec<super::DetectedSyntaxSite<'_>>,
    syntax_index: &SyntaxSiteIndex,
    seen: &mut BTreeSet<super::SiteKey>,
) -> Vec<ScannedSite> {
    let mut out = Vec::new();
    let mut emitted_until = BTreeMap::new();
    for detected in syntax_sites {
        if detected.kind == UnsafeSiteKind::UnsafeBlock
            && detected.family == OperationFamily::Unknown
            && syntax_index.operation_lines.contains(&detected.line)
        {
            continue;
        }
        let key = site_key(detected.line, &detected.kind, &detected.family);
        if syntax_index.has_multiple_spans(&key) {
            let end = emitted_until.entry(key).or_default();
            if detected.start < *end {
                continue;
            }
            *end = detected.end;
        } else if !seen.insert(key) {
            continue;
        }
        out.push(scan_site::syntax_site(
            rel, diff, repo_mode, lines, detected,
        ));
    }
    out
}
