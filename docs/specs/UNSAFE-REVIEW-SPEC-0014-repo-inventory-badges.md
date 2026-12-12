# UNSAFE-REVIEW-SPEC-0014: Repo inventory and badges

Status: accepted
Owner: core/spec
Created: 2026-05-17
Linked proposal: ../proposals/UNSAFE-REVIEW-PROP-0001-product-contract.md
Linked plan: ../../plans/0.1.0/implementation-plan.md

## Problem

`unsafe-review` needs a precise, checkable behavior contract for repo inventory and badges.

## Behavior

Repo mode is a static posture snapshot projected from `ReviewCard`s. It reports
repo-scope summary counts, card JSON, Markdown posture reports, advisory policy,
and the static-review trust boundary.

Repo mode supports bounded file selection before analysis. `--include` and
`--exclude` are repeatable glob filters over root-relative Rust paths. Empty
include filters mean all discovered Rust files are eligible before excludes.
Repo discovery respects gitignore files by default, supports an explicit
opt-out for ignored Rust files, and skips common non-review trees by default:
`.git`, `.github`, `.unsafe-review*`, `target`, `node_modules`, `vendor`,
`build`, `dist`, and any directory named `generated`.

`--list-files` is a dry run over the same discovery and filtering pipeline. It
prints the selected root-relative Rust files and exits without creating
ReviewCards or running witness tools. `--max-files` truncates the selected
file list after deterministic ordering and applies to both dry-run listing and
repo analysis input.

`--list-files` supports human, JSON, and Markdown output. Its machine-readable
artifact uses `schema_version = repo-file-list/v1`, records the selected files,
the replayable scan scope, and summary booleans showing that analysis,
ReviewCard creation, and witness execution did not run. ReviewCard-derived
formats such as SARIF, comment-plan, LSP, and witness-plan are not valid
`--list-files` outputs.

`--timeout-seconds` bounds repo analysis wall time cooperatively. The command
checks the timeout at repo status event boundaries during discovery and
scanning. It does not interrupt a single file mid-scan, and it does not execute
witnesses or prove that scanned files are safe.

When repo analysis writes a report through `--out`, it renders to
`<out>.partial` and renames that file to `<out>` only after a successful render.
It also updates a `<out>.status.json` sidecar while discovery and scanning run.
The sidecar is operational scan status, not a second ReviewCard truth. It
records `schema_version`, `phase`, `scan_scope`, `elapsed_ms`,
`files_discovered`, `files_scanned`, `files_remaining`, `cards_found`,
`last_path`, `completed`, `error`, `signal`, `partial_path`, and `operator`.
The `operator` block records state, whether a partial report is available, the
partial-report limitation, a next action, and the claim boundary. Partial
reports are completed-file snapshots only; they are not complete repo posture,
witness execution, proof, UB-free status, Miri-clean status, site-execution
proof, or policy gating. `scan_scope` records the root, include/exclude
filters, gitignore/default-ignore posture, and `--max-files` value so an
interrupted large-repo scan can be replayed from the sidecar. `--progress`
prints stderr heartbeats from the same status stream, including
`files_remaining`. On normal analysis, write, or rename errors, the command
marks status incomplete. A `--timeout-seconds` expiration is a normal incomplete
scan with `phase = failed`, an explicit timeout `error`, and `signal = null`.
If a file completed and a snapshot can be written, the command records
`<out>.partial` in `partial_path`. A null `partial_path` means this run has no
available snapshot, even if another run left a file there. A Unix SIGTERM or
SIGINT during scanning sets `phase = terminated`, records the signal, and uses
the same snapshot rule. Only successful promotion to `<out>` permits the
sidecar to advertise a final report.

Repo JSON uses this top-level contract:

```text
schema_version
tool
scope = repo
mode = repo
policy = advisory
trust_boundary
root
summary
cards
```

The optional `summary.scan_limitations` object describes scope. `filtered`
records explicit include/exclude patterns, `omitted_files` counts files
excluded by a binding file limit, `parse_error_files` counts scanned files
with parser errors, and `incomplete` identifies a checkpoint.
`unverified_baseline_files` counts unverifiable baseline sources and ambiguous
legacy file markers. Its default is zero and writers omit it at zero. Writers
omit the entire object when all flags are false and all counts are zero. Any of these
limitations prevents missing cards from establishing repository-wide
resolution. The gate manifest and promoted status sidecar carry the same
object at the top level.

