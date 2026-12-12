//! Phase latency clocks for review commands (`check`, `repo`, `first-pr`).
//!
//! The CLI emit layer owns every wall-clock measurement: core exposes
//! deterministic counts (files, bytes, lines, sites, cards) and per-file
//! `scan_ms` diagnostics, but only the process that runs the command can
//! observe how long each phase took. A [`PhaseClock`] records named spans
//! between ticks; [`LatencyReceipt`] serializes them with the identities a
//! later baseline comparison needs (tool, command, scope, input digest) and
//! nothing it must not retain (no source contents, no card contents).
//!
//! Receipts are written only when the caller passes `--latency-out <path>`,
//! and only for runs that complete the emit path. A failed or interrupted
//! run emits no receipt rather than a partial one.
//!
//! Diagnostic only — not a coverage claim, proof, UB-free, Miri-clean,
//! site-execution, or performance guarantee.

use std::time::Instant;
use unsafe_review_core::{AnalyzeOutput, ScanLimitations};

/// Phase names emitted in fixed order by the review commands. New phases
/// append at the end; existing names are never renamed so baseline receipts
/// stay comparable across tool versions.
pub(crate) const PHASE_INPUT: &str = "input_resolution";
pub(crate) const PHASE_ANALYZE: &str = "analyze";
pub(crate) const PHASE_RECEIPT_AUDIT: &str = "receipt_audit";
pub(crate) const PHASE_POLICY_EVAL: &str = "policy_eval";
pub(crate) const PHASE_PROJECTIONS: &str = "projections";
pub(crate) const PHASE_ARTIFACT_WRITES: &str = "artifact_writes";

/// Schema version of the serialized latency receipt.
pub(crate) const LATENCY_RECEIPT_SCHEMA_VERSION: &str = "1.0";

/// One measured phase: wall-clock milliseconds between the previous tick
/// (or clock start) and this tick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LatencyPhase {
    pub name: &'static str,
    pub elapsed_ms: u64,
}

/// Wall-clock phase recorder. Exactly one tick per phase, in emit order.
pub(crate) struct PhaseClock {
    last: Instant,
    phases: Vec<LatencyPhase>,
}

impl PhaseClock {
    pub(crate) fn start() -> Self {
        Self {
            last: Instant::now(),
            phases: Vec::new(),
        }
    }

    /// Close the current span under `name` and start the next one.
    pub(crate) fn tick(&mut self, name: &'static str) {
        let now = Instant::now();
        let elapsed_ms = now
            .duration_since(self.last)
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX);
        self.last = now;
        self.phases.push(LatencyPhase { name, elapsed_ms });
    }

    pub(crate) fn phases(&self) -> &[LatencyPhase] {
        &self.phases
    }
}

/// Policy outcome of the run that produced the receipt, as decided by the
/// emit layer after policy evaluation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PolicyOutcome {
    Pass,
    Fail,
    /// The command never evaluates a policy (advisory-only paths).
    NotEvaluated,
}

impl PolicyOutcome {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            PolicyOutcome::Pass => "pass",
            PolicyOutcome::Fail => "fail",
            PolicyOutcome::NotEvaluated => "not_evaluated",
        }
    }
}

/// Terminal completeness state of the run. The receipt is written only on
/// the completed emit path, so `analysis` is always `"complete"` here; the
/// struct exists so a partial, capped, cancelled, or policy-failed run can
/// never be mistaken for a clean completed analysis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LatencyOutcome {
    pub policy: PolicyOutcome,
    pub scan_limitations: ScanLimitations,
    /// True when the scan emitted fewer cards than it discovered because the
    /// `max_cards` cap was exceeded. Every count in the receipt is
    /// understated while this is true.
    pub scan_capped: bool,
    pub card_cap: Option<usize>,
    /// Files named by a diff scope that were not scanned at all. Non-empty
    /// means the run reviewed less than the diff names.
    pub unresolved_diff_files: usize,
    pub rejected_diff_files: usize,
}

impl LatencyOutcome {
    pub(crate) fn from_output(output: &AnalyzeOutput, policy: PolicyOutcome) -> Self {
        Self {
            policy,
            scan_capped: output.summary.scan_capped,
            card_cap: output.summary.card_cap,
            scan_limitations: output.summary.scan_limitations,
            unresolved_diff_files: output.unresolved_diff_files.len(),
            rejected_diff_files: output.rejected_diff_files.len(),
        }
    }
}

/// Machine-readable latency receipt for one completed review command.
pub(crate) struct LatencyReceipt<'a> {
    pub tool_version: &'a str,
    /// Exact tool source commit baked at build time (`build.rs`), or
    /// `"unknown"` when built without git metadata.
    pub tool_commit: &'a str,
    /// Digest of the running binary, so a receipt can be tied to the exact
    /// bytes that produced it. `"unknown"` when the binary is unreadable.
    pub tool_binary_digest: &'a str,
    /// Toolchain that built the binary, baked at build time.
    pub build_rustc: &'a str,
    pub command: &'a str,
    pub scope: &'a str,
    /// Caller-supplied input identity (diff digest, base/head pair, or a
    /// machine-local root fingerprint). Never source contents, never an
    /// absolute path.
    pub input_identity: &'a str,
    /// Digest of the command options that affect the analysis
    /// (policy, caps, format). Paths and machine-local values are excluded.
    pub options_digest: &'a str,
    /// Whether the analyzed worktree had uncommitted changes (`None` when
    /// git was unavailable).
    pub dirty_worktree: Option<bool>,
    pub outcome: LatencyOutcome,
    pub phases: Vec<LatencyPhase>,
    pub cards: usize,
    pub output_bytes_total: u64,
}

impl LatencyReceipt<'_> {
    pub(crate) fn to_json(&self) -> serde_json::Value {
        let mut receipt = serde_json::json!({
            "schema_version": LATENCY_RECEIPT_SCHEMA_VERSION,
            "tool": "unsafe-review",
            "tool_version": self.tool_version,
            "tool_commit": self.tool_commit,
            "tool_binary_digest": self.tool_binary_digest,
            "build_rustc": self.build_rustc,
            "command": self.command,
            "scope": self.scope,
            "input_identity": self.input_identity,
            "options_digest": self.options_digest,
            "dirty_worktree": self.dirty_worktree,
            "outcome": {
                "analysis": "complete",
                "policy": self.outcome.policy.as_str(),
                "scan_capped": self.outcome.scan_capped,
                "card_cap": self.outcome.card_cap,
                "unresolved_diff_files": self.outcome.unresolved_diff_files,
                "rejected_diff_files": self.outcome.rejected_diff_files,
            },
            "phases": self.phases.iter().map(|phase| serde_json::json!({
                "name": phase.name,
                "elapsed_ms": phase.elapsed_ms,
            })).collect::<Vec<_>>(),
            "total_ms": self.phases.iter().map(|phase| phase.elapsed_ms).sum::<u64>(),
            "cards": self.cards,
            "output_bytes_total": self.output_bytes_total,
        });
        if !self.outcome.scan_limitations.is_empty() {
            receipt["outcome"]["scan_limitations"] =
                serde_json::json!(self.outcome.scan_limitations);
        }
        receipt
    }
}

/// Input identity for a receipt: the strongest stable identifier the
/// provenance block offers. A diff digest identifies the exact input; a
/// base/head pair identifies the exact range (a base alone does not, since
/// one base admits many heads); otherwise a machine-local fingerprint of
/// the root path, which is reproducible on the same machine but portable
/// nowhere. Never source contents, never a raw absolute path.
pub(crate) fn input_identity(provenance: &unsafe_review_core::Provenance) -> String {
    if let Some(digest) = &provenance.diff_sha256 {
        return format!("diff-sha256:{digest}");
    }
    if let (Some(base), Some(head)) = (&provenance.base_sha, &provenance.head_sha) {
        return format!("base:{base}:head:{head}");
    }
    if let Some(base) = &provenance.base_sha {
        return format!("base:{base}");
    }
    if let Some(root) = &provenance.root_abs {
        let fingerprint = unsafe_review_core::sha256_hex_of(root.as_bytes());
        let short = fingerprint.get(..16).unwrap_or(&fingerprint);
        return format!("root-path-sha256:{short}");
    }
    "root:unspecified".to_string()
}

/// Canonical digest of the `check`-family options that affect the analysis:
/// policy, card cap, and output shape. Paths and other machine-local values
/// are excluded by construction.
pub(crate) fn digest_check_options(
    policy: &str,
    max_cards: Option<usize>,
    format: &str,
    short: bool,
) -> String {
    digest_options(&[
        ("policy", policy.to_string()),
        ("max_cards", opt_usize(max_cards)),
        ("format", format.to_string()),
        ("short", short.to_string()),
    ])
}

/// Canonical digest of the `repo` options: everything in
/// [`digest_check_options`] plus the discovery settings that select the
/// analyzed file set, plus the scan timeout. Two runs over the same root
/// with different file selection must never share a digest.
pub(crate) fn digest_repo_options(
    policy: &str,
    max_cards: Option<usize>,
    format: &str,
    short: bool,
    discovery: &unsafe_review_core::DiscoveryOptions,
    timeout_seconds: Option<u64>,
) -> String {
    digest_options(&[
        ("policy", policy.to_string()),
        ("max_cards", opt_usize(max_cards)),
        ("format", format.to_string()),
        ("short", short.to_string()),
        ("include", discovery.include.join(",")),
        ("exclude", discovery.exclude.join(",")),
        ("respect_gitignore", discovery.respect_gitignore.to_string()),
        (
            "large_repo_ignores",
            discovery.large_repo_ignores.to_string(),
        ),
        ("max_files", opt_usize(discovery.max_files)),
        ("timeout_seconds", opt_u64(timeout_seconds)),
    ])
}

fn opt_usize(value: Option<usize>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "none".to_string())
}

fn opt_u64(value: Option<u64>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "none".to_string())
}

/// Canonical digest of the command options that affect the analysis.
/// Each pair is `name=value` in the caller's order; paths and other
/// machine-local values must not be passed in.
pub(crate) fn digest_options(pairs: &[(&str, String)]) -> String {
    let canonical = pairs
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("\n");
    let digest = unsafe_review_core::sha256_hex_of(canonical.as_bytes());
    format!("sha256:{}", digest.get(..16).unwrap_or(&digest))
}

/// Digest of the currently running binary, or `"unknown"` when the binary
/// cannot be read back (deleted or unreadable executable).
///
/// FNV-1a 64, not SHA-256: a debug binary exceeds 100MB and a cryptographic
/// hash costs seconds on every receipt write, which would dominate the very
/// phases being measured. The algorithm rides in the value
/// (`"fnv1a64:..."`), so the binding is explicit: build identity, not a
/// tamper proof.
pub(crate) fn running_binary_digest() -> String {
    std::env::current_exe()
        .and_then(std::fs::File::open)
        .and_then(hash_binary)
        .map_or_else(
            |_| "unknown".to_string(),
            |hash| format!("fnv1a64:{hash:016x}"),
        )
}

// Profiling a small review should not require a second copy of the
// executable in memory. Keep the existing byte order and digest format.
fn hash_binary(mut reader: impl std::io::Read) -> std::io::Result<u64> {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut buffer = [0u8; 32 * 1024];
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => return Ok(hash),
            Ok(count) => count,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        for &byte in &buffer[..count] {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// Resolve existing aliases even when the output or some of its parent
/// directories do not exist yet. A dangling link may start resolving as
/// soon as the primary report is created, so it cannot establish separation.
fn normalize_for_collision(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    use std::path::Component;

    if let Ok(canonical) = path.canonicalize() {
        return Ok(canonical);
    }
    let absolute = std::path::absolute(path)
        .map_err(|err| format!("--latency-out cannot resolve {}: {err}", path.display()))?;
    let mut normalized = std::path::PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(name) => {
                normalized.push(name);
                if normalized.is_symlink() {
                    normalized = normalized.canonicalize().map_err(|err| {
                        format!(
                            "--latency-out cannot verify separation from unresolved link {}: {err}",
                            normalized.display()
                        )
                    })?;
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    Ok(normalized)
}

fn same_destination(left: &std::path::Path, right: &std::path::Path) -> Result<bool, String> {
    if left == right
        || (cfg!(any(windows, target_os = "macos"))
            && left.as_os_str().eq_ignore_ascii_case(right.as_os_str()))
    {
        return Ok(true);
    }
    // Canonical names do not identify hard links. Only compare regular files
    // so verifying names never opens a pipe or a device.
    if left.is_file() && right.is_file() {
        return same_file::is_same_file(left, right).map_err(|err| {
            format!(
                "--latency-out cannot compare {} and {}: {err}",
                left.display(),
                right.display()
            )
        });
    }
    Ok(false)
}

/// Reject a `--latency-out` destination that collides with a command output.
/// Each protected entry is `(flag name, path)`; on collision the error names
/// both flags. Without this a receipt write silently replaces the rendered
/// report (or a bundle artifact), destroying the run's primary output.
pub(crate) fn reject_latency_collision(
    latency_out: &std::path::Path,
    protected: &[(&str, &std::path::Path)],
) -> Result<(), String> {
    let candidate = normalize_for_collision(latency_out)?;
    for (flag, path) in protected {
        if same_destination(&candidate, &normalize_for_collision(path)?)? {
            return Err(format!(
                "--latency-out must not overwrite the {flag} output (both resolve to {})",
                candidate.display()
            ));
        }
    }
    Ok(())
}

/// Inputs for one receipt write, bundled so the emit call sites stay
/// readable.
pub(crate) struct ReceiptParams<'a> {
    pub path: Option<&'a std::path::Path>,
    pub command: &'static str,
    pub scope: &'a str,
    pub provenance: &'a unsafe_review_core::Provenance,
    pub options_digest: &'a str,
    pub outcome: &'a LatencyOutcome,
    pub clock: &'a PhaseClock,
    pub cards: usize,
    pub output_bytes_total: u64,
}

/// Build and write the receipt when `path` is `Some`; a no-op returning
/// `Ok(())` when the caller did not request one. Write failures are errors:
/// an explicitly requested output must not fail silently.
///
/// The receipt is written only for runs that reach the emit path, after
/// policy evaluation, so `outcome` always describes a completed analysis.
pub(crate) fn write_receipt_if_requested(params: ReceiptParams<'_>) -> Result<(), String> {
    let Some(path) = params.path else {
        return Ok(());
    };
    let binary_digest = running_binary_digest();
    let receipt = LatencyReceipt {
        tool_version: env!("CARGO_PKG_VERSION"),
        tool_commit: env!("UNSAFE_REVIEW_BUILD_COMMIT"),
        tool_binary_digest: &binary_digest,
        build_rustc: env!("UNSAFE_REVIEW_BUILD_RUSTC"),
        command: params.command,
        scope: params.scope,
        input_identity: &input_identity(params.provenance),
        options_digest: params.options_digest,
        dirty_worktree: params.provenance.dirty_worktree,
        outcome: params.outcome.clone(),
        phases: params.clock.phases().to_vec(),
        cards: params.cards,
        output_bytes_total: params.output_bytes_total,
    };
    write_latency_receipt(path, &receipt).map(|_| ())
}

/// Serialize `receipt` as JSON and write it to `path`, creating parent
/// directories. Returns the bytes written.
pub(crate) fn write_latency_receipt(
    path: &std::path::Path,
    receipt: &LatencyReceipt<'_>,
) -> Result<u64, String> {
    let rendered = serde_json::to_string_pretty(&receipt.to_json())
        .map_err(|err| format!("serialize latency receipt failed: {err}"))?;
    crate::output_file::replace(path, &rendered)?;
    Ok(rendered.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_hash_preserves_fnv_across_reads() -> std::io::Result<()> {
        assert_eq!(hash_binary(&b""[..])?, 0xcbf2_9ce4_8422_2325);
        assert_eq!(hash_binary(&b"hello"[..])?, 0xa430_d846_80aa_bd0b);
        let mut bytes: Vec<u8> = (0..=255).cycle().take(256 * 257).collect();
        bytes.extend_from_slice(&[0, 129, 255]);
        assert_eq!(hash_binary(bytes.as_slice())?, 0xe342_5aff_b6bc_a23f);
        Ok(())
    }

    #[test]
    fn binary_hash_retries_interruptions_and_rejects_partial_reads() -> std::io::Result<()> {
        use std::io::{self, ErrorKind, Read};

        struct FailOnce(Option<ErrorKind>);
        impl Read for FailOnce {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                self.0.take().map_or(Ok(0), |kind| Err(kind.into()))
            }
        }

        let split = b"he"
            .chain(FailOnce(Some(ErrorKind::Interrupted)))
            .chain(&b"llo"[..]);
        assert_eq!(hash_binary(split)?, 0xa430_d846_80aa_bd0b);
        let broken = b"he".chain(FailOnce(Some(ErrorKind::Other)));
        assert!(matches!(hash_binary(broken), Err(err) if err.kind() == ErrorKind::Other));
        Ok(())
    }

    #[test]
    fn ticks_record_phases_in_emit_order() {
        let mut clock = PhaseClock::start();
        clock.tick(PHASE_INPUT);
        clock.tick(PHASE_ANALYZE);
        let names: Vec<&str> = clock.phases().iter().map(|phase| phase.name).collect();
        assert_eq!(names, vec![PHASE_INPUT, PHASE_ANALYZE]);
    }

    fn test_outcome() -> LatencyOutcome {
        LatencyOutcome {
            policy: PolicyOutcome::Pass,
            scan_limitations: ScanLimitations::default(),
            scan_capped: false,
            card_cap: None,
            unresolved_diff_files: 0,
            rejected_diff_files: 0,
        }
    }

    #[test]
    fn receipt_carries_identities_and_no_source_contents() {
        let mut clock = PhaseClock::start();
        clock.tick(PHASE_ANALYZE);
        let receipt = LatencyReceipt {
            tool_version: "0.0.0-test",
            tool_commit: "abc123",
            tool_binary_digest: "fnv1a64:def456",
            build_rustc: "rustc 1.0.0-test",
            command: "check",
            scope: "diff",
            input_identity: "sha256:abc",
            options_digest: "sha256:opts",
            dirty_worktree: Some(false),
            outcome: test_outcome(),
            phases: clock.phases().to_vec(),
            cards: 3,
            output_bytes_total: 100,
        };
        let json = receipt.to_json();
        assert_eq!(json["schema_version"], "1.0");
        assert_eq!(json["tool"], "unsafe-review");
        assert_eq!(json["command"], "check");
        assert_eq!(json["tool_commit"], "abc123");
        assert_eq!(json["outcome"]["analysis"], "complete");
        assert_eq!(json["outcome"]["policy"], "pass");
        assert_eq!(json["phases"][0]["name"], PHASE_ANALYZE);
        assert_eq!(json["cards"], 3);
        let serialized = json.to_string();
        assert!(
            !serialized.contains("unsafe {"),
            "receipt must never embed source contents"
        );
    }

    #[test]
    fn input_identity_prefers_diff_then_base_head_pair() {
        use unsafe_review_core::Provenance;
        let mut provenance = Provenance::new_now();
        provenance.diff_sha256 = Some("digest".to_string());
        provenance.base_sha = Some("base".to_string());
        provenance.head_sha = Some("head".to_string());
        assert_eq!(input_identity(&provenance), "diff-sha256:digest");
        provenance.diff_sha256 = None;
        assert_eq!(input_identity(&provenance), "base:base:head:head");
        provenance.head_sha = None;
        assert_eq!(input_identity(&provenance), "base:base");
    }

    #[test]
    fn input_identity_never_embeds_absolute_paths() {
        use unsafe_review_core::Provenance;
        let mut provenance = Provenance::new_now();
        provenance.root_abs = Some("/home/someone/secret/checkout".to_string());
        let identity = input_identity(&provenance);
        assert!(
            identity.starts_with("root-path-sha256:"),
            "root fallback must be a fingerprint, got: {identity}"
        );
        assert!(
            !identity.contains("someone"),
            "identity must not leak path contents: {identity}"
        );
        let again = input_identity(&provenance);
        assert_eq!(identity, again, "fingerprint must be stable");
    }

    #[test]
    fn options_digest_is_stable_and_option_sensitive() {
        let pairs = [
            ("policy", "advisory".to_string()),
            ("max_cards", "50".to_string()),
        ];
        let first = digest_options(&pairs);
        assert_eq!(first, digest_options(&pairs));
        let changed = [
            ("policy", "no-new-debt".to_string()),
            ("max_cards", "50".to_string()),
        ];
        assert_ne!(first, digest_options(&changed));
    }

    #[test]
    fn repo_digest_distinguishes_file_selection() {
        use unsafe_review_core::DiscoveryOptions;
        let base = DiscoveryOptions::repo_defaults();
        let varied = DiscoveryOptions {
            include: vec!["src/**".to_string()],
            ..DiscoveryOptions::repo_defaults()
        };
        let first = digest_repo_options("advisory", None, "Json", false, &base, None);
        assert_eq!(
            first,
            digest_repo_options("advisory", None, "Json", false, &base, None)
        );
        assert_ne!(
            first,
            digest_repo_options("advisory", None, "Json", false, &varied, None)
        );
        assert_ne!(
            first,
            digest_repo_options("advisory", None, "Json", false, &base, Some(60))
        );
    }

    #[test]
    #[cfg(unix)]
    fn latency_out_symlink_alias_is_rejected() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!("latency-collision-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|err| format!("test setup failed: {err}"))?;
        let report = dir.join("report.json");
        std::fs::write(&report, "{}").map_err(|err| format!("test setup failed: {err}"))?;
        let alias = dir.join("alias.json");
        std::os::unix::fs::symlink(&report, &alias)
            .map_err(|err| format!("test setup failed: {err}"))?;
        let rejected = reject_latency_collision(&alias, &[("--out", &report)]);
        assert!(
            rejected.is_err(),
            "a symlink alias for the report must collide"
        );
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn latency_out_collision_with_report_is_rejected() -> Result<(), String> {
        use std::path::Path;
        let collision = reject_latency_collision(
            Path::new("target/report.json"),
            &[("--out", Path::new("target/report.json"))],
        );
        assert!(collision.is_err());
        let dotted = reject_latency_collision(
            Path::new("target/sub/../report.json"),
            &[("--out", Path::new("target/./report.json"))],
        );
        assert!(dotted.is_err(), "normalization must catch ./ and ../");
        reject_latency_collision(
            Path::new("target/latency.json"),
            &[("--out", Path::new("target/report.json"))],
        )?;
        Ok(())
    }
}
