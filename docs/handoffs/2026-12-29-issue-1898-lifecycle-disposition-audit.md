# 2026-12-29 — issue #1898 lifecycle disposition audit (offline)

Scope: offline reconciliation between checked lifecycle-linked contracts and
recorded GitHub disposition snapshots. Does not query GitHub, schedule work, or
mutate `.allow` / issues / PRs.

## Commands

```bash
cargo run --locked -p xtask -- check-lifecycle-dispositions
cargo run --locked -p xtask -- audit-lifecycle-dispositions \
  --snapshot path/to/snapshot.toml \
  --contracts-root plans/lifecycle-contracts/contracts
```

`check-pr` and normal `cargo-allow` checks remain fully offline. The audit command
accepts fixture or operator-exported snapshot files only.

## Schemas

- `docs/schemas/lifecycle-linked-contract.schema.json`
- `docs/schemas/github-disposition-snapshot.schema.json`

## Claim boundary

The audit reports structural lifecycle drift between durable contracts and a
provided snapshot. It does not establish implementation correctness, merge
readiness, safety, or live GitHub truth without an intentionally supplied snapshot.