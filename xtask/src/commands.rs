use crate::command_args;
use std::path::PathBuf;

pub(crate) enum XtaskCommand {
    Help,
    CheckPr,
    CheckDocs,
    CheckPolicy,
    CheckDocArtifacts,
    CheckWorkSpecs,
    CheckSubagentBriefs,
    CheckSubagentResults,
    CheckDocsAutomation,
    CheckSpecStatus,
    CheckPublicSurfaces,
    CheckGoals,
    CheckPackageBoundary,
    CheckCiLanes,
    CiTest,
    CiTestValidate(PathBuf),
    CheckSupportTiers,
    CheckFixtures,
    CheckCalibration,
    CheckDogfood,
    CheckFuzz,
    CleanupAudit,
    CheckAdvisoryArtifacts(PathBuf),
    CheckFirstPrArtifacts(PathBuf),
    CheckManualCandidateExamples,
    CheckFirstHour,
    DogfoodUsefulness,
    SyncCalibrationSnapshot,
    SourceDivergence,
    BlessGoldens(Vec<String>),
    CorpusBackstop(Option<PathBuf>),
    CheckCorpusBackstopSchema(PathBuf),
    CorpusUsefulness(Option<PathBuf>),
    CheckCorpusUsefulnessSchema(PathBuf),
    CheckDetectorContracts,
    CheckSelfUnsafe,
    CheckStanceDecisions,
    CheckStanceCoverage,
    CheckSpecCoverage,
    CheckFixtureSurfaceParity,
    CheckSurfaceDeterminism,
    CheckRealPrCorpus,
    CheckCorpusPartitions,
    CheckSeamBatch,
    CheckReleaseTruth,
    CheckLifecycleDispositions,
    AuditLifecycleDispositions(Vec<String>),
    CheckEvidenceLossChallenges,
    CheckExternalPilots,
    ExternalPilotRollup,
    LspSmoke,
    LatencyBaseline(Vec<String>),
    CheckLocal(Vec<String>),
    CheckLocalRun(String),
    DogfoodExec(Vec<String>),
    WorkflowPinSync(Vec<String>),
}