The `summary` object must include:

```text
rust_files
changed_files
changed_rust_files
changed_non_rust_files
unsafe_sites
cards
open_actionable_gaps
contract_missing
guard_missing
guarded_unwitnessed
unsafe_unreached
requires_loom
miri_unsupported
static_unknown
scan_capped
```

`unsafe_sites` is the count of unsafe seams discovered by the scanner before
any `max_cards` cap is applied.  On uncapped runs `unsafe_sites == cards`; on
capped runs `unsafe_sites >= cards` because spread-selection reduces the card
output but not the raw site count.  This field is advisory and heuristic — it
does not prove memory safety, UB-freedom, Miri-clean status, or site-execution.

`scan_capped` is `true` when the `max_cards` cap actually dropped cards from
the emitted set, and `card_cap` (present only when `scan_capped` is `true`)
carries the cap that bound the run.  These fields mirror the SPEC-0035 status
vocabulary (`stop_reason: "max_cards"` + `cap: N`) onto the summary object so a
consumer holding only the report can tell a truncated scan from a complete one.

`scan_capped` is **projected from the pipeline's cap decision, never
re-derived** by a consumer.  `cards == max_cards` is not equivalent: a run that
found exactly `max_cards` cards dropped nothing and is complete, so re-deriving
the flag would report a false truncation (registry FM8, project-vs-re-derive).

While `scan_capped` is `true` every count in `summary` — including
`open_actionable_gaps` and the SPEC-0030 movement counters — is understated.
Any surface that renders those counts must render the cap disclosure with them,
so a bounded run cannot be read as a complete review that found fewer gaps.
The disclosure reports coverage of the emitted card set only; neither a capped
nor a complete scan is a memory-safety, UB-free, Miri-clean, site-execution, or
calibrated precision/recall claim.

For diff-backed runs, `changed_files` and `changed_non_rust_files` summarize
the input diff breadth so mixed-language PRs can show non-Rust scale without
creating non-Rust ReviewCards or changing the Rust scan candidates.

The `cards` array must reuse the canonical `ReviewCard` JSON shape. Repo JSON
must not reclassify cards, invent a separate evidence model, or summarize raw
unsafe usage as safety posture.

Badge JSON is a small serde-backed open-gap summary for Shields-compatible
consumers. Public endpoint JSON must keep `schemaVersion = 1` for Shields and
must not include internal repo-contract fields:

- `unsafe-review.json` reports the numeric open-gap count as `<n>`
- `unsafe-review-plus.json` reports the numeric evidence-quality count as
  `<contract_missing + guard_missing + guarded_unwitnessed>`

Internal contract metadata such as `contract_version`, `kind`, `scope`,
`basis`, `status`, and `counts` may be emitted only to separate contract
artifacts, never at the public Shields endpoint URLs.

Badges count unresolved review evidence. They never claim the repository is
safe, UB-free, Miri-clean, or policy-compliant.

Outcome comparison reads two saved `unsafe-review --format json` snapshots and
reports card identity deltas:

- `new`
- `resolved`
- `improved`
- `regressed`
- `unchanged`

Outcome comparison must compare existing card identity, class actionability,
missing-evidence counts, and saved witness receipt strength from the supplied
snapshots. It must not rerun analysis, run witnesses, post policy decisions, or
claim repository safety.

Outcome comparison also includes a compact `reviewer_delta` front panel derived
from the same grouped card outcomes. It reports new/resolved/improved/regressed
counts, receipt-strength movement, capped movement reasons, and top remaining
gaps from the after snapshot. It does not introduce another classification
path.

Baseline-known items, suppressions, and no-new-debt policy promotion remain
separate policy surfaces and are not part of badge proof.

## Projection contract

Repo posture and badges are ReviewCard projections. They summarize unresolved
unsafe-review evidence gaps; they do not count raw unsafe usage as repository
posture and do not certify repository safety.

Badge meanings are fixed:

- `unsafe-review`: open unsafe-review gap count
- `unsafe-review+`: missing-or-weak evidence findings from contract-missing,
  guard-missing, and guarded-unwitnessed evidence quality signals

