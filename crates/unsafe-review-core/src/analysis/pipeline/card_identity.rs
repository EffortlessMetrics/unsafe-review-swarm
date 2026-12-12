use crate::analysis::scanner;
use crate::domain::{CardId, HazardKind, OperationFamily, UnsafeSiteKind};
use crate::policy::PolicyState;
use crate::util::{slug, stable_hash_hex};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

/// A counted identity can be shared by distinct paths (src/lib.rs and
/// src-lib.rs). A previously recorded counter belongs to the exact source
/// that created it, even if discovery order changes or a file is filtered.
#[derive(Default)]
pub(super) struct IdentityCounts {
    next: BTreeMap<String, usize>,
    deferred: BTreeMap<PathBuf, BTreeMap<String, VecDeque<CardId>>>,
    ambiguous: BTreeSet<String>,
}

impl IdentityCounts {
    pub(super) fn new(ambiguous: BTreeSet<String>) -> Self {
        Self {
            ambiguous,
            ..Self::default()
        }
    }

    pub(super) fn card_id(
        &mut self,
        package: &str,
        scanned: &scanner::ScannedSite,
        hazards: &[HazardKind],
        policy: &PolicyState,
    ) -> CardId {
        let base = card_identity_base(package, scanned, hazards);
        let file = &scanned.site.location.file;
        if let Some(id) = self
            .deferred
            .get_mut(file)
            .and_then(|by_base| by_base.get_mut(&base))
            .and_then(VecDeque::pop_front)
        {
            return id;
        }

        let next = self.next.entry(base.clone()).or_default();
        loop {
            *next += 1;
            let id = CardId(format!("{base}-c{}", *next));
            match policy.binding_for(&id.0) {
                Some(binding) if binding.package != package => continue,
                Some(binding) if binding.file != *file => {
                    self.deferred
                        .entry(binding.file.clone())
                        .or_default()
                        .entry(base.clone())
                        .or_default()
                        .push_back(id);
                }
                None if !self.ambiguous.is_empty()
                    && (policy.is_baseline_known(&id) || policy.is_suppressed(&id))
                    && self.ambiguous.contains(&file_slug(file)) =>
                {
                    continue;
                }
                _ => return id,
            }
        }
    }
}

/// A legacy entry has no original filename. Discover ambiguous slugs before
/// filters and limits, only when a ledger actually needs this fallback.
#[derive(Default)]
pub(super) struct PathSlugs {
    seen: BTreeSet<String>,
    duplicates: BTreeSet<String>,
}

impl PathSlugs {
    pub(super) fn observe(&mut self, path: &Path) {
        let key = file_slug(path);
        if !self.seen.insert(key.clone()) {
            self.duplicates.insert(key);
        }
    }

    pub(super) fn ambiguous(self, policy: &PolicyState, package: &str) -> BTreeSet<String> {
        let prefix = format!("UR-{}-", slug(package));
        self.duplicates
            .into_iter()
            .filter(|file| policy.has_unbound_prefix(&format!("{prefix}{file}-")))
            .collect()
    }
}

/// Keep legacy line identities separate from counted card IDs. Disjoint
/// operations cannot inherit an ambiguous baseline or witness, and the
/// disappearance of their old grouping is not evidence of a fix.
pub(super) fn record_splits(
    package: &str,
    fallbacks: &[scanner::ScannedSite],
    sites: &[scanner::ScannedSite],
    groups: &mut BTreeMap<String, BTreeSet<String>>,
) {
    if fallbacks.is_empty() {
        return;
    }
    let subject = |site: &scanner::ScannedSite| {
        let hazards = crate::analysis::obligations::hazards_for(&site.operation.family);
        card_identity_base(package, site, &hazards)
    };
    let key = |site: &scanner::ScannedSite| {
        (
            site.site.location.line,
            site.site.kind.as_str(),
            site.operation.family.as_str(),
        )
    };
    let by_line = fallbacks
        .iter()
        .map(|site| (key(site), subject(site)))
        .collect::<BTreeMap<_, _>>();
    for site in sites {
        if let Some(legacy) = by_line.get(&key(site)) {
            let precise = subject(site);
            if precise != *legacy {
                groups.entry(legacy.clone()).or_default().insert(precise);
            }
        }
    }
}

fn card_identity_base(
    package: &str,
    scanned: &scanner::ScannedSite,
    hazards: &[HazardKind],
) -> String {
    let file = file_slug(&scanned.site.location.file);
    let owner = scanned
        .site
        .owner
        .clone()
        .unwrap_or_else(|| "unknown".to_string());
    let normalized = normalize_snippet(&identity_expression(scanned));
    let snippet_hash = stable_hash_hex(&normalized);
    let hazard = hazards.first().map_or("unknown", |hazard| hazard.as_str());
    format!(
        "UR-{}-{}-{}-{}-{}-{}-{}-{}",
        slug(package),
        file,
        slug(&owner),
        scanned.site.kind.as_str(),
        scanned.operation.family.as_str(),
        slug(&operation_path(scanned)),
        &snippet_hash[..12],
        hazard
    )
}