impl XtaskCommand {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        match args.get(1).map(|arg| arg.as_str()) {
            None | Some("help") | Some("--help") => Ok(Self::Help),
            Some("check-pr") => parse_no_extra(args, "check-pr", Self::CheckPr),
            Some("check-docs") => parse_no_extra(args, "check-docs", Self::CheckDocs),
            Some("check-policy") => parse_no_extra(args, "check-policy", Self::CheckPolicy),
            Some("check-doc-artifacts") => {
                parse_no_extra(args, "check-doc-artifacts", Self::CheckDocArtifacts)
            }
            Some("check-work-specs") => {
                parse_no_extra(args, "check-work-specs", Self::CheckWorkSpecs)
            }
            Some("check-subagent-briefs") => {
                parse_no_extra(args, "check-subagent-briefs", Self::CheckSubagentBriefs)
            }
            Some("check-subagent-results") => {
                parse_no_extra(args, "check-subagent-results", Self::CheckSubagentResults)
            }
            Some("check-docs-automation") => {
                parse_no_extra(args, "check-docs-automation", Self::CheckDocsAutomation)
            }
            Some("check-spec-status") => {
                parse_no_extra(args, "check-spec-status", Self::CheckSpecStatus)
            }
            Some("check-public-surfaces") => {
                parse_no_extra(args, "check-public-surfaces", Self::CheckPublicSurfaces)
            }
            Some("check-goals") => parse_no_extra(args, "check-goals", Self::CheckGoals),
            Some("check-package-boundary") => {
                parse_no_extra(args, "check-package-boundary", Self::CheckPackageBoundary)
            }
            Some("check-ci-lanes") => parse_no_extra(args, "check-ci-lanes", Self::CheckCiLanes),
            Some("ci-test") => parse_no_extra(args, "ci-test", Self::CiTest),
            Some("ci-test-validate") => Ok(Self::CiTestValidate(
                command_args::require_subcommand_dir_arg(args, "ci-test-validate")?,
            )),
            Some("check-support-tiers") => {
                parse_no_extra(args, "check-support-tiers", Self::CheckSupportTiers)
            }
            Some("check-fixtures") => parse_no_extra(args, "check-fixtures", Self::CheckFixtures),
            Some("check-calibration") => {
                parse_no_extra(args, "check-calibration", Self::CheckCalibration)
            }
            Some("check-dogfood") => parse_no_extra(args, "check-dogfood", Self::CheckDogfood),
            Some("check-fuzz") => parse_no_extra(args, "check-fuzz", Self::CheckFuzz),
            Some("cleanup-audit") => parse_no_extra(args, "cleanup-audit", Self::CleanupAudit),
            Some("check-advisory-artifacts") => Ok(Self::CheckAdvisoryArtifacts(
                command_args::require_subcommand_dir_arg(args, "check-advisory-artifacts")?,
            )),
            Some("check-first-pr-artifacts") => Ok(Self::CheckFirstPrArtifacts(
                command_args::require_subcommand_dir_arg(args, "check-first-pr-artifacts")?,
            )),
            Some("check-manual-candidate-examples") => parse_no_extra(
                args,
                "check-manual-candidate-examples",
                Self::CheckManualCandidateExamples,
            ),
            Some("check-first-hour") => {
                parse_no_extra(args, "check-first-hour", Self::CheckFirstHour)
            }
            Some("dogfood-usefulness") => {
                parse_no_extra(args, "dogfood-usefulness", Self::DogfoodUsefulness)
            }
            Some("sync-calibration-snapshot") => parse_no_extra(
                args,
                "sync-calibration-snapshot",
                Self::SyncCalibrationSnapshot,
            ),
            Some("source-divergence") | Some("check-source-sync") => {
                parse_no_extra(args, "source-divergence", Self::SourceDivergence)
            }
            Some("bless-goldens") => {
                // Trailing args are optional fixture names — zero or more allowed.
                Ok(Self::BlessGoldens(args[2..].to_vec()))
            }
            Some("corpus-backstop") => Ok(Self::CorpusBackstop(parse_opt_out_path(args)?)),
            Some("check-corpus-backstop-schema") => Ok(Self::CheckCorpusBackstopSchema(
                command_args::require_subcommand_dir_arg(args, "check-corpus-backstop-schema")?,
            )),
            Some("corpus-usefulness") => Ok(Self::CorpusUsefulness(parse_opt_out_path_for(
                "corpus-usefulness",
                args,
            )?)),
            Some("check-corpus-usefulness-schema") => Ok(Self::CheckCorpusUsefulnessSchema(
                command_args::require_subcommand_dir_arg(args, "check-corpus-usefulness-schema")?,
            )),
            Some("check-detector-contracts") => parse_no_extra(
                args,
                "check-detector-contracts",
                Self::CheckDetectorContracts,
            ),
            Some("check-self-unsafe") => {
                parse_no_extra(args, "check-self-unsafe", Self::CheckSelfUnsafe)
            }
            Some("check-stance-decisions") => {
                parse_no_extra(args, "check-stance-decisions", Self::CheckStanceDecisions)
            }
            Some("check-stance-coverage") => {
                parse_no_extra(args, "check-stance-coverage", Self::CheckStanceCoverage)
            }
            Some("check-spec-coverage") => {
                parse_no_extra(args, "check-spec-coverage", Self::CheckSpecCoverage)
            }
            Some("check-fixture-surface-parity") => parse_no_extra(
                args,
                "check-fixture-surface-parity",
                Self::CheckFixtureSurfaceParity,
            ),
            Some("check-surface-determinism") => parse_no_extra(
                args,
                "check-surface-determinism",
                Self::CheckSurfaceDeterminism,
            ),
            Some("check-real-pr-corpus") => {
                parse_no_extra(args, "check-real-pr-corpus", Self::CheckRealPrCorpus)
            }
            Some("check-release-truth") => {
                parse_no_extra(args, "check-release-truth", Self::CheckReleaseTruth)
            }
            Some("check-lifecycle-dispositions") => parse_no_extra(
                args,
                "check-lifecycle-dispositions",
                Self::CheckLifecycleDispositions,
            ),
            Some("audit-lifecycle-dispositions") => {
                Ok(Self::AuditLifecycleDispositions(args.to_vec()))
            }
            Some("check-corpus-partitions") => {
                parse_no_extra(args, "check-corpus-partitions", Self::CheckCorpusPartitions)
            }
            Some("check-seam-batch") => {
                parse_no_extra(args, "check-seam-batch", Self::CheckSeamBatch)
            }
            Some("check-evidence-loss-challenges") => parse_no_extra(
                args,
                "check-evidence-loss-challenges",
                Self::CheckEvidenceLossChallenges,
            ),
            Some("check-external-pilots") => {
                parse_no_extra(args, "check-external-pilots", Self::CheckExternalPilots)
            }
            Some("external-pilot-rollup") => {
                parse_no_extra(args, "external-pilot-rollup", Self::ExternalPilotRollup)
            }
            Some("check-local") => {
                // Trailing flags are forwarded to the CheckLocal arg parser.
                Ok(Self::CheckLocal(args.to_vec()))
            }
            Some("check-local-run") => {
                command_args::require_max_args(args, "check-local-run", 3)?;
                let id = args
                    .get(2)
                    .cloned()
                    .ok_or_else(|| "check-local-run requires a check id".to_string())?;
                Ok(Self::CheckLocalRun(id))
            }
            Some("lsp-smoke") => parse_no_extra(args, "lsp-smoke", Self::LspSmoke),
            Some("latency-baseline") => {
                // All trailing args are forwarded to the LatencyBaseline arg parser.
                Ok(Self::LatencyBaseline(args.to_vec()))
            }
            Some("dogfood-exec") => {
                // All trailing args are forwarded to the DogfoodExec arg parser.
                Ok(Self::DogfoodExec(args.to_vec()))
            }
            Some("workflow-pin-sync") => {
                // All trailing args are forwarded to the WorkflowPinSync arg parser.
                Ok(Self::WorkflowPinSync(args.to_vec()))
            }
            Some(other) => Err(format!("unknown xtask command `{other}`")),
        }
    }
}

