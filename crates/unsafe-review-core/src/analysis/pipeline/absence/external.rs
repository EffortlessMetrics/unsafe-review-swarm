//! Verify ledger absence on an external diff. Scanning a file's selected
//! hunks cannot establish absence elsewhere in that file. Keep the same
//! in-memory source for a second identity-only comparison when necessary.
use super::super::card_identity::card_id;
use crate::analysis::{obligations::hazards_for, scanner};
use crate::input::diff::DiffIndex;
use crate::util::slug;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(in crate::analysis::pipeline) struct ExternalLedger<'a> {
    by_path: BTreeMap<&'a Path, BTreeSet<&'a str>>,
    package: &'a str,
    pub verified: BTreeSet<String>,
}

impl<'a> ExternalLedger<'a> {
    pub(in crate::analysis::pipeline) fn new(
        package: &'a str,
        baseline: &'a BTreeSet<String>,
        files: &'a [PathBuf],
    ) -> Self {
        let mut ledger = Self {
            by_path: BTreeMap::new(),
            package,
            verified: BTreeSet::new(),
        };
        if files.is_empty() || baseline.is_empty() {
            return ledger;
        }
        // The legacy ID has no path separators after slugging. Match the
        // current package first, and withhold ambiguous or colliding paths.
        // This only indexes paths already returned by discovery.
        let mut paths = BTreeMap::new();
        for path in files {
            paths
                .entry(slug(&path.to_string_lossy()))
                .and_modify(|value| *value = None)
                .or_insert(Some(path.as_path()));
        }
        let prefix = format!("UR-{}-", slug(package));
        for id in baseline {
            let mut matches = Vec::new();
            let mut check = |rest: &str| {
                for (end, _) in rest.match_indices('-') {
                    let key = &rest[..end];
                    if (key == "rs" || key.ends_with("-rs"))
                        && let Some(path) = paths.get(key)
                    {
                        matches.push(*path);
                    }
                }
            };
            if let Some(rest) = id.strip_prefix(&prefix) {
                check(rest);
            } else {
                // Older ledgers used a different package stem. Check only
                // possible stems before the path, bounded for untrusted IDs.
                if id.len() > 1024 {
                    continue;
                }
                for (start, _) in id.match_indices('-') {
                    check(&id[start + 1..]);
                }
            }
            if let [Some(path)] = matches.as_slice() {
                ledger.by_path.entry(path).or_default().insert(id);
            }
        }
        ledger
    }

    pub(in crate::analysis::pipeline) fn scan(
        &mut self,
        root: &Path,
        path: &PathBuf,
        diff: &DiffIndex,
    ) -> Result<scanner::FileScanResult, String> {
        let Some(mut missing) = self.by_path.remove(path.as_path()) else {
            return scanner::scan_file(root, path, Some(diff), false);
        };
        let start = Instant::now();
        let file = root.join(path);
        let text = std::fs::read_to_string(&file)
            .map_err(|err| format!("read {} failed: {err}", file.display()))?;
        let mut selected = scanner::scan_text(&text, path, Some(diff), false, start);
        if selected.parse_limited {
            return Ok(selected);
        }
        // Preserve the ordinary fast path for active ledger cards. When a
        // card is missing, verify only this file. No context cards, receipt
        // lookups or reachability searches are added to the reported review.
        remove_present(&mut missing, self.package, &selected.sites);
        if !missing.is_empty() {
            let complete = scanner::scan_text(&text, path, None, true, start);
            remove_present(&mut missing, self.package, &complete.sites);
            self.verified.extend(missing.into_iter().map(str::to_owned));
            selected.scan_ms = start.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
        }
        Ok(selected)
    }
}

fn remove_present(ids: &mut BTreeSet<&str>, package: &str, sites: &[scanner::ScannedSite]) {
    let mut counts = BTreeMap::new();
    for site in sites {
        let hazards = hazards_for(&site.operation.family);
        let id = card_id(package, site, &hazards, &mut counts);
        ids.remove(id.0.as_str());
        if ids.is_empty() {
            break;
        }
    }
}
