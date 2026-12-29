# 2026-12-29 — issue #1898 lifecycle disposition audit (offline)

Scope: offline reconciliation between checked issue-linked work specs
(`plans/work-specs/*.toml`, validated by `issue-work-spec.schema.json`) and
recorded GitHub disposition snapshots. Optional merge of `released` closeouts from
`plans/release-cutline/UNSAFE-REVIEW-CLOSEOUT-*.toml` when auditing the full
work-spec tree. Does not query GitHub, schedule work, or mutate `.allow` / issues
/ PRs. Not wired into `check-pr` or `check-policy`.

## Commands

```bash
cargo run --locked -p xtask -- check-lifecycle-dispositions
cargo run --locked -p xtask -- audit-lifecycle-dispositions \
  --snapshot path/to/snapshot.toml \
  --work-spec-root plans/work-specs \
  --format human
```

`--contracts-root` is an alias for `--work-spec-root`. Fixture regression lives
under `plans/work-specs/fixtures/lifecycle-audit/`.

## Schemas

- `docs/schemas/github-disposition-snapshot.schema.json`
- `docs/schemas/issue-work-spec.schema.json` (work spec inputs)

## Claim boundary

The audit reports structural lifecycle drift between durable work specs (and
optional closeouts) and a provided snapshot, including `proposed_repair` hints
(report-only). It does not establish implementation correctness, merge
readiness, safety, or live GitHub truth without an intentionally supplied snapshot.