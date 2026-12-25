//! Read-only Git discovery primitives behind the canonical change sets.
//!
//! Every helper here observes user state without mutating it: `rev-parse`,
//! `diff --name-status`, and `ls-files` variants that read the index,
//! worktree, and object names but never write objects, refs, index entries,
//! or worktree bytes. In particular the index identity is a digest over
//! `ls-files --stage` records and intent-to-add flags.

use super::changeset::{FileChangeKind, FileRename, OmissionReason, OmittedFile};
use crate::sha256_hex_of;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

// Upper bound for one read-only Git plumbing call. Normal calls finish in
// milliseconds; the bound only converts a stalled child (slow host, lock,
// prompt, or a held-open inherited stdio) into a fail-closed error instead
// of hanging the analysis — and, under the LSP server, the whole refresh —
// forever. Overridable for tests and slow hosts via
// `UNSAFE_REVIEW_GIT_TIMEOUT_SECS` (positive integer seconds).
fn git_timeout() -> Duration {
    parse_git_timeout(
        std::env::var("UNSAFE_REVIEW_GIT_TIMEOUT_SECS")
            .ok()
            .as_deref(),
    )
}

fn parse_git_timeout(raw: Option<&str>) -> Duration {
    const DEFAULT_SECS: u64 = 60;
    raw.and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(DEFAULT_SECS))
}

