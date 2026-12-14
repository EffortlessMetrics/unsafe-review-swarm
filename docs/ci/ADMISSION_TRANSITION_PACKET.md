# Admission transition packet

Status: shadow implementation is reviewed and pushable (#2456). Enforcement is
not authorized. This packet is the single place where the remaining owner
decisions, the enforcement preconditions, and the rollback path live.

Design record: [`STANDING_ADMISSION.md`](STANDING_ADMISSION.md).

## What is live today

| Path | Authority | Changes at runtime? |
|---|---|---|
| Native (`admission` job) | Coordinator body record with exact-subject review | No — untouched, still the only admitting path |
| Standing (`admission_policy` job) | `policy/admission.toml` at the base commit + review evidence | No — `mode = "shadow"`, reports only, `continue-on-error`, always emits `admitted=false` unless enforced |

Because the standing job can only emit `true` in `mode = "enforce"`, merging
#2456 changes no workflow verdict. It is inert until the flip.

## Decisions requested

### D1 — Merge the release candidate #2455

One native admission. This also repairs a reproducible Windows `lsp-smoke`
failure that exists on `origin/main` today.

### D2 — Merge #2454 after #2455

Already admitted and green; `strict = false`, zero file overlap with #2455. No
new admission. Ordering keeps #2455's admission packet exact.

### D3 — Choose the reviewer trust model

| Option | What it establishes | Cost |
|---|---|---|
| **(a) base-defined producer + dedicated App identity, key in an environment-protected secret** *(recommended)* | Evidence produced by a workflow on `main`, signed by an identity the PR author cannot mint | One App, one environment with required reviewers, one workflow |
| (b) `allow_same_login_reviewer = true` | An auditable record plus process separation | One-line policy change; independence becomes attestation, not a property |

(a) is the only option where the implementation agent cannot manufacture its own
admission evidence. Nothing in the repo provides that today: `github-actions[bot]`
is mintable by any PR-edited workflow, and every existing reviewer lane is
`continue-on-error`.

### D4 — Release source

Two choices gate the release lane: the **successor version** (must exceed
`0.5.0`) and the **promotion scope** (which of the 55 swarm-only / 90 differing
crate files belong in a release). Everything else in that lane is reversible
repository work; the first authorization-gated action is a `crates-publish` dry
run dispatched from source `main`.

## Enforcement preconditions

All four must hold before `mode = "enforce"`. Each is a separate reviewed change.

1. **Base-defined evidence producer.** The evaluator is currently merge-ref code,
   so a branch with push rights can rewrite it. Evidence must come from a
   workflow whose definition lives on `main`, running base-built reviewer code
   against the PR diff, signed by a non-mintable identity.
2. **Integration/tree binding at the gate.** Standing admission binds `head` and
   `base`; the native path additionally binds `integration`, `tree`, and both
   merge parents. Close the gap at the gate, where `GITHUB_SHA` is the immutable
   merge commit: require `git rev-parse HEAD == GITHUB_SHA`,
   `HEAD^{tree} == tree`, and `HEAD`'s parents to be `[base, head]`.
3. **Post-proof revocation.** A `CHANGES_REQUESTED` submitted during the
   60-minute gate is currently not re-read; `strict = false` keeps an
   already-green check mergeable. Re-read the review list in the final step.
4. **Runner trust is a deliberate decision.** `allow_trusted_runners` defaults to
   `false`, so policy admission routes to `ubuntu-latest` overflow. Turning it on
   is a separate judgement about what a policy admission actually vouches for.

## Shadow observation

Before enabling enforcement, run in shadow and record, for at least ten routine
PRs: whether the standing evaluation would have admitted, and for every
disagreement the exact `::warning::` reason. The useful outcome is a set of real
negatives (missing evidence, stale evidence, adverse review) proving the checks
discriminate, not a set of greens.

## Negative cases (expected behaviour)

| Scenario | Expected |
|---|---|
| No admission at all | required check exits 78 |
| Shadow + perfectly valid evidence | `admitted=false`; native record still required |
| Enforce + no review evidence | refused, `admitted=false` |
| Enforce + evidence from the PR author | refused (same-login disabled) |
| Enforce + bot not named in `trusted_reviewers` | refused |
| Enforce + `blocking != 0` | refused |
| Enforce + evidence older than head commit | refused |
| Enforce + later `CHANGES_REQUESTED` | refused |
| `policy/admission.toml` absent at base | warning, `admitted=false`, native path unaffected |
| Standing job cancelled or timed out | empty output → gate falls back to native path |
| Standing job itself throws | wrapper emits `admitted=false` |

## Rollback

| Failure | Recovery |
|---|---|
| Standing path misbehaves in enforce | one-line PR back to `mode = "shadow"`; native path resumes as sole authority |
| Standing job broken | it is `continue-on-error` and emits `false`; merges continue through the native path |
| Gate broken by a bad `ci.yml` (cannot merge its own fix) | branch protection has `enforce_admins: false`, so the owner merges the revert as admin without the check. Record the last-known-good `ci.yml` SHA before any workflow change |
| Reviewer identity compromised | remove the login from `trusted_reviewers` / the App from the environment; evidence stops being accepted immediately |

## Claim boundary

Records a transition plan. Proves no analysis correct and makes no safety,
UB-free, Miri-clean, site-execution, or calibrated-accuracy claim. Shadow mode is
not evidence that the enforced path works.
