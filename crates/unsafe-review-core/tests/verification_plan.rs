//! #2327 keeps guard repair ahead of witness work even with a related test.
//! The analyzer reads the fixture without running it.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use unsafe_review_core::{
    AnalysisMode, AnalyzeInput, AnalyzeOutput, ReviewClass, Scope, analyze, collect_context,
};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("cleaning up {} failed: {error}", self.0.display());
        }
    }
}

fn scan(root: &Path, op: &str) -> Result<AnalyzeOutput, String> {
    let source = format!(
        r#"pub fn pick(values: &[u8], index: usize, allow: bool) -> u8 {{
    assert!(index < values.len() {op} allow);
    // SAFETY: the index must be in bounds for values.
    unsafe {{ *values.get_unchecked(index) }}
}}

#[test]
fn smoke() {{
    assert_eq!(pick(&[7], 0, true), 7);
}}
"#
    );
    fs::write(root.join("src/lib.rs"), source).map_err(|e| e.to_string())?;
    analyze(AnalyzeInput {
        root: root.to_path_buf(),
        mode: AnalysisMode::Repo,
        scope: Scope::Repo,
        ..AnalyzeInput::default()
    })
}

#[test]
fn verification_plan_keeps_bypassable_bounds_ahead_of_witness() -> Result<(), String> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("unsafe-review-2327-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).map_err(|e| e.to_string())?;
    let fixture = Fixture(root);
    fs::create_dir(fixture.0.join("src")).map_err(|e| e.to_string())?;
    fs::write(
        fixture.0.join("Cargo.toml"),
        "[package]\nname = \"bounds-plan\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .map_err(|e| e.to_string())?;

    let bypass = scan(&fixture.0, "||")?;
    let repaired = scan(&fixture.0, "&&")?;
    let ([before], [after]) = (bypass.cards.as_slice(), repaired.cards.as_slice()) else {
        return Err("expected one get_unchecked card in each analysis".into());
    };
    assert_eq!(before.site.owner.as_deref(), Some("pick"));
    assert_eq!(before.operation.family.as_str(), "get_unchecked");
    assert_eq!(before.id, after.id);
    assert_eq!(before.related_tests, after.related_tests);
    assert_eq!(before.routes, after.routes);
    assert!(!before.next_action.verify_commands.is_empty());
    assert_ne!(
        bypass.analysis_identity.analysis_id,
        repaired.analysis_identity.analysis_id
    );

    for (output, card, guarded) in [(&bypass, before, false), (&repaired, after, true)] {
        let [bounds] = card.obligation_evidence.as_slice() else {
            return Err("expected one bounds obligation".into());
        };
        assert_eq!(bounds.obligation.key, "bounds");
        assert!(bounds.contract.present && bounds.reach.present);
        assert!(!bounds.witness.present);
        assert_eq!(
            bounds.discharge.present, guarded,
            "{}",
            card.next_action.summary
        );
        let packet = collect_context(output, &card.id).ok_or("missing context packet")?;
        let packet: serde_json::Value = serde_json::from_str(&packet).map_err(|e| e.to_string())?;
        assert_eq!(
            packet["analysis"]["analysis_id"],
            output.analysis_identity.analysis_id
        );
        assert_eq!(packet["card_id"], card.id.0);
        assert_eq!(packet["task"], card.next_action.summary);
        assert_eq!(packet["confirmation_cue"]["runtime_executed"], false);
        let candidates = packet["repair_candidates"]
            .as_array()
            .ok_or("missing candidates")?;
        let kinds: Vec<_> = candidates.iter().map(|c| &c["kind"]).collect();
        if guarded {
            assert_eq!(card.class, ReviewClass::GuardedUnwitnessed);
            assert_eq!(kinds, ["witness_route"]);
        } else {
            assert_eq!(card.class, ReviewClass::GuardMissing);
            assert_eq!(kinds, ["guard", "witness_route"]);
            assert_eq!(candidates[0]["repair_id"], "add-get_unchecked-bounds-guard");
        }
    }
    Ok(())
}