fn file_slug(file: &Path) -> String {
    slug(&file.to_string_lossy())
}

/// Legacy baseline entries only carry the ID. Its package, file and owner
/// components share a separator. Matching a substring would also resolve
/// debt in a sibling crate or an unrelated owner with a similar name.
pub(super) struct DiffFileScope {
    prefix: String,
    files: BTreeMap<String, bool>,
}

impl DiffFileScope {
    pub(super) fn new(package: &str, discovered: &[PathBuf], scanned: &BTreeSet<PathBuf>) -> Self {
        let mut files = BTreeMap::new();
        for path in discovered {
            // Distinct paths can collapse to one slug, e.g. src-lib.rs
            // and src/lib.rs. Preserve debt when attribution is ambiguous.
            files
                .entry(file_slug(path))
                .and_modify(|unique| *unique = false)
                .or_insert_with(|| scanned.contains(path));
        }
        Self {
            prefix: format!("UR-{}-", slug(package)),
            files,
        }
    }

    pub(super) fn covers(&self, id: &str) -> bool {
        let Some(rest) = id.strip_prefix(&self.prefix) else {
            return false;
        };
        // Check complete components only. A second possible file prefix
        // (src/lib.rs and src/lib.rs.rs) is also ambiguous.
        let mut candidates = rest.match_indices('-').filter_map(|(end, _)| {
            let prefix = &rest[..end];
            self.files.get(prefix)
        });
        candidates.next() == Some(&true) && candidates.next().is_none()
    }
}

fn normalize_snippet(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn identity_expression(scanned: &scanner::ScannedSite) -> String {
    if scanned.site.kind == UnsafeSiteKind::ExternBlock
        && scanned.operation.family == OperationFamily::Ffi
    {
        let mut lines = vec![scanned.operation.expression.clone()];
        for line in &scanned.context_after {
            lines.push(line.clone());
            if line.contains('}') {
                break;
            }
        }
        return lines.join(" ");
    }
    scanned.operation.expression.clone()
}

fn operation_path(scanned: &scanner::ScannedSite) -> String {
    if scanned.operation.family == OperationFamily::RawPointerDeref {
        return "deref".to_string();
    }
    if scanned.operation.family == OperationFamily::UnreachableUnchecked {
        return "unreachable_unchecked".to_string();
    }
    if scanned.operation.family == OperationFamily::UnsafeFnCall {
        return unsafe_call_path(&scanned.operation.expression);
    }
    if matches!(
        scanned.operation.family,
        OperationFamily::UnsafeDeclaration | OperationFamily::Unknown
    ) {
        return scanned
            .site
            .owner
            .clone()
            .unwrap_or_else(|| scanned.site.kind.as_str().to_string());
    }
    let normalized = normalize_snippet(&scanned.operation.expression);
    let target = normalized
        .split('(')
        .next()
        .unwrap_or(normalized.as_str())
        .trim();
    if let Some((_prefix, method)) = target.rsplit_once('.') {
        return method.trim_matches(':').to_string();
    }
    if let Some((_prefix, function)) = target.rsplit_once("::") {
        return function.trim_matches(':').to_string();
    }
    scanned.operation.family.as_str().to_string()
}

pub(super) fn unsafe_call_path(expression: &str) -> String {
    let normalized = normalize_snippet(expression);
    if contains_call_name(&normalized, "new_unchecked") {
        return "new_unchecked".to_string();
    }
    let call = normalized
        .split_once("unsafe")
        .and_then(|(_prefix, after_unsafe)| {
            after_unsafe.split_once('{').map(|(_open, after)| after)
        })
        .unwrap_or(normalized.as_str())
        .split('(')
        .next()
        .unwrap_or("unsafe_fn_call")
        .trim()
        .trim_start_matches("match")
        .trim();
    let call = strip_trailing_turbofish(call);
    if call.is_empty() {
        "unsafe_fn_call".to_string()
    } else if let Some((_prefix, method)) = call.rsplit_once('.') {
        method.trim_matches(':').to_string()
    } else if let Some((_prefix, function)) = call.rsplit_once("::") {
        function.trim_matches(':').to_string()
    } else {
        call.trim_matches(':').to_string()
    }
}

fn strip_trailing_turbofish(call: &str) -> &str {
    let call = call.trim();
    if !call.ends_with('>') {
        return call;
    }

    let mut depth = 0usize;
    for (idx, ch) in call.char_indices().rev() {
        match ch {
            '>' => depth += 1,
            '<' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let prefix = &call[..idx];
                    if let Some(without_colons) = prefix.strip_suffix("::") {
                        return without_colons;
                    }
                    return call;
                }
            }
            _ => {}
        }
    }

    call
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
