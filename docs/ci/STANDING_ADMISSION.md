# Standing admission: policy-driven admission to expensive proof

Status: transition design record (Dec 2026). Parent authority is
[`LANE-PROOF-AND-ADMISSION.md`](../contributing/LANE-PROOF-AND-ADMISSION.md)
and [`REVIEW_OWNER_BOOTSTRAP.md`](REVIEW_OWNER_BOOTSTRAP.md).

## Why this exists

The native admission mechanism was introduced in October 2026 as a stand-in for
a merge queue: it binds one reviewed pull-request subject to one expensive proof
run, using a coordinator-authored record in the PR body. That was the right
answer to its original problem, and the history is recorded in
[`REVIEW_OWNER_BOOTSTRAP.md`](REVIEW_OWNER_BOOTSTRAP.md).

It has two costs that were not visible when it was designed:

1. **It is per-PR human assembly.** The coordinator must copy the integration
   and tree SHAs out of live state, invent a nonce, hand-write a UTC timestamp,
   and edit the PR body inside a 60-second window, for every routine pull
   request. The same authority checks are then re-derived from the API by the
   workflow itself.
2. **It conflates five separate controls.** Authorization to operate,
   substantive independent review, admission to expensive CI, exact-subject
   qualification, and merge eligibility are different decisions. Binding all of
   them to one human signature per PR makes the routine path expensive without
   making any single control stronger.

## The five controls, separated

| Control | Where it lives now |
|---|---|
| Authorization to operate | `policy/admission.toml` at the **base** commit: a standing, versioned rule the owner reviews once |
| Substantive independent review | review lanes that post exact-subject evidence, plus GitHub-side reviewer standing |
| Admission to expensive CI | automated evaluation of policy + review evidence in the `admission_policy` job |
| Exact-subject qualification | `head` and `base` in the record plus the gate running on the merge ref; the **native** path additionally binds `integration` and `tree` |
| Merge eligibility | the single required check `Unsafe Review Rust Result` plus branch protection |
| Exceptional decisions | the coordinator: policy changes, `mode` flips, and adverse findings |

Independence is a property of the review **process and its evidence**, not
merely of a second GitHub account — two identities can share the same blind
spots. But a record is text the poster writes, so evidence alone cannot
establish standing; the evaluator checks GitHub-side facts too (see Reviewer
standing). A separated review pass that must name its lane, enumerate blocking
findings, and bind the exact head cannot silently reuse the author's
conclusions.

## Review evidence

A review lane posts a GitHub review on the exact head whose body contains one
record:

```text
<!-- unsafe-review-review-evidence-v1: {"repository":"...","pr":2456,
"head":"<40-hex>","base":"<40-hex>","lane":"review/independent",
"author_lane":"build/591","blocking":0,"verdict":"approved-for-proof"} -->
```

The evaluator requires, in this order. Rules named conditional are policy
switches; the defaults are shown.

- the review commit id equals the live head;
- the review state is `APPROVED` or `COMMENTED`;
- the reviewer's identity kind is allowed (`trusted_reviewer_types`, default
  `["User"]`), and, by kind: a user must carry an `OWNER`/`MEMBER`/`COLLABORATOR`
  association, while a bot must appear in `trusted_reviewers`;
- the reviewer is not the pull request's own author, unless
  `allow_same_login_reviewer` is explicitly enabled;
- the reviewer login is in `trusted_reviewers` when that list is non-empty;
- the review was submitted at or after the head commit's committer date;
- the record binds this repository, PR, head, and base;
- `blocking == 0` (type-strict integer);
- `lane != author_lane`;
- `verdict == "approved-for-proof"`;
- no `CHANGES_REQUESTED` review submitted later (ordered by submission time).

The existing exact-subject record
(`<!-- unsafe-review-independent-review-v1: ... -->`, verdict
`approved-for-proof`) is accepted as evidence during the transition, but it goes
through the same reviewer standing checks. With a single human identity and
`allow_same_login_reviewer = false`, that record is therefore *refused* as
standing evidence: the transition's first step leaves the native path exactly as
it is, and the standing path stays a report until the reviewer-standing question
is answered.

## Trust boundary

- The policy **data** is read from the **base** commit, so a pull request
  cannot loosen the rule that admits it. This is a statement about the policy
  file only: the evaluator program itself is the workflow on the merge ref, so a
  pull request that rewrites `ci.yml` is bounded by review of that rewrite, not
  by this mechanism.