// A read query must not refresh the index, invoke a file-system monitor
// or fetch objects from a partial clone.
pub(crate) fn git_command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    // The analyzer runs embedded in long-lived hosts (notably the LSP
    // server, whose stdin is an open protocol pipe). A child that inherits
    // stdin can block forever on a prompt or a read instead of failing, so
    // every Git query runs with stdin detached.
    cmd.stdin(Stdio::null());
    // Git exports repository-local overrides to hooks. They take precedence
    // over -C and could supply another checkout's index or objects. Resolve
    // the selected worktree and its own index, including linked worktrees.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_GRAFT_FILE",
        "GIT_SHALLOW_FILE",
        "GIT_IMPLICIT_WORK_TREE",
        "GIT_PREFIX",
        "GIT_QUARANTINE_PATH",
    ] {
        cmd.env_remove(key);
    }
    cmd.arg("-C")
        .arg(root)
        .args(["-c", "core.fsmonitor=false"])
        // Some Git versions refresh stat records after diff even with
        // GIT_OPTIONAL_LOCKS=0. Keep even the on-disk index bytes intact.
        .args(["-c", "diff.autoRefreshIndex=false"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        // Older Git versions may not recognize GIT_NO_LAZY_FETCH.
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

/// Facts about the repository containing the discovery root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoFacts {
    /// Repository toplevel (absolute, local use only; never embedded in
    /// portable artifacts).
    pub toplevel: PathBuf,
    /// HEAD commit, or `None` when HEAD is unborn.
    pub head_commit: Option<String>,
    /// Whether the repository is shallow.
    pub shallow: bool,
}

/// Locate the repository toplevel for `start` and read its HEAD identity.
///
/// Fails closed when `start` is not inside a Git work tree. An unborn HEAD
/// (no commits yet) is not an error: `head_commit` is `None` and scopes that
/// need a commit report an unborn-head limitation instead.
pub fn discover_repo(start: &Path) -> Result<RepoFacts, String> {
    let (toplevel, shallow) = repo_location(start)?;
    let head_commit = read_head(&toplevel)?;
    Ok(RepoFacts {
        toplevel,
        head_commit,
        shallow,
    })
}

// An explicit commit pair needs the repository, not a working HEAD.
pub(super) fn repo_location(start: &Path) -> Result<(PathBuf, bool), String> {
    let toplevel = git_output(
        start,
        &["rev-parse", "--show-toplevel"],
        "locate the repository toplevel",
    )?;
    let toplevel = PathBuf::from(toplevel);
    let shallow = git_output(
        start,
        &["rev-parse", "--is-shallow-repository"],
        "check for a shallow repository",
    )?
    .trim()
        == "true";
    Ok((toplevel, shallow))
}

fn read_head(root: &Path) -> Result<Option<String>, String> {
    let output = git_output(
        root,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
        "read HEAD commit",
    )
    .ok();
    if let Some(head) = output.filter(|head| !head.is_empty()) {
        return Ok(Some(head));
    }
    // Only a symbolic ref to a missing local branch denotes an unborn
    // repository. Missing objects and failed Git commands are not empty trees.
    let target = git_output(
        root,
        &["symbolic-ref", "--quiet", "HEAD"],
        "resolve unborn HEAD",
    )?;
    let status = status_timeout(
        git_command(root).args(["show-ref", "--verify", "--quiet", &target]),
        "verify unborn HEAD",
    )?;
    if target.starts_with("refs/heads/") && status.code() == Some(1) {
        Ok(None)
    } else {
        Err("unable to resolve HEAD to an available commit".into())
    }
}

/// Options bounding change-set discovery.
#[derive(Clone, Debug)]
pub struct DiscoverOptions {
    /// Include untracked Rust files in worktree-bearing scopes. Staged and
    /// unstaged scopes always list them as omitted instead.
    pub include_untracked: bool,
    /// Cap on listed files; further files become `CapTruncated` omissions
    /// with a `CapReached` limitation. `None` means unbounded.
    pub file_cap: Option<usize>,
}

impl Default for DiscoverOptions {
    fn default() -> Self {
        Self {
            include_untracked: true,
            file_cap: None,
        }
    }
}

mod blobs;
mod filters;
mod index;
mod restored;
pub(super) use blobs::Blobs;
pub use index::discover_index_state;
pub(crate) use index::index_records;
pub(super) use restored::unchanged_restorations;

/// Re-verify that the repository did not move under a local-scope discovery.
///
/// Compares the current HEAD and index state against the values read before
/// discovery. A mismatch means a concurrent mutation (commit, amend, or
/// index update) published a mixed source generation: the change set is
/// rejected with an explicit error rather than presented as current.
/// Commit ranges compare immutable endpoints and need no such check.
pub(crate) fn verify_stable(
    toplevel: &Path,
    before_head: Option<&str>,
    before_index: &str,
) -> Result<(), String> {
    // Bracket the index read to catch HEAD movement during its Git queries.
    // This detects observed changes without acquiring a repository lock.
    let verify_head = || -> Result<(), String> {
        if read_head(toplevel)?.as_deref() == before_head {
            return Ok(());
        }
        Err(
            "repository changed during discovery (HEAD moved); the change set would mix source \
             generations. Re-run the scope command."
                .to_string(),
        )
    };
    verify_head()?;
    let after_index = discover_index_state(toplevel)?;
    if after_index != before_index {
        return Err(
            "repository changed during discovery (index updated); the change set would mix source \
             generations. Re-run the scope command."
                .to_string(),
        );
    }
    verify_head()
}

/// One row of `git diff --name-status -M -z` output.
///
/// For renames, `path` is the source (old) path and `renamed_to` is the
/// target (new) path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NameStatusRow {
    pub(crate) status: char,
    pub(crate) path: PathBuf,
    pub(crate) renamed_to: Option<PathBuf>,
}

/// Run a read-only `git diff --name-status`.
///
/// `cached` selects index-vs-`HEAD` (`--cached`) instead of worktree-vs-index.
/// With explicit endpoints the diff runs between two commits. Rename
/// detection (`-M`) is always on so renames keep their from/to identity, and
/// output is NUL-delimited (`-z`) so unusual paths survive the round trip.
pub(crate) fn diff_name_status(
    toplevel: &Path,
    cached: bool,
    extra: &[&str],
) -> Result<Vec<NameStatusRow>, String> {
    let mut args = vec![
        "diff",
        "--name-status",
        "-M",
        "-z",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        // Report changed gitlink IDs even under diff.ignoreSubmodules=all.
        // Never inspect a submodule checkout or run its configured drivers.
        "--ignore-submodules=dirty",
    ];
    if cached {
        args.push("--cached");
    }
    args.extend(extra);
    args.push("--");
    let working = !cached && extra.len() < 2;
    let overrides = if working {
        filters::driver_overrides(toplevel)?
    } else {
        Vec::new()
    };
    let bytes = git_listing(
        git_command(toplevel)
            .args(&overrides)
            .args(["-c", "diff.renames=true"])
            .args(&args),
        "git diff --name-status",
    )?;
    let mut rows = parse_name_status_nul(&bytes)?;
    if working && rows.iter().any(|row| row.status == 'M') {
        index::verify_modifications(toplevel, extra, &overrides, &mut rows)?;
    }
    // Working diffs can report stat-only paths that never reach the
    // change set. Validate display names after removing those rows.
    if rows.iter().any(|row| {
        row.path.to_str().is_none()
            || row
                .renamed_to
                .as_ref()
                .is_some_and(|path| path.to_str().is_none())
    }) {
        return Err("selected Git path is not valid UTF-8".into());
    }
    Ok(rows)
}

