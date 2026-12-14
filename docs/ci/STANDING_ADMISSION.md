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
| Substantive independent review | review lanes that post exact-subject evidence; independence is enforced structurally (lane != author lane), not by identity count |
| Admission to expensive CI | automated evaluation of policy + review evidence in the `admission_policy` job |
| Exact-subject qualification | the verification infrastructure: head, base, merge ref, tree, and the gate's post-proof re-read |
| Merge eligibility | the single required check `Unsafe Review Rust Result` plus branch protection |
| Exceptional decisions | the coordinator: policy changes, `mode` flips, and adverse findings |

Independence is a property of the review **process and its evidence**, not of a
second GitHub account. Two identities can share the same blind spots; a
separated review pass that must name its lane, enumerate blocking findings, and
bind the exact head cannot silently reuse the author's conclusions.

## Review evidence

A review lane posts a GitHub review on the exact head whose body contains one
record:

```text
<!-- unsafe-review-review-evidence-v1: {"repository":"...","pr":2456,
"head":"<40-hex>","base":"<40-hex>","lane":"review/independent",
"author_lane":"build/591","blocking":0,"verdict":"approved-for-proof"} -->
```

The evaluator requires, in this order:

- the review commit id equals the live head;
- the review state is `APPROVED` or `COMMENTED` and the author is a user;
- the review was submitted at or after the head commit's committer date;
- the record binds this repository, PR, head, and base;
- `blocking == 0`;
- `lane != author_lane`;
- `verdict == "approved-for-proof"`;
- no later `CHANGES_REQUESTED` review exists.

The existing owner exact-subject record
(`<!-- unsafe-review-independent-review-v1: ... -->`, verdict
`approved-for-proof`) is accepted as evidence during the transition, so adopting
this mechanism does not require inventing a second review process first.

## Trust boundary

- The policy is read from the **base** commit. A pull request cannot loosen the
  rule that admits it, because the rule it is judged by is the one already on
  `main`.
- The `admission_policy` job never checks out candidate code and never runs
  candidate shell.
- The job is `continue-on-error: true` and every failure path emits
  `admitted=false`. It cannot break the required check, so a defect in the new
  path cannot brick merges.
- In `mode = "shadow"` the legacy native record remains the sole authority and
  the new path only reports. In `mode = "enforce"` either path admits.
- Fork pull requests are excluded from the standing path and remain
  advisory-only; they never reach trusted runners or org secrets.

## Residual risk, stated plainly

The gate's legacy program re-reads the PR body and review authority immediately
before and after product proof. Standing admission has no body record to
re-read, so the legacy refresh is skipped for that path and the standing
evaluation in the `admission_policy` job is the authority. The merge-ref SHA is
fixed for the whole run, so the subject cannot drift between evaluation and the
gate; evidence revoked mid-run is caught by the next run on the head, and branch
protection requires the check on the current head. This is a narrower guarantee
than the legacy double re-read, and it is the accepted cost of removing the
per-PR record.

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