- The `admission_policy` job never checks out candidate code and never runs
  candidate shell. The program itself, though, is the workflow on the merge
  ref: a branch with push rights can rewrite `ci.yml`. This path is therefore
  not the only thing between a candidate and trusted execution, which is why
  runner trust is a separate policy bit (see Runner trust).
- The job is `continue-on-error: true` and every failure path emits
  `admitted=false`. It cannot break the required check, so a defect in the new
  path cannot brick merges. The price is that its own check is green even when
  it refuses, so it must never be registered as a required check.
- In `mode = "shadow"` the legacy native record remains the sole authority and
  the new path only reports. In `mode = "enforce"` either path admits.
- Fork pull requests are excluded from the standing path and remain
  advisory-only; they never reach trusted runners or org secrets.

## Reviewer standing

A record is text the poster writes, so the record cannot establish its own
independence. The evaluator therefore also checks GitHub-side standing that the
poster cannot forge: a user-account review must carry an `OWNER`, `MEMBER` or
`COLLABORATOR` association, a bot review must be named in `trusted_reviewers`,
the login must be in `trusted_reviewers` when that list is non-empty, and —
unless `allow_same_login_reviewer` is explicitly enabled — the reviewer must not
be the pull request's own author.

This repository currently has one human identity. With the default
`allow_same_login_reviewer = false`, the **standing path** admits nothing while
the sole human authors every pull request, until a trusted second reviewer exists
or the owner deliberately flips that flag and accepts that author and reviewer
share one credential set. A pull request authored by someone else and reviewed by
the maintainer does admit. The native path is unaffected and still admits by
deliberate body edit, so "nothing admits" would be wrong: what the default
blocks is *automatic* admission of the maintainer's own work.

A second reviewer can be a second maintainer or a review bot. A bot is not
usable by default: GitHub App reviews arrive as `type: "Bot"` with
`author_association: "NONE"`, so it must be enabled with
`trusted_reviewer_types = ["User", "Bot"]` **and** named in `trusted_reviewers`.
That combination is the mechanical form of independence — the reviewer identity
is not the author identity and cannot be the author's own credential.

## Runner trust

Authorization to run proof and authorization to run it on trusted self-hosted
capacity are different properties, and the second is gated separately:
`allow_trusted_runners` (default `false`). With policy admission but without
that bit, the router forces `ubuntu-latest` overflow — still full proof, just not
on the owned fleet. The reason is the boundary above: the evaluator is
merge-ref code, so a policy admission cannot by itself vouch for the candidate
that produced the workflow. Granting runner trust is a deliberate, separate
decision.

## Residual risk, stated plainly

The legacy gate re-reads the PR body and review authority immediately before and
after product proof. Standing admission has no body record to re-read, so the
legacy refresh is skipped for that path and the `admission_policy` evaluation is
the authority.
Two limits follow, and neither should be softened:

1. The merge-ref SHA is fixed for the whole run, so the **subject** cannot drift
   between evaluation and the gate. But the standing path binds `head` and
   `base`, not the merge commit, its parents, or its tree; the legacy path's
   `integration`/`tree` binding is stronger. The gate does run on the merge ref,
   so the result still attaches to that integration, but the record does not
   name it.
2. Review submission is not one of the workflow's `pull_request` trigger types,
   so a `CHANGES_REQUESTED` submitted *during* the gate window does not start a
   new run. Branch protection is `strict = false`, so an already-green check on
   that head stays mergeable until the next push. Enforce mode therefore assumes
   either a short gate, `strict = true` protection, or a review-triggered
   re-admission step.

Everything else the gate asserts — one required check, exact head, no later
adverse review *at evaluation time*, fork exclusion — remains in force.

## Transition

1. **This change (shadow).** Adds `policy/admission.toml` with
   `mode = "shadow"`, the evaluator job, and the gate wiring. The legacy record
   still admits. Nothing about routine work changes yet.
2. **Flip to enforce.** A one-line policy change to `mode = "enforce"`, reviewed
   on its own. From then on a routine PR with valid lane evidence is admitted
   automatically.
3. **Legacy retirement (optional).** Once the enforced path has carried several
   real PRs, the owner record may be demoted to an override for exceptional
   cases, or retired.

Each step is a separate reviewed PR. Steps 1 and 2 each consume one legacy
admission under the current mechanism; that is the entire one-time
authorization this transition requires.

## Claim boundary

This record describes an admission mechanism. It proves no analysis correct and
makes no safety, UB-free, Miri-clean, site-execution, or calibrated-accuracy
claim. Shadow mode is not evidence that the enforced path works.