fn git_path(raw: &[u8]) -> Result<&Path, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(Path::new(std::ffi::OsStr::from_bytes(raw)))
    }
    #[cfg(not(unix))]
    std::str::from_utf8(raw)
        .map(Path::new)
        .map_err(|err| format!("Git path is not valid UTF-8: {err}"))
}

/// Parse NUL-delimited `--name-status` rows. Rename rows carry the source
/// path in the path field and the target path as the next NUL field
/// (`R100\0<from>\0<to>\0`, the same order as the tab-delimited layout).
/// Copy rows (`C100\0<from>\0<to>\0`), should one ever appear despite
/// renames-only detection, consume both fields the same way so the parser
/// can never desynchronize; the target is treated as added content.
fn parse_name_status_nul(raw: &[u8]) -> Result<Vec<NameStatusRow>, String> {
    let mut fields = raw.split(|&byte| byte == 0);
    let mut rows = Vec::new();
    while let Some(status_field) = fields.next() {
        if status_field.is_empty() {
            continue;
        }
        let status_field = std::str::from_utf8(status_field)
            .map_err(|err| format!("git diff status is not valid UTF-8: {err}"))?;
        let status = status_field
            .chars()
            .next()
            .ok_or_else(|| "git diff produced an empty status field".to_string())?;
        let path_field = fields.next().ok_or_else(|| {
            format!("git diff status `{status_field}` has no path field; output truncated?")
        })?;
        let path_field = git_path(path_field)?;
        // NUL-delimited rename/copy layout is `<status>\0<from>\0<to>\0`:
        // the path field names the source and the next field names the target.
        if status == 'U' {
            return Err(format!(
                "unmerged index entry at {path_field:?}; resolve conflicts before reviewing"
            ));
        }
        let (path, renamed_to) = if status == 'R' || status == 'C' {
            let to_field = fields.next().ok_or_else(|| {
                "git diff rename/copy row has no target path field; output truncated?".to_string()
            })?;
            (
                path_field.to_path_buf(),
                Some(git_path(to_field)?.to_path_buf()),
            )
        } else {
            (path_field.to_path_buf(), None)
        };
        rows.push(NameStatusRow {
            status,
            path,
            renamed_to,
        });
    }
    Ok(rows)
}

/// True for paths that must never resolve to a file: absolute paths and `..`
/// traversals escaping the root. Mirrors the hostile-input contract in
/// `input::diff` without duplicating its resolver.
pub(crate) fn is_rejected_path(path: &Path) -> bool {
    if path.is_absolute() {
        return true;
    }
    let mut depth = 0i32;
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return true;
                }
            }
            std::path::Component::CurDir => {}
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return true,
            std::path::Component::Normal(_) => depth += 1,
        }
    }
    false
}

pub(crate) fn file_kind_from_status(status: char) -> FileChangeKind {
    match status {
        'A' => FileChangeKind::Added,
        'D' => FileChangeKind::Deleted,
        'T' => FileChangeKind::TypeChanged,
        'U' => FileChangeKind::Modified,
        _ => FileChangeKind::Modified,
    }
}

