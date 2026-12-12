//! Run the actual Actions verdict step against a synthetic, already-completed
//! gate. This must catch quoting bugs that string markers cannot detect.

use serde_json::{Value, json};
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
const COMMIT: &str = "abcdef0123456789abcdef0123456789abcdef01";
const RESULT: &str = "target/ci-core/core_exit-123-4";
const PREFIX: &str =
    "cargo fmt --all --check && cargo clippy --workspace --all-targets --locked -- -D warnings && ";
const SUFFIX: &str = r#"RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked && cargo run --locked -p xtask -- check-pr"#;

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn run(mode: &str, exit: &str, steps: &str, setup: &str) -> TestResult<Self> {
        let workflow = include_str!("../../../.github/workflows/ci.yml");
        let (_, step) = workflow
            .split_once("- name: Assert core gate verdict\n")
            .ok_or("missing verdict")?;
        let (_, script) = step
            .split_once("        run: |\n")
            .ok_or("missing script")?;
        let (script, _) = script
            .split_once("      - name: Upload bounded core-gate failure evidence")
            .ok_or("missing upload")?;
        let script = script
            .lines()
            .map(|line| line.strip_prefix("          ").unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n");

        let path = std::env::temp_dir().join(format!(
            "unsafe-review-verdict-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::create_dir(&path)?;
        let fixture = Self(path);
        let root = &fixture.0;
        let core = root.join("target/ci-core");
        fs::create_dir_all(&core)?;
        fs::create_dir(fixture.runner())?;
        fs::write(root.join(RESULT), format!("{exit}\n"))?;
        fs::write(core.join("core_mode"), mode)?;
        fs::write(core.join("core.log"), "PRIVATE LOG")?;
        fs::write(
            core.join("step-status.tsv"),
            format!("untrusted\t2\t101\n{steps}"),
        )?;
        fs::write(root.join("outputs"), "")?;

        let output = Command::new("bash")
            .args(["--noprofile", "--norc", "-eo", "pipefail", "-c"])
            .arg(format!("{setup}\n{script}"))
            .current_dir(root)
            .env_remove("BASH_ENV")
            .env("CORE_RUN_KEY", "123-4")
            .env("GITHUB_SHA", COMMIT)
            .env("RUNNER_TEMP", fixture.runner())
            .env("GITHUB_OUTPUT", root.join("outputs"))
            .env("GITHUB_STEP_SUMMARY", root.join("step-summary"))
            .output()?;
        assert_eq!(
            output.status.code(),
            Some(i32::from(exit != "0")),
            "{output:?}"
        );
        Ok(fixture)
    }

    fn runner(&self) -> PathBuf {
        self.0.join(r#"runner "quoted" \ path"#)
    }

    fn outputs(&self) -> TestResult<String> {
        Ok(fs::read_to_string(self.0.join("outputs"))?)
    }

    fn check_metadata(&self, command: &str, step: &str, code: u8) -> TestResult {
        let outputs = self.outputs()?;
        let (summary, metadata) = outputs
            .trim_end()
            .strip_prefix("summary_path=")
            .and_then(|s| s.split_once("\nmetadata_path="))
            .ok_or("incomplete output pair")?;
        let summary_path = PathBuf::from(summary);
        let directory = summary_path.parent().ok_or("missing staging directory")?;
        assert_eq!(
            directory.parent(),
            Some(
                self.runner()
                    .join("unsafe-review-core-evidence-123-4")
                    .as_path()
            )
        );
        assert_eq!(summary_path, directory.join("summary.md"));
        assert_eq!(PathBuf::from(metadata), directory.join("metadata.json"));
        let actual: Value = serde_json::from_slice(&fs::read(metadata)?)?;
        assert_eq!(
            actual,
            json!({
                "schema_version": "1.0", "commit": COMMIT, "command": command, "exit_code": code,
                "failed_step": step, "result_path": RESULT, "summary_path": summary
            })
        );
        let human = fs::read_to_string(summary)?;
        for (key, expected) in [
            ("command", command),
            ("failed step", step),
            ("exit code", &code.to_string()),
        ] {
            assert!(
                human
                    .lines()
                    .any(|line| line == format!("- {key}: `{expected}`"))
            );
        }
        assert!(!human.contains("PRIVATE LOG") && !human.contains("untrusted"));
        Ok(())
    }
}

#[test]
fn failure_commands_and_paths_round_trip() -> TestResult {
    let full = Fixture::run("with-tests", "2", "fmt\t1\t0\ntest\t2\t2\n", "")?;
    full.check_metadata(
        &format!("{PREFIX}cargo run --locked -p xtask -- ci-test && {SUFFIX}"),
        "test",
        2,
    )?;
    let docs = Fixture::run(
        "without-tests",
        "101",
        "test\t0\tskipped\ndoc\t2\t101\n",
        "",
    )?;
    docs.check_metadata(&format!("{PREFIX}{SUFFIX}"), "doc", 101)
}

#[test]
fn unrecognized_mode_and_step_cannot_supply_command_text() -> TestResult {
    Fixture::run("untrusted", "1", "", "")?.check_metadata(
        "deterministic core suite (launch mode unavailable)",
        "unknown",
        1,
    )
}

#[test]
fn successful_gates_do_not_stage_failure_evidence() -> TestResult {
    for mode in ["with-tests", "without-tests"] {
        let fixture = Fixture::run(mode, "0", "test\t0\tskipped\n", "")?;
        assert!(fixture.outputs()?.is_empty());
        assert!(fs::read_dir(fixture.runner())?.next().is_none());
    }
    Ok(())
}

#[test]
fn encoder_failure_withholds_both_paths_and_keeps_failed_verdict() -> TestResult {
    let fixture = Fixture::run("with-tests", "1", "fmt\t1\t1\n", "python3() { return 77; }")?;
    assert!(fixture.outputs()?.is_empty());
    assert!(fs::read_to_string(fixture.0.join("step-summary"))?.contains("Result: FAIL"));
    Ok(())
}

#[test]
fn malformed_verdict_cannot_pass_or_enter_the_summary() -> TestResult {
    for exit in ["00", "0\0", "0\n", "256", "1\nuntrusted", ""] {
        let fixture = Fixture::run("with-tests", exit, "", "")?;
        assert!(fixture.outputs()?.is_empty());
        assert!(!fixture.0.join("step-summary").exists());
    }
    Ok(())
}
