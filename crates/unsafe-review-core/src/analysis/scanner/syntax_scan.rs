use super::{ScannedSite, fallback_unsafe_block_contains_specific_operation};
use super::{scan_site, site_key};
use crate::domain::{OperationFamily, UnsafeSiteKind};
use crate::input::diff::DiffIndex;
use std::collections::BTreeSet;
use std::path::PathBuf;

pub(crate) struct SyntaxSiteIndex {
    operation_lines: BTreeSet<usize>,
    operation_block_lines: BTreeSet<usize>,
}

impl SyntaxSiteIndex {
    pub(super) fn new(
        syntax_sites: &[super::DetectedSyntaxSite<'_>],
        operation_block_lines: BTreeSet<usize>,
    ) -> Self {
        let operation_lines = syntax_sites
            .iter()
            .filter(|site| site.kind == UnsafeSiteKind::Operation)
            .map(|site| site.line)
            .collect::<BTreeSet<_>>();
        Self {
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
    syntax_sites: Vec<super::DetectedSyntaxSite<'_>>,
    syntax_index: &SyntaxSiteIndex,
    seen: &mut BTreeSet<(usize, String, String)>,
) -> Vec<ScannedSite> {
    let mut out = Vec::new();
    for detected in syntax_sites {
        if detected.kind == UnsafeSiteKind::UnsafeBlock
            && detected.family == OperationFamily::Unknown
            && syntax_index.operation_lines.contains(&detected.line)
        {
            continue;
        }
        if !seen.insert(site_key(detected.line, &detected.kind, &detected.family)) {
            continue;
        }
        out.push(scan_site::syntax_site(
            rel, diff, repo_mode, lines, detected,
        ));
    }
    out
}