Badges must never imply that the repo is sound, memory-safe, UB-free,
Miri-clean, verified, all clear, policy-ready, or that any unsafe site executed.
If a badge endpoint cannot be generated or verified, the public badge row must
be withheld or marked planned rather than inferred from another surface.
Repository checks must reject checked-in endpoint JSON that no longer matches
the current `unsafe-review badges` repo projection.

## Non-goals

- no soundness claim
- no hidden blocking unless policy mode explicitly enables it
- no duplicate truth outside this spec and linked policy files
- no safety badge
- no baseline, suppression, or no-new-debt policy in the badge JSON
- no outcome comparison without saved snapshot inputs

## Required evidence

- fixture-backed examples for positive and negative cases
- JSON output contract coverage
- CLI e2e coverage for repo JSON and badge JSON
- CLI e2e coverage for repo file-selection dry runs
- CLI e2e coverage for repo status sidecars, progress heartbeats, and timeout
  snapshots
- CLI e2e coverage for outcome comparison JSON/Markdown
- policy documentation when behavior is configurable

## Acceptance examples

- Repo JSON for a fixture reports `scope = repo`, advisory policy, open-gap
  counts, cards, and the trust boundary.
- Repo file-list dry runs honor include/exclude filters, gitignore defaults,
  large-repo default skips, and max-file truncation without analyzing files.
- Repo `--out` writes `<out>.status.json` with complete status after
  report promotion, promotes `<out>.partial` to `<out>` only after successful
  rendering, marks status incomplete on normal analysis/output errors, records
  a retained partial path when a completed-file snapshot exists, records
  `phase = failed` plus a timeout error on `--timeout-seconds` expiration,
  records `phase = terminated` plus `signal = SIGTERM` on Unix SIGTERM, keeps
  a completed-file partial report snapshot when one exists, and `--progress`
  prints a final completion heartbeat.
- Repo Markdown for a fixture reports repo posture, summary counts, top card
  classes, operation families, witness routes, cards with direct `path:line`
  source locations, concrete operation expressions and next actions, and the
  trust boundary.
- Repo Markdown for a declaration-heavy fixture additionally reports the
  bounded declaration-summary grouping (SPEC-0011 §3.2, issue #1895) when at
  least one `unsafe_declaration` ReviewCard is present, and omits the section
  entirely otherwise.
- Repo Markdown for a `target_feature`-repetition-heavy fixture additionally
  reports the bounded target-feature-summary grouping (SPEC-0011 §3.2, issue
  #1894) when at least one `target_feature` ReviewCard is present, and omits
  the section entirely otherwise. Badge counts keep reading raw card counts,
  never group counts.
- Badge JSON for a fixture reports open unsafe-review gaps rather than raw
  unsafe count or safe/unsafe status.
- The `unsafe-review+` badge message equals the evidence-quality component sum:
  `evidence_quality_contract_missing + evidence_quality_guard_missing +
  evidence_quality_guarded_unwitnessed`.
- Outcome comparison between a no-card snapshot and a one-card snapshot reports
  one `new` card and preserves the static-review trust boundary.
- Outcome JSON includes `schema_version`, deterministic `before_id` and
  `after_id` snapshot fingerprints, grouped `cards.new`, `cards.resolved`,
  `cards.improved`, `cards.regressed`, and `cards.unchanged` arrays, explicit
  limitations, and the trust boundary.
- Outcome JSON includes `reviewer_delta` with compact reviewer counts,
  receipt movement, capped movement reasons, and top remaining gaps projected
  from the same outcome cards.
- Each outcome card includes a reason that explains the snapshot movement, such
  as a class change, missing-evidence count change, witness receipt strength
  movement, proof-path route movement, new card, or resolved card.
- Outcome card states include saved ReviewCard operation expression, operation
  family, proof path, and next action when present in the input snapshots.
  Proof-path route movement may affect saved-snapshot outcome classification,
  but remains reviewability posture only.
- If evidence is not knowable statically, repo output and badges count the
  card state instead of overclaiming.

## CI proof

```bash
cargo xtask check-pr
cargo test --workspace
cargo test -p unsafe-review --test e2e repo_inventory_and_badges_count_open_gaps_without_safety_claim
cargo test -p unsafe-review --test e2e outcome_compares_existing_json_snapshots_without_safety_claim
```

## Promotion rule

Move from experimental to usable alpha only after fixture, golden, and dogfood receipts exist.
