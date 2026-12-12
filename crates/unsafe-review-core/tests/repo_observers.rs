//! The same scan must produce the same cards and counts with any observer.

use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use unsafe_review_core::{
    AnalysisMode, AnalysisState, AnalyzeInput, DiscoveryOptions, RepoScanPhase, RepoScanStatus,
    Scope, analyze, analyze_with_discovery_and_progress, analyze_with_discovery_and_repo_events,
    baseline_init, render_json,
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Result<Self> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = std::env::temp_dir().join(format!(
            "unsafe-review-observers-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&root)?;
        let fixture = Self(root);
        for (dir, count) in [("src", 3), ("tests", 0), ("benches", 1), ("examples", 2)] {
            let directory = fixture.0.join(dir);
            fs::create_dir(&directory)?;
            let source: String = (0..count).map(|n| format!(
                "pub fn peek_{n}(v: &[u8], i: usize) -> u8 {{\n    unsafe {{ *v.get_unchecked(i) }}\n}}\n"
            )).collect();
            fs::write(directory.join("sample.rs"), source)?;
        }
        Ok(fixture)
    }

    fn input(&self, max_cards: Option<usize>) -> AnalyzeInput {
        AnalyzeInput {
            root: self.0.clone(),
            scope: Scope::Repo,
            mode: AnalysisMode::Repo,
            max_cards,
            ..AnalyzeInput::default()
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stable(mut status: RepoScanStatus) -> RepoScanStatus {
    status.elapsed_ms = 0;
    for timing in status.file_timings.iter_mut().flatten() {
        timing.scan_ms = 0;
    }
    status
}

#[test]
fn repo_observers_agree_across_caps_and_discovery_order() -> Result {
    let fixture = Fixture::new()?;
    for budget in [
        None,
        Some(0),
        Some(1),
        Some(2),
        Some(3),
        Some(4),
        Some(5),
        Some(6),
        Some(7),
    ] {
        let input = fixture.input(budget);
        let expected = analyze(input.clone())?;
        let mut counts = Vec::new();
        let status_only = analyze_with_discovery_and_progress(
            input.clone(),
            DiscoveryOptions::repo_defaults(),
            |status| {
                counts.push(stable(status.clone()));
                Ok(())
            },
        )?;
        let mut events = Vec::new();
        let mut checkpoints = Vec::new();
        let with_output = analyze_with_discovery_and_repo_events(
            input,
            DiscoveryOptions::repo_defaults(),
            |event| {
                let status = &event.status;
                events.push(stable(status.clone()));
                if let Some(snapshot) = &event.partial_output {
                    assert_eq!(snapshot.cards.len(), status.cards_found);
                    assert_eq!(snapshot.summary.cards, status.cards_found);
                    assert!(snapshot.cards.windows(2).all(|pair| {
                        let a = &pair[0].site.location;
                        let b = &pair[1].site.location;
                        (&a.file, a.line) <= (&b.file, b.line)
                    }));
                    if status.phase == RepoScanPhase::Complete {
                        assert_eq!(render_json(snapshot), render_json(&expected));
                    } else {
                        assert_eq!(status.phase, RepoScanPhase::Scanning);
                        assert_eq!(snapshot.analysis_identity.state, AnalysisState::Partial);
                        assert!(snapshot.summary.scan_limitations.incomplete);
                        assert!(!snapshot.summary.scan_capped);
                        checkpoints.push((status.files_scanned, status.cards_found));
                    }
                }
                Ok(())
            },
        )?;
        assert_eq!(counts, events);
        assert_eq!(checkpoints, [(1, 3), (2, 3), (3, 4), (4, 6)]);
        assert_eq!(render_json(&status_only), render_json(&expected));
        assert_eq!(render_json(&with_output), render_json(&expected));
        assert_eq!(expected.cards.len(), budget.unwrap_or(6).min(6));
        assert_eq!(expected.summary.scan_capped, budget.is_some_and(|n| n < 6));
        if budget == Some(1) {
            assert!(expected.cards[0].site.location.file.starts_with("src"));
        }
    }
    Ok(())
}

#[test]
fn repo_checkpoint_keeps_unseen_debt_until_the_last_file() -> Result {
    let fixture = Fixture::new()?;
    baseline_init(&fixture.0, None, None)?;
    fs::write(fixture.0.join("examples/sample.rs"), "")?;
    let mut partials = 0;
    let output = analyze_with_discovery_and_repo_events(
        fixture.input(None),
        DiscoveryOptions::repo_defaults(),
        |event| {
            if event.status.phase == RepoScanPhase::Scanning
                && let Some(snapshot) = &event.partial_output
            {
                partials += 1;
                assert_eq!(snapshot.summary.resolved_gaps, 0);
                assert_eq!(snapshot.summary.inherited_gaps, 6);
                assert!(snapshot.summary.resolved_baseline_ids.is_empty());
            }
            Ok(())
        },
    )?;
    assert_eq!(partials, 4);
    assert_eq!(output.summary.inherited_gaps, 4);
    assert_eq!(output.summary.resolved_gaps, 2);
    Ok(())
}

#[test]
fn repo_observer_error_stops_before_the_next_read() -> Result {
    let fixture = Fixture::new()?;
    fs::write(fixture.0.join("tests/sample.rs"), [0xff])?;
    let result = analyze_with_discovery_and_progress(
        fixture.input(None),
        DiscoveryOptions::repo_defaults(),
        |status| {
            if status.files_scanned == 1 {
                return Err("cancelled after src".to_string());
            }
            Ok(())
        },
    );
    assert_eq!(result.err().as_deref(), Some("cancelled after src"));
    let result = analyze_with_discovery_and_repo_events(
        fixture.input(None),
        DiscoveryOptions::repo_defaults(),
        |event| {
            if event.partial_output.is_some() {
                return Err("cancelled at checkpoint".to_string());
            }
            Ok(())
        },
    );
    assert_eq!(result.err().as_deref(), Some("cancelled at checkpoint"));
    Ok(())
}