/// Untracked Rust files under the toplevel, repo-relative, honoring excludes.
/// No other untracked paths are included or reported by local review.
pub(crate) fn untracked_files(toplevel: &Path) -> Result<Vec<PathBuf>, String> {
    let listing = git_listing(
        git_command(toplevel).args(["ls-files", "--others", "--exclude-standard", "-z"]),
        "git ls-files",
    )?;
    listing
        .split(|&byte| byte == 0)
        .filter(|field| field.ends_with(b".rs"))
        .map(|field| {
            std::str::from_utf8(field)
                .map(PathBuf::from)
                .map_err(|err| format!("untracked Rust path is not valid UTF-8: {err}"))
        })
        .collect()
}

pub(crate) fn is_rust_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "rs")
}

pub(crate) type Capture<'a> = dyn FnMut(&Path, Vec<u8>) -> Result<(), String> + 'a;

/// Digest of worktree bytes that differ from the index for `paths`, plus the
/// full bytes of `untracked` files included by the scope. Files are read from
/// the worktree only; nothing is written. An unreadable file is reported
/// through `unreadable_out` and skipped, never silently dropped. Symlinks and
/// other non-regular files (fifos, sockets, directories standing in for a
/// listed file) are never followed or hashed: reading them could block
/// forever or pull out-of-tree bytes into the identity, so they are reported
/// through `non_regular_out` instead.
pub(crate) fn digest_worktree_state(
    toplevel: &Path,
    paths: &BTreeSet<PathBuf>,
    untracked: &[PathBuf],
    unreadable_out: &mut Vec<PathBuf>,
    non_regular_out: &mut Vec<PathBuf>,
    capture: &mut Capture<'_>,
) -> Result<String, String> {
    let placeholders = if paths.is_empty() {
        BTreeSet::new()
    } else {
        index::link_placeholders(toplevel)?
    };
    let mut hasher_input = String::new();
    let untracked: BTreeSet<_> = untracked.iter().collect();
    for path in paths {
        if placeholders.contains(path) {
            non_regular_out.push(path.clone());
            continue;
        }
        let bytes = match read_worktree_file(toplevel, path)? {
            Ok(bytes) => bytes,
            Err(OmissionReason::NonRegularFile) => {
                non_regular_out.push(path.clone());
                continue;
            }
            Err(_) => {
                unreadable_out.push(path.clone());
                continue;
            }
        };
        if untracked.contains(path) {
            hasher_input.push_str("untracked:");
        }
        hasher_input.push_str(&sha256_hex_of(path.as_os_str().as_encoded_bytes()));
        hasher_input.push('\n');
        hasher_input.push_str(&sha256_hex_of(&bytes));
        hasher_input.push('\n');
        capture(path, bytes)?;
    }
    Ok(format!(
        "worktree-sha256:{}",
        sha256_hex_of(hasher_input.as_bytes())
    ))
}

pub(crate) const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

// Distinguish a known omission from a changed generation or an exceeded bound.
pub(crate) fn read_worktree_file(
    root: &Path,
    path: &Path,
) -> Result<Result<Vec<u8>, OmissionReason>, String> {
    use std::io::Read;
    let mut full = root.to_path_buf();
    for part in path.components() {
        let std::path::Component::Normal(part) = part else {
            return Err(format!("invalid worktree path {}", path.display()));
        };
        full.push(part);
        if std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_symlink()) {
            return Ok(Err(OmissionReason::NonRegularFile));
        }
    }
    let before = match std::fs::symlink_metadata(&full) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return Ok(Err(OmissionReason::NonRegularFile)),
        Err(_) => return Ok(Err(OmissionReason::Unreadable)),
    };
    let mut bytes = Vec::new();
    let Ok(file) = std::fs::File::open(&full) else {
        return Ok(Err(OmissionReason::Unreadable));
    };
    if file
        .take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Ok(Err(OmissionReason::Unreadable));
    }
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{} exceeds the {MAX_FILE_BYTES}-byte input limit",
            path.display()
        ));
    }
    let after = std::fs::symlink_metadata(&full).map_err(|err| {
        format!(
            "worktree changed during acquisition of {}: {err}",
            path.display()
        )
    })?;
    if !after.is_file()
        || after.len() != before.len()
        || after.len() != bytes.len() as u64
        || after.modified().ok() != before.modified().ok()
    {
        return Err(format!(
            "worktree changed during acquisition of {}. Re-run the command.",
            path.display()
        ));
    }
    Ok(Ok(bytes))
}

