//! Facts known to the producer about the scope of a ReviewCard snapshot.
//! Keep them with the report so a detached artifact is still interpretable.

use super::AnalyzeOutput;
use serde::{Deserialize, Serialize};

/// Reasons a set of cards cannot establish repository-wide absence, in
/// addition to the existing card cap and rejected/unresolved diff paths.
/// A filter is a valid declared scope even if it happens to match every file.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScanLimitations {
    /// The caller supplied include or exclude patterns.
    pub filtered: bool,
    /// Matching Rust files left out by a binding file limit.
    pub omitted_files: usize,
    /// Scanned files where the Rust parser reported at least one error.
    pub parse_error_files: usize,
    /// Bound source files missing from discovery without confirmed deletion,
    /// or ambiguous legacy file markers that cannot be attributed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unverified_baseline_files: usize,
    /// This is a checkpoint of the files processed so far.
    pub incomplete: bool,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

impl ScanLimitations {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(crate) fn partial(&self) -> bool {
        self.incomplete
            || self.omitted_files > 0
            || self.parse_error_files > 0
            || self.unverified_baseline_files > 0
    }

    pub(crate) fn description(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut reasons = Vec::new();
        if self.incomplete {
            reasons.push("partial report of completed files".to_string());
        }
        if self.filtered {
            reasons.push("explicit file filters".to_string());
        }
        if self.omitted_files > 0 {
            reasons.push(format!(
                "--max-files omitted {} Rust file(s)",
                self.omitted_files
            ));
        }
        if self.parse_error_files > 0 {
            reasons.push(format!(
                "parse errors in {} Rust file(s)",
                self.parse_error_files
            ));
        }
        if self.unverified_baseline_files > 0 {
            reasons.push(format!(
                "{} baseline file(s) could not be verified",
                self.unverified_baseline_files
            ));
        }
        Some(reasons.join(", "))
    }

    /// Visible alongside counts even when the scan yielded zero cards.
    pub fn notice(&self) -> Option<String> {
        self.description().map(|reasons| {
            format!("Limited scan ({reasons}). Missing cards cannot confirm resolution.")
        })
    }
}

impl AnalyzeOutput {
    /// Whether every requested file could be analyzed without truncation
    /// or parse recovery. A complete diff or filtered scan can still cover
    /// less than the full repository.
    pub fn complete_for_declared_scope(&self) -> bool {
        !self.summary.scan_capped
            && !self.summary.scan_limitations.partial()
            && self.unresolved_diff_files.is_empty()
            && self.rejected_diff_files.is_empty()
    }

    /// File-level checks must also verify the subject was in scope.
    pub(crate) fn can_confirm_absence(&self) -> bool {
        self.complete_for_declared_scope() && !self.summary.scan_limitations.filtered
    }
}
