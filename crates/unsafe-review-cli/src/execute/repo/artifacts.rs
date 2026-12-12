//! Publish complete files. Never open a previous report, partial, manifest,
//! or sidecar for truncation. Readers can keep using the previous version
//! until the replacement is ready.

use super::super::GATE_MANIFEST_ARTIFACT;
use crate::output_file::replace_with_destination;
use std::fs;
use std::path::{Path, PathBuf};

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