/// Map a status row to its effective (post-image) path, kind, and optional
/// rename record. Renames analyze as their target path with the source
/// carried as `FileChangeKind::Renamed { from }`. Copies analyze as added
/// content at the target path with no rename record: a copy is new content,
/// not a moved identity.
pub(crate) fn rename_mapping(row: &NameStatusRow) -> (PathBuf, FileChangeKind, Option<FileRename>) {
    match &row.renamed_to {
        Some(to) if row.status == 'R' => {
            let kind = FileChangeKind::Renamed {
                from: row.path.clone(),
            };
            let rename = FileRename {
                from: row.path.clone(),
                to: to.clone(),
            };
            (to.clone(), kind, Some(rename))
        }
        Some(to) => (to.clone(), FileChangeKind::Added, None),
        None => (row.path.clone(), file_kind_from_status(row.status), None),
    }
}

/// Effective (post-image) path of a row: the rename target, else the path.
pub(crate) fn effective_path(row: &NameStatusRow) -> &PathBuf {
    row.renamed_to.as_ref().unwrap_or(&row.path)
}

/// Collect rejected-path omissions for `rows`, naming the effective path.
pub(crate) fn rejected_omissions(rows: &[NameStatusRow]) -> Vec<OmittedFile> {
    rows.iter()
        .filter(|row| is_rejected_path(effective_path(row)))
        .map(|row| OmittedFile {
            path: effective_path(row).clone(),
            reason: OmissionReason::PathRejected,
        })
        .collect()
}

/// Split `items` into kept and dropped halves at `cap`. Callers name the
/// dropped files as `CapTruncated` omissions with a `CapReached` limitation
/// so the bound is never silent.
pub(crate) fn apply_cap_note<T>(mut items: Vec<T>, cap: Option<usize>) -> (Vec<T>, Vec<T>) {
    match cap {
        Some(limit) if items.len() > limit => {
            let dropped = items.split_off(limit);
            (items, dropped)
        }
        _ => (items, Vec::new()),
    }
}

/// Read-only worktree dirtiness probe for receipt subject comparison.
///
/// Runs `git status --porcelain=v1` and reports whether the output is
/// non-empty. Like every helper here, it only observes: it never writes
/// objects, refs, index entries, or worktree bytes. Returns `None` when git
/// is unavailable, the directory is not in a work tree, or the probe fails,
/// so callers fail closed to Unknown applicability instead of inventing
/// clean-tree evidence.
///
/// The tool's own receipt store (`.unsafe-review/`, at any depth) is
/// excluded from the pathspec: a saved receipt must not dirty the tree it
/// evidences, or no captured receipt could ever import on re-review.
/// A submodule checkout is never traversed. A visible change still counts
/// as dirty, but hidden submodule state prevents a clean-tree assertion.
pub fn worktree_dirty(start: &Path) -> Option<bool> {
    let status = git_listing(
        git_command(start)
            .args(filters::driver_overrides(start).ok()?)
            .args([
                "status",
                "--porcelain=v1",
                "-z",
                "--ignore-submodules=dirty",
                // Override status.showUntrackedFiles so a hidden untracked
                // source file cannot be mistaken for clean-tree provenance.
                "--untracked-files=all",
                "--",
                ":(exclude).unsafe-review",
            ]),
        "read worktree status",
    )
    .ok()?;
    if !status.is_empty() {
        return Some(true);
    }
    let index = git_listing(
        git_command(start).args(["ls-files", "--stage", "-z", "--", ":/"]),
        "check for submodules",
    )
    .ok()?;
    let has_submodule = index
        .split(|&byte| byte == 0)
        .any(|row| row.starts_with(b"160000 "));
    (!has_submodule).then_some(false)
}

