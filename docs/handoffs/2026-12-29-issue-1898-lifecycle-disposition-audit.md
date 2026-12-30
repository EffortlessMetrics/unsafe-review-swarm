# 2026-12-29 — issue #1898 lifecycle disposition audit (offline)

Scope: offline reconciliation between checked issue-linked work specs
(`plans/work-specs/*.toml`, validated by `issue-work-spec.schema.json`) and
recorded GitHub disposition snapshots. Released closeouts under
`plans/release-cutline/UNSAFE-REVIEW-CLOSEOUT-*.toml` may supply
`delivery.closeout` for a matching issue only (they do not create orphan
artifacts or override delivery classification). Does not query GitHub, schedule
work, or mutate `.allow` / issues / PRs. Not wired into `check-pr` or
`check-policy`.

Lifecycle classes are **Active** vs **Delivered** only (both `delivery.pr` and
`delivery.closeout` present, including closeout filled from a released closeout
record). **Deferred** and **superseded** are not expressible in the work-spec
delivery model today; report that gap rather than inferring from prose.

Work specs that fail `validate_work_spec` are not skipped: each becomes a
`work_spec_schema_nonconforming` discrepancy with a `proposed_repair` hint, while
conforming specs continue through snapshot comparison.

## Commands

```bash
cargo run --locked -p xtask -- check-lifecycle-dispositions
cargo run --locked -p xtask -- audit-lifecycle-dispositions \
  --snapshot path/to/snapshot.toml \
  --work-spec-root plans/work-specs \
  --format human
```

Fixture regression lives under `plans/work-specs/fixtures/lifecycle-audit/`.

## Schemas

- `docs/schemas/github-disposition-snapshot.schema.json`
- `docs/schemas/issue-work-spec.schema.json` (work spec inputs)

## Claim boundary

The audit reports structural lifecycle drift between durable work specs (with
optional released-closeout enrichment) and a provided snapshot, including
`proposed_repair` hints (report-only). It does not establish implementation
correctness, merge readiness, safety, or live GitHub truth without an
intentionally supplied snapshot.
