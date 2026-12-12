//! Publish complete files. Never open a previous report, partial, manifest,
//! or sidecar for truncation. Readers can keep using the previous version
//! until the replacement is ready.

use super::super::{GATE_MANIFEST_ARTIFACT, ensure_parent_dir};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct ReportPaths {
    pub report: PathBuf,
    pub status: PathBuf,
    pub partial: PathBuf,
    pub gate: PathBuf,
}

impl ReportPaths {
    pub(super) fn new(report: &Path) -> Self {
        let suffix = |suffix: &str| {
            let mut name = report.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        };
        Self {
            report: report.to_path_buf(),
            status: suffix(".status.json"),
            partial: suffix(".partial"),
            gate: report.with_file_name(GATE_MANIFEST_ARTIFACT),
        }
    }

    pub(super) fn write_partial(&self, rendered: &str) -> Result<(), String> {
        replace_with_destination(&self.partial, rendered, Some(&self.report))
    }

    pub(super) fn promote(&self, rendered: &str) -> Result<(), String> {
        self.write_partial(rendered)?;
        fs::rename(&self.partial, &self.report).map_err(|err| {
            format!(
                "rename partial repo report {} to {} failed: {err}",
                self.partial.display(),
                self.report.display()
            )
        })
    }
}

/// Validate all destinations before writing even the start stub.
pub(crate) fn repo_protected_outputs(
    report: &Path,
) -> Result<Vec<(&'static str, PathBuf)>, String> {
    let paths = ReportPaths::new(report);
    if paths.report == paths.gate
        || (cfg!(any(windows, target_os = "macos"))
            && report.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .eq_ignore_ascii_case(GATE_MANIFEST_ARTIFACT)
            }))
    {
        return Err(format!(
            "--out conflicts with the gate manifest at {}. Choose a different report name.",
            paths.gate.display()
        ));
    }
    Ok(vec![
        ("--out", paths.report),
        ("status sidecar", paths.status),
        ("partial report", paths.partial),
        ("gate manifest", paths.gate),
    ])
}

fn temporary_sibling(path: &Path, destination: Option<&Path>) -> io::Result<(PathBuf, File)> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Set permissions at creation time, before writing any content.
        // A partial must respect both its own mode and the final report's.
        // New files still use the caller's umask. Never follow stale links.
        let mut mode = 0o666;
        for target in [Some(path), destination].into_iter().flatten() {
            match target.symlink_metadata() {
                Ok(meta) if meta.is_file() => mode &= meta.permissions().mode(),
                Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
                _ => {}
            }
        }
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = destination;
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    for _ in 0..64 {
        let id = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(".unsafe-review-{}-{id}.tmp", std::process::id()));
        match options.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve a temporary file",
    ))
}

pub(super) fn replace(path: &Path, contents: &str) -> Result<(), String> {
    replace_with_destination(path, contents, None)
}

fn replace_with_destination(
    path: &Path,
    contents: &str,
    destination: Option<&Path>,
) -> Result<(), String> {
    ensure_parent_dir(path)?;
    let (tmp, mut file) = temporary_sibling(path, destination)
        .map_err(|err| format!("stage {} failed: {err}", path.display()))?;
    let written = file.write_all(contents.as_bytes());
    drop(file);
    if let Err(err) = written.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write {} failed: {err}", path.display()));
    }
    Ok(())
}