fn parse_no_extra<T>(args: &[String], name: &str, value: T) -> Result<T, String> {
    command_args::require_no_extra_args(args, name)?;
    Ok(value)
}

/// Parse an optional `--out <path>` argument from a subcommand's args slice.
/// Accepts: no extra args (returns None), or `--out <path>` (returns Some(path)).
fn parse_opt_out_path(args: &[String]) -> Result<Option<PathBuf>, String> {
    match args.get(2).map(|s| s.as_str()) {
        None => Ok(None),
        Some("--out") => {
            let path = args
                .get(3)
                .ok_or_else(|| "--out requires a path argument".to_string())?;
            command_args::require_max_args(args, "corpus-backstop", 4)?;
            Ok(Some(PathBuf::from(path)))
        }
        Some(other) => Err(format!(
            "`corpus-backstop` does not accept argument `{other}`; use --out <path>"
        )),
    }
}

/// Parse an optional `--out <path>` argument for a named subcommand.
fn parse_opt_out_path_for(subcommand: &str, args: &[String]) -> Result<Option<PathBuf>, String> {
    match args.get(2).map(|s| s.as_str()) {
        None => Ok(None),
        Some("--out") => {
            let path = args
                .get(3)
                .ok_or_else(|| "--out requires a path argument".to_string())?;
            command_args::require_max_args(args, subcommand, 4)?;
            Ok(Some(PathBuf::from(path)))
        }
        Some(other) => Err(format!(
            "`{subcommand}` does not accept argument `{other}`; use --out <path>"
        )),
    }
}