// Enforce the metadata bound while reading, including for an oversized
// untracked inventory. Drop the pipe before waiting on a stopped read.
// The wait is bounded and so is the reader join: a stalled child is killed
// and reported instead of hanging the analysis forever, and a reader that
// still sees no EOF after the kill (a descendant inherited the pipe) is
// abandoned rather than joined forever.
fn bounded_output(cmd: &mut Command, step: &str) -> Result<Vec<u8>, String> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("{step} failed: {err}"))?;
    let stdout = child.stdout.take().ok_or("no Git listing output")?;
    let out_rx = spawn_reader(stdout, LIMIT + 1);
    let status = wait_timeout(&mut child, step)?;
    let (bytes, size) = recv_reader(out_rx, step)?;
    if size as u64 > LIMIT {
        return Err(format!("{step} exceeds the {LIMIT}-byte metadata limit"));
    }
    if !status.success() {
        return Err(format!(
            "{step} failed ({status}); no snapshot was acquired"
        ));
    }
    Ok(bytes)
}

// Grace period for output-reader threads to observe EOF after the child is
// reaped. A reader that outlives this window means a descendant inherited
// the pipe; the thread is abandoned (its blocked read is leaked, not joined)
// and the step fails closed.
const JOIN_GRACE: Duration = Duration::from_secs(5);

fn spawn_reader(
    stream: impl std::io::Read + Send + 'static,
    limit: u64,
) -> std::sync::mpsc::Receiver<(Vec<u8>, std::io::Result<usize>)> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut bytes = Vec::new();
        let read = stream.take(limit).read_to_end(&mut bytes);
        let _ = tx.send((bytes, read));
    });
    rx
}

fn recv_reader(
    rx: std::sync::mpsc::Receiver<(Vec<u8>, std::io::Result<usize>)>,
    step: &str,
) -> Result<(Vec<u8>, usize), String> {
    let (bytes, read) = rx.recv_timeout(JOIN_GRACE).map_err(|err| {
        use std::sync::mpsc::RecvTimeoutError as Timeout;
        match err {
            Timeout::Timeout => {
                format!("{step} reader timed out; child killed, no snapshot was acquired")
            }
            Timeout::Disconnected => {
                format!("{step} reader failed; child killed, no snapshot was acquired")
            }
        }
    })?;
    let size = read.map_err(|err| format!("read {step}: {err}"))?;
    Ok((bytes, size))
}

// Bounded wait for a spawned Git child. Kills a stalled child and reports a
// fail-closed error instead of blocking the caller forever.
fn wait_timeout(child: &mut Child, step: &str) -> Result<ExitStatus, String> {
    wait_timeout_for(child, step, git_timeout())
}

pub(in crate::input) fn wait_timeout_for(
    child: &mut Child,
    step: &str,
    timeout: Duration,
) -> Result<ExitStatus, String> {
    let start = Instant::now();
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|err| format!("wait for {step}: {err}"))?
        {
            return Ok(status);
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "{step} timed out after {}s; child killed, no snapshot was acquired",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn git_listing(cmd: &mut Command, step: &str) -> Result<Vec<u8>, String> {
    let bytes = bounded_output(cmd, step)?;
    if !bytes.is_empty() && bytes.last() != Some(&0) {
        return Err(format!("truncated {step} listing"));
    }
    Ok(bytes)
}

pub(crate) fn git_output(dir: &Path, args: &[&str], step: &str) -> Result<String, String> {
    if args.contains(&"-z") {
        return String::from_utf8(git_listing(git_command(dir).args(args), step)?)
            .map_err(|err| format!("{step} produced invalid UTF-8: {err}"));
    }
    // `Command::output` waits without a bound and inherits stdin by default;
    // run through the same timed spawn as listings so a stalled child fails
    // closed instead of hanging the analysis. Stdin is already detached by
    // `git_command`. Reader joins are bounded like the wait: a descendant
    // holding the pipe cannot hang the join.
    let mut child = git_command(dir)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("{step} failed: {err}"))?;
    let stdout = child.stdout.take().ok_or("no Git output")?;
    let stderr = child.stderr.take().ok_or("no Git error output")?;
    let out_rx = spawn_reader(stdout, u64::MAX);
    let err_rx = spawn_reader(stderr, u64::MAX);
    let status = wait_timeout(&mut child, step)?;
    let (out_bytes, _) = recv_reader(out_rx, step)?;
    let (err_bytes, _) = recv_reader(err_rx, step)?;
    if !status.success() {
        return Err(format!(
            "{step} failed: {}",
            String::from_utf8_lossy(&err_bytes).trim()
        ));
    }
    let value = String::from_utf8(out_bytes)
        .map_err(|err| format!("{step} produced invalid UTF-8: {err}"))?;
    let value = value.strip_suffix('\n').unwrap_or(&value);
    Ok(value.to_string())
}

