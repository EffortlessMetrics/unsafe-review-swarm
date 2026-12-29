# Lifecycle-linked contracts

Place checked lifecycle-linked contract TOML files here. Each file follows
`docs/schemas/lifecycle-linked-contract.schema.json`.

Run an offline disposition audit against a recorded snapshot:

```bash
cargo run --locked -p xtask -- audit-lifecycle-dispositions \
  --snapshot path/to/snapshot.toml \
  --contracts-root plans/lifecycle-contracts/contracts
```

Regression fixtures live under `plans/lifecycle-contracts/fixtures/audit/`.