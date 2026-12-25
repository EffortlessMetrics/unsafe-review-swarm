use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use tower_lsp_server::ls_types::{Diagnostic, MessageType, Uri};
use unsafe_review_core::{
    AnalysisMode, AnalyzeInput, AnalyzeOutput, DiffSource, PolicyMode, Scope, analyze,
};

use crate::lsp::config::LspConfig;
use crate::lsp::diagnostics::diagnostics_by_uri;
use crate::lsp::state::clear_uris_for_failure;

use super::Backend;

impl Backend {
    pub(super) async fn refresh(&self) {
        let Ok(_guard) = self.refresh_in_flight.try_lock() else {
            *self.refresh_pending.lock().await = true;
            return;
        };

        loop {
            self.refresh_once().await;
            let rerun = {
                let mut pending = self.refresh_pending.lock().await;
                let rerun = *pending;
                *pending = false;
                rerun
            };
            if !rerun {
                break;
            }
        }
    }

    async fn refresh_once(&self) {
        let generation = self.begin_refresh().await;
        let root = self.root.lock().await.clone();
        let cfg = self.config.lock().await.clone();
        let Some(diff) = self.diff_source(&root, &cfg).await else {
            self.mark_diagnostics_failed("unsafe-review could not determine a diff source")
                .await;
            return;
        };
        let (document_versions, unsaved_at_start) = self.document_snapshot().await;
        let input = AnalyzeInput {
            root: root.clone(),
            scope: if cfg.mode == "diff" {
                Scope::Diff
            } else {
                Scope::Repo
            },
            diff,
            mode: if cfg.mode == "diff" {
                AnalysisMode::Draft
            } else {
                AnalysisMode::Repo
            },
            policy: PolicyMode::Advisory,
            include_unchanged_tests: true,
            max_cards: cfg.max_cards,
        };
        let analyzed = tokio::task::spawn_blocking(move || analyze(input)).await;
        let output = match analyzed {
            Ok(Ok(output)) => output,
            Ok(Err(err)) => {
                self.log_refresh_error("unsafe-review analysis failed", &err.to_string())
                    .await;
                self.mark_diagnostics_failed("unsafe-review analysis failed")
                    .await;
                return;
            }
            Err(err) => {
                self.log_refresh_error("unsafe-review analysis task failed", &err.to_string())
                    .await;
                self.mark_diagnostics_failed("unsafe-review analysis task failed")
                    .await;
                return;
            }
        };
        let partial_notice = output.summary.capped_scan_notice();
        let by_uri = diagnostics_by_uri(&root, &output);
        let Some((clear_uris, publish_batches)) = self
            .install_refresh_result(
                output,
                by_uri,
                document_versions,
                unsaved_at_start,
                generation,
            )
            .await
        else {
            self.client
                .log_message(
                    MessageType::INFO,
                    format!("discarded stale unsafe-review refresh generation {generation}"),
                )
                .await;
            return;
        };
        if let Some(notice) = partial_notice {
            self.client
                .log_message(
                    MessageType::WARNING,
                    format!("unsafe-review: {notice} Live diagnostics are partial."),
                )
                .await;
        }
        for (uri, version) in clear_uris {
            self.client.publish_diagnostics(uri, vec![], version).await;
        }
        for (uri, diagnostics, version) in publish_batches {
            // A blocked client can give didChange time to clear the
            // installed result. Never queue further batches after that clear.
            if *self.refresh_generation.lock().await != generation {
                return;
            }
            if !self
                .live_snapshot
                .lock()
                .await
                .diagnostics
                .contains_key(&uri)
            {
                continue;
            }
            self.client
                .publish_diagnostics(uri, diagnostics, version)
                .await;
        }
    }

    async fn diff_source(&self, root: &Path, cfg: &LspConfig) -> Option<DiffSource> {
        if cfg.mode != "diff" {
            return Some(DiffSource::NoneRepoScan);
        }
        let Some(base) = cfg.base.as_ref() else {
            // An empty diff would filter out every card and look like a clean
            // review, so report a failed refresh instead.
            self.client
                .log_message(
                    MessageType::WARNING,
                    "unsafe-review `mode: \"diff\"` needs `base`, the Git revision to compare \
                     with; nothing was reviewed. Set `base` or use `mode: \"repo\"`.",
                )
                .await;
            return None;
        };
        // Bounded like the analyzer Git paths: stdin detached, readers joined
        // with a grace period, child killed on timeout. A stalled diff must
        // degrade to no-diff-source (warning) instead of hanging the refresh.
        let mut child = match std::process::Command::new("git")
            .arg("diff")
            .arg(format!("{base}...HEAD"))
            .current_dir(root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                self.client
                    .log_message(
                        MessageType::WARNING,
                        format!("unsafe-review could not run git diff for base `{base}`: {err}"),
                    )
                    .await;
                return None;
            }
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (out_tx, out_rx) = std::sync::mpsc::channel();
        let (err_tx, err_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::Read;
            let mut bytes = Vec::new();
            let ok = stdout.is_some_and(|mut out| out.read_to_end(&mut bytes).is_ok());
            let _ = out_tx.send((bytes, ok));
        });
        std::thread::spawn(move || {
            use std::io::Read;
            let mut bytes = Vec::new();
            let ok = stderr.is_some_and(|mut err| err.read_to_end(&mut bytes).is_ok());
            let _ = err_tx.send((bytes, ok));
        });
        const DIFF_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
        const JOIN_GRACE: std::time::Duration = std::time::Duration::from_secs(5);
        let start = std::time::Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if start.elapsed() >= DIFF_TIMEOUT {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(_) => break None,
            }
        };
        let out = out_rx
            .recv_timeout(JOIN_GRACE)
            .ok()
            .filter(|(_, ok)| *ok)
            .map(|(bytes, _)| bytes);
        let err_bytes = err_rx
            .recv_timeout(JOIN_GRACE)
            .ok()
            .filter(|(_, ok)| *ok)
            .map(|(bytes, _)| bytes)
            .unwrap_or_default();
        match (status, out) {
            (Some(status), Some(out_bytes)) if status.success() => Some(DiffSource::Text(
                String::from_utf8_lossy(&out_bytes).into_owned(),
            )),
            (Some(_), _) => {
                self.client
                    .log_message(
                        MessageType::WARNING,
                        format!(
                            "unsafe-review git diff failed for base `{base}`: {}",
                            String::from_utf8_lossy(&err_bytes).trim()
                        ),
                    )
                    .await;
                None
            }
            (None, _) => {
                self.client
                    .log_message(
                        MessageType::WARNING,
                        format!(
                            "unsafe-review git diff for base `{base}` timed out; continuing without a diff source"
                        ),
                    )
                    .await;
                None
            }
        }
    }

    async fn begin_refresh(&self) -> u64 {
        let mut generation = self.refresh_generation.lock().await;
        *generation += 1;
        self.live_snapshot.lock().await.current = false;
        *generation
    }

    async fn install_refresh_result(
        &self,
        output: AnalyzeOutput,
        mut by_uri: BTreeMap<Uri, Vec<Diagnostic>>,
        mut versions: BTreeMap<Uri, i32>,
        unsaved_at_start: BTreeSet<Uri>,
        generation: u64,
    ) -> Option<(
        Vec<(Uri, Option<i32>)>,
        Vec<(Uri, Vec<Diagnostic>, Option<i32>)>,
    )> {
        let current_generation = self.refresh_generation.lock().await;
        if *current_generation != generation {
            return None;
        }
        // An unmodified document may have been closed during the scan; its
        // version no longer describes anything the client has open.
        let documents = self.documents.lock().await;
        versions.retain(|uri, version| documents.version(uri) == Some(*version));
        // Closing or saving a peer can refresh the workspace while another
        // buffer still differs from the only source we analyzed on disk.
        by_uri.retain(|uri, _| {
            !unsaved_at_start.contains(uri)
                && !documents.docs.get(uri).is_some_and(|doc| doc.unsaved)
        });
        let current: BTreeSet<_> = by_uri.keys().cloned().collect();
        let clear_uris = {
            let mut previous = self.last_diagnostic_uris.lock().await;
            let clear_uris = previous
                .difference(&current)
                .cloned()
                .map(|uri| {
                    let version = versions.get(&uri).copied();
                    (uri, version)
                })
                .collect::<Vec<_>>();
            *previous = current;
            clear_uris
        };
        let publish_batches = by_uri
            .iter()
            .map(|(uri, diagnostics)| {
                (uri.clone(), diagnostics.clone(), versions.get(uri).copied())
            })
            .collect::<Vec<_>>();
        let mut snapshot = self.live_snapshot.lock().await;
        snapshot.analysis = Some(output);
        snapshot.diagnostics = by_uri;
        snapshot.current = true;
        Some((clear_uris, publish_batches))
    }

    async fn clear_stale_diagnostics(&self) {
        let clear_uris = {
            let mut previous = self.last_diagnostic_uris.lock().await;
            clear_uris_for_failure(&mut previous)
        };
        {
            let mut snapshot = self.live_snapshot.lock().await;
            snapshot.analysis = None;
            snapshot.diagnostics.clear();
            snapshot.current = false;
        }
        for uri in clear_uris {
            let version = self.document_version(&uri).await;
            self.client.publish_diagnostics(uri, vec![], version).await;
        }
    }

    /// Surface a failed refresh to the editor without pretending the file is
    /// clean. A failed analysis must never look identical to a successful
    /// analysis that found zero cards, so this deliberately does NOT touch
    /// `latest_analysis`, `latest_diagnostics`, or any published diagnostics —
    /// the last successful result (if any) stays visible. `context` is a
    /// freshness signal only: it must never claim the file is safe, proven, or
    /// UB-free, and it must never claim the (possibly absent) diagnostics are
    /// current.
    pub(super) async fn mark_diagnostics_failed(&self, context: &str) {
        self.live_snapshot.lock().await.current = false;
        self.client
            .show_message(
                MessageType::WARNING,
                format!(
                    "unsafe-review: {context}. Diagnostics shown (if any) are from the \
                     last successful analysis and are not current; an empty or unchanged \
                     result does not mean this file is safe or clean."
                ),
            )
            .await;
    }

    pub(super) async fn mark_diagnostics_stale(&self) {
        self.begin_refresh().await;
        self.clear_stale_diagnostics().await;
        self.client
            .log_message(
                MessageType::INFO,
                "unsafe-review diagnostics marked stale after document change",
            )
            .await;
    }

    // didSave clears the dirty flag without advancing the LSP version.
    // Snapshot both values under the same lock before reading disk.
    async fn document_snapshot(&self) -> (BTreeMap<Uri, i32>, BTreeSet<Uri>) {
        let documents = self.documents.lock().await;
        let mut versions = BTreeMap::new();
        let mut unsaved = BTreeSet::new();
        for (uri, document) in &documents.docs {
            versions.insert(uri.clone(), document.version);
            if document.unsaved {
                unsaved.insert(uri.clone());
            }
        }
        (versions, unsaved)
    }

    async fn document_version(&self, uri: &Uri) -> Option<i32> {
        self.documents.lock().await.version(uri)
    }

    async fn log_refresh_error(&self, context: &str, detail: &str) {
        self.client
            .log_message(MessageType::ERROR, format!("{context}: {detail}"))
            .await;
    }
}