/// Bounded equivalent of `Command::status` for callers that only need the
/// exit code. Stdin is detached; a stalled child is killed on timeout.
pub(in crate::input) fn status_timeout(
    cmd: &mut Command,
    step: &str,
) -> Result<ExitStatus, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("{step} failed: {err}"))?;
    wait_timeout(&mut child, step)
}

/// Bounded equivalent of `Command::output` for non-Git probes. Stdin is
/// detached; output readers and the wait are bounded like the Git paths.
pub(in crate::input) fn run_bounded(
    cmd: &mut Command,
    step: &str,
) -> Result<std::process::Output, String> {
    cmd.stdin(Stdio::null());
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("{step} failed: {err}"))?;
    let stdout = child.stdout.take().ok_or("no child output")?;
    let stderr = child.stderr.take().ok_or("no child error output")?;
    let out_rx = spawn_reader(stdout, u64::MAX);
    let err_rx = spawn_reader(stderr, u64::MAX);
    let status = wait_timeout(&mut child, step)?;
    let (stdout, _) = recv_reader(out_rx, step)?;
    let (stderr, _) = recv_reader(err_rx, step)?;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn unique_dir(prefix: &str) -> Result<PathBuf, String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|err| format!("create temp dir failed: {err}"))?;
        Ok(dir)
    }

    #[test]
    #[cfg(unix)]
    fn worktree_labels_use_path_bytes_not_display() -> Result<(), String> {
        // Two byte-distinct non-UTF-8 files with identical content must
        // digest distinctly: `display()`-based labels would collapse them.
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let dir = unique_dir("scope-git-labels")?;
        run_git(&dir, &["init", "-q"])?;
        run_git(&dir, &["config", "core.symlinks", "false"])?;
        let first = OsStr::from_bytes(b"a\xff.rs");
        let second = OsStr::from_bytes(b"a\xfe.rs");
        std::fs::write(dir.join(first), "same bytes\n")
            .map_err(|err| format!("write first fixture failed: {err}"))?;
        std::fs::write(dir.join(second), "same bytes\n")
            .map_err(|err| format!("write second fixture failed: {err}"))?;
        let mut unreadable = Vec::new();
        let mut non_regular = Vec::new();
        let mut first_paths = BTreeSet::new();
        first_paths.insert(PathBuf::from(first));
        let first_digest = digest_worktree_state(
            &dir,
            &first_paths,
            &[],
            &mut unreadable,
            &mut non_regular,
            &mut |_, _| Ok(()),
        )?;
        let mut second_paths = BTreeSet::new();
        second_paths.insert(PathBuf::from(second));
        let second_digest = digest_worktree_state(
            &dir,
            &second_paths,
            &[],
            &mut unreadable,
            &mut non_regular,
            &mut |_, _| Ok(()),
        )?;
        let _ = std::fs::remove_dir_all(&dir);
        if first_digest == second_digest {
            return Err("byte-distinct paths must digest distinctly".to_string());
        }
        if !unreadable.is_empty() || !non_regular.is_empty() {
            return Err("both fixtures are regular readable files".to_string());
        }
        Ok(())
    }

    fn run_git(dir: &Path, args: &[&str]) -> Result<(), String> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .map_err(|err| format!("run git {args:?} failed: {err}"))?;
        if !output.status.success() {
            return Err(format!(
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(())
    }

    #[test]
    fn worktree_dirty_ignores_the_receipt_store_only() -> Result<(), String> {
        // A saved receipt must not dirty the tree it evidences, or no
        // captured receipt could ever import on re-review. Every other
        // untracked or modified path still reports dirty.
        let dir = unique_dir("scope-git-receipt-store")?;
        run_git(&dir, &["init", "-q"])?;
        run_git(&dir, &["config", "user.name", "receipt store test"])?;
        run_git(&dir, &["config", "user.email", "receipt@example.test"])?;
        std::fs::write(dir.join("src.rs"), "pub fn f() {}\n")
            .map_err(|err| format!("write fixture failed: {err}"))?;
        run_git(&dir, &["add", "-A"])?;
        run_git(&dir, &["commit", "-qm", "base"])?;
        if worktree_dirty(&dir) != Some(false) {
            return Err("clean tree must report clean".to_string());
        }

        std::fs::create_dir_all(dir.join(".unsafe-review").join("receipts"))
            .map_err(|err| format!("create receipt store failed: {err}"))?;
        std::fs::write(
            dir.join(".unsafe-review")
                .join("receipts")
                .join("miri.json"),
            "{}\n",
        )
        .map_err(|err| format!("write receipt failed: {err}"))?;
        if worktree_dirty(&dir) != Some(false) {
            return Err("the receipt store must not dirty the tree".to_string());
        }

        std::fs::write(dir.join("notes.txt"), "unrelated change\n")
            .map_err(|err| format!("write change failed: {err}"))?;
        if worktree_dirty(&dir) != Some(true) {
            return Err("an unrelated untracked file must report dirty".to_string());
        }
        // The probe must not depend on the user's untracked-files display
        // setting: hiding untracked files must never read as clean.
        run_git(&dir, &["config", "status.showUntrackedFiles", "no"])?;
        if worktree_dirty(&dir) != Some(true) {
            return Err(
                "untracked files must report dirty regardless of status.showUntrackedFiles"
                    .to_string(),
            );
        }
        run_git(&dir, &["config", "--unset", "status.showUntrackedFiles"])?;
        std::fs::write(dir.join("src.rs"), "pub fn f() {}\n// touched\n")
            .map_err(|err| format!("touch fixture failed: {err}"))?;
        if worktree_dirty(&dir) != Some(true) {
            return Err("a modified tracked file must report dirty".to_string());
        }
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}

/// Subprocess bounds: every Git query must fail closed instead of hanging
/// the analysis when a child stalls (observed once as an LSP refresh that
/// never published diagnostics because a `git config` child never exited).
#[cfg(test)]
mod subprocess_bounds_tests {
    use super::{parse_git_timeout, wait_timeout_for};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[cfg(unix)]
    fn stalled_child() -> Command {
        let mut cmd = Command::new("sleep");
        cmd.arg("60");
        cmd
    }

    #[cfg(windows)]
    fn stalled_child() -> Command {
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 60",
        ]);
        cmd
    }

    #[test]
    fn git_timeout_parsing() -> Result<(), String> {
        for (raw, expected_secs) in [
            (None, 60),
            (Some("30"), 30),
            (Some(" 45 "), 45),
            // Invalid, zero, and empty values fail closed to the default.
            (Some("soon"), 60),
            (Some("0"), 60),
            (Some(""), 60),
            (Some("-5"), 60),
        ] {
            let actual = parse_git_timeout(raw);
            if actual != Duration::from_secs(expected_secs) {
                return Err(format!(
                    "timeout for {raw:?} was {actual:?}, expected {expected_secs}s"
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn stalled_child_is_killed_and_reported() -> Result<(), String> {
        let mut child = stalled_child()
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("spawn sleeper failed: {err}"))?;
        let start = Instant::now();
        let outcome = wait_timeout_for(&mut child, "sleeper probe", Duration::from_secs(2));
        let elapsed = start.elapsed();
        match outcome {
            Ok(status) => {
                return Err(format!(
                    "stalled child should time out, exited with {status}"
                ));
            }
            Err(err) => {
                if !err.contains("timed out") {
                    return Err(format!("timeout error lost its cause: {err}"));
                }
            }
        }
        if elapsed >= Duration::from_secs(30) {
            return Err(format!("timeout took too long: {elapsed:?}"));
        }
        // The victim must be reaped, not left running.
        if child.try_wait().map_err(|err| err.to_string())?.is_none() {
            return Err("timed-out child was not reaped".to_string());
        }
        Ok(())
    }
}
