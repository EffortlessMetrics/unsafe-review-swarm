# UNSAFE-REVIEW-SPEC-0018: Live LSP server

Status: accepted, partial-runtime
Owner: editor/lsp
Created: 2026-05-20
Linked proposal: ../proposals/UNSAFE-REVIEW-PROP-0001-product-contract.md
Linked ADRs:
- ../adr/UNSAFE-REVIEW-ADR-0002-review-card-is-canonical.md
- ../adr/UNSAFE-REVIEW-ADR-0005-advisory-first-policy.md
- ../adr/UNSAFE-REVIEW-ADR-0006-live-lsp-server-is-read-only.md
Linked specs:
- UNSAFE-REVIEW-SPEC-0002-review-card-schema.md
- UNSAFE-REVIEW-SPEC-0003-input-scope-and-diff-model.md
- UNSAFE-REVIEW-SPEC-0012-lsp-editor-projection.md
- UNSAFE-REVIEW-SPEC-0013-agent-packets.md
Support-tier impact: yes
Policy impact: none initially
Linked plan:
- ../../plans/lsp-server/implementation-plan.md

## Problem

`unsafe-review` already emits a saved LSP/editor projection with diagnostics, hovers, status, and command-style action data. That projection is useful for adapters, but it is not a live LSP server. The repo needs a precise, enforceable contract for adding `unsafe-review lsp` with `tower-lsp-server` without weakening the existing trust boundary.

The live server must make ReviewCards visible at coding time while preserving the product posture:

```text
static unsafe-contract review evidence
not memory-safety proof
not UB-free status
not Miri-clean status
not witness execution
not policy authority
not source editing
```

## Decision boundary

The live LSP server is a **projection surface**, not a new analyzer.

It may:

- run unsafe-review-core analysis
- publish diagnostics derived from ReviewCards
- show ReviewCard hovers
- return command-only code actions
- return bounded packet / witness command payloads
- log advisory status
- refresh on save or explicit command

It must not:

- create analyzer truth outside ReviewCards
- edit source
- generate patches
- insert SAFETY comments
- run Miri, sanitizers, Loom, Shuttle, Kani, Crux, fuzzing, or mutation tests
- create witness receipts
- import witness receipts unless explicitly routed through existing receipt surfaces
- post PR comments
- decide policy
- enable blocking behavior by default
- claim a test executed an unsafe site without receipt evidence
- treat no diagnostics as proof of safety

## Implementation owner

The first live server belongs in `unsafe-review-cli`.

Rationale:

```text
unsafe-review          = install façade / product handle
unsafe-review-cli      = command parser, runtime adapter, LSP stdio server
unsafe-review-core     = analysis engine and canonical ReviewCard facts
```

`unsafe-review-core` remains free of `tower-lsp-server` and Tokio runtime obligations. `unsafe-review-cli` can depend on `tower-lsp-server` and Tokio because it owns runtime behavior.

## Dependency rail

Use:

```toml
tower-lsp-server = "0.23.0"
tokio = { version = "1", features = ["rt-multi-thread", "io-std", "io-util", "sync", "time"] }
```

The first implementation should use the default Tokio-backed mode. Do not add a runtime-agnostic feature path until a real downstream need exists.

## CLI contract

Add:

```bash
unsafe-review lsp
```

Initial CLI behavior:

- starts a stdio LSP server
- never prints non-LSP stdout
- logs through LSP `client/logMessage`
- exits 0 after normal shutdown
- exits 2 for startup/runtime setup errors before serving

`stderr` may contain pre-LSP startup errors only. After serving begins, diagnostics/status go through LSP.

## LSP capability contract

`initialize` must return:

- `textDocumentSync = FULL`
- `hoverProvider = true`
- `codeActionProvider = true`
- `executeCommandProvider.commands` includes:
  - `unsafe-review.refresh`
  - `unsafe-review.collectAgentPacket`
  - `unsafe-review.explainWitnessRoute`
  - `unsafe-review.collectWitnessCommand`
  - `unsafe-review.openRelatedTest`

Forbidden first-slice capabilities include completion, rename, formatting, documentSymbol, semanticTokens, inlayHint, codeLens, and workspace edits.

## Root resolution

The server resolves root in this order:

1. first workspace folder URI
2. rootUri
3. current working directory

If root cannot be converted to a local path, use current working directory, log a warning, and do not fail initialization.

## Configuration contract

Initialization options may include:

```json
{
  "unsafeReview": {
    "mode": "repo",
    "base": "origin/main",
    "maxCards": 100,
    "refreshOnInitialize": true,
    "refreshOnOpen": false,
    "refreshOnSave": true
  }
}
```

Defaults:

- `mode = repo`
- `base = null`
- `maxCards = null`
- `refreshOnInitialize = true`
- `refreshOnOpen = false`
- `refreshOnSave = true`
- `policy = advisory`, always

Invalid configuration must log warning, fall back to defaults, and must not enable blocking or no-new-debt policy.
Each invalid field is logged and defaulted on its own once the client is
initialized. Log the field name and expected type or choices. Omit the raw
value. An omitted or `null` field is not invalid.

With `refreshOnInitialize = false` the server publishes no diagnostics until a
later refresh, such as a save or `unsafe-review.refresh`.

`mode = diff` needs a non-blank `base`. Without one there is nothing to
compare, so each refresh logs a warning and fails visibly. It must not run with
an empty diff, which would look like a review that found nothing, and it must
not substitute a repo scan.

## Refresh and safety rails

- Saved-files server only in v1.
- A restored `didOpen` buffer may already differ from disk. Compare only local
  Rust source files within the workspace, treating LF and CRLF alike. If the
  text cannot be verified, withhold that document's saved diagnostics and
  commands until a save or discard. Leave other saved tabs available.
- `didChange` must not analyze unsaved buffer content by default.
- `didClose` of a document with no unsaved changes changes no analyzed input. It
  must not clear diagnostics or discard a refresh in flight. Closing a document
  with unsaved changes discards them, so the server refreshes from the saved
  files, regardless of `refreshOnSave`. A refresh must withhold diagnostics
  for a document that had unsaved edits at any point during the scan.
  A buffer opened and saved entirely during a scan cannot make the earlier
  disk contents current. With refresh on save disabled, a later refresh restores the result.
  An intervening edit invalidates any diagnostic batches the server has yet
  to queue from the superseded scan.
- Client `file:` document URIs are canonicalized before they are matched, so
  differences in drive-letter case or percent-encoding do not hide versions,
  hovers, or card actions. Path case is otherwise compared exactly. Nonempty
  authorities, query strings and fragments retain distinct document keys.
- Single in-flight refresh guard.
- `git diff` failures must be logged and must not silently become a clean repo scan.
- Analysis and `spawn_blocking` failures must be logged.
- Refresh failures must not imply clean/safe state.
- Refresh failures clear stale diagnostics or mark status stale.
- A configured `maxCards` cap may publish selected diagnostics, but the live
  server must log the canonical partial-scan notice and identify those
  diagnostics as partial rather than presenting a complete inventory.
- Concurrent refresh requests must coalesce while one scan is in flight; at
  most one pending follow-up scan may run, and stale generations must not
  overwrite the newer result.
- Stale generations must not publish diagnostics.
- Refresh publishing must not hold state locks across `.await`.
- `AnalyzeOutput`/`ReviewCard` remain canonical facts.

## Diagnostics / hover / actions

- One `ReviewCard` maps to one `Diagnostic`.
- Diagnostic severity derives from the `ReviewClass` class table shared with
  SARIF: warning classes map to Warning, note classes to Information, and
  non-actionable classes to Hint. Priority remains a ranking signal only.
- No `Error` severity in v1.
- Diagnostic ranges use UTF-16 character width.
- Diagnostic `data` includes `card_id`, operation details, `operation_family`,
  `hazards`, required safety conditions, evidence summary, obligation-level
  evidence states, missing evidence, witness routes, verify commands, and trust
  boundary metadata.
- Hover is derived from the `ReviewCard` under the URI and cursor position and
  includes obligations, evidence summary, missing evidence, next action,
  optional witness route, and trust boundary.
- Hover must not overclaim safety/soundness/UB-free/Miri-clean status.
- All code actions are card-scoped and command-only (`edit == None`).
- Card actions consume the canonical typed action contract from SPEC-0012.
  Stable action identity, hierarchical kind, diagnostic/card binding, analysis
  identity, readiness wording, applicability, and disabled reasons must not be
  re-derived in the live adapter. Explanation/navigation/copy actions are not
  automatic fixes, are never preferred, and remain edit-free.
- An unavailable route, witness command, or related test must be omitted or
  disabled with its canonical reason. No enabled action may knowingly execute
  to an unexplained `null`.
- Live card actions are native diagnostic-bound `CodeAction` values. They carry
  the full analysis identity in typed command arguments, set `edit = None`, and
  are never preferred. Disabled actions carry no command. Refresh remains the
  only workspace-scoped bare `Command`.
- Analysis and diagnostics are installed and read as one live snapshot. A
  refreshing, failed, changed, or superseded snapshot is not executable; full
  analysis identity must match before current card capability is resolved.
  A command also requires a current diagnostic for its card. An identity from
  a saved peer cannot make an unsaved document's withheld card executable.

## Execute command contract

Supported commands:

- `unsafe-review.refresh`
- `unsafe-review.collectAgentPacket`
- `unsafe-review.explainWitnessRoute`
- `unsafe-review.collectWitnessCommand`
- `unsafe-review.openRelatedTest`

Each command returns bounded payloads (or `null`) and must not edit source or execute witness tools.
Command arguments use stable object payloads that include `card_id` when a
command is card-scoped.

## Security and policy contract

The server is local, read-only, and advisory:

- no network/provider/model calls
- no source writes
- no receipt writes
- no policy writes
- no comment posting
- no witness execution

If diff mode shells out, command must be fixed `git diff <base>...HEAD` with argument-safe process invocation from configured root.

## Module layout target

```text
crates/unsafe-review-cli/src/lsp.rs
crates/unsafe-review-cli/src/lsp/
  backend.rs
  capabilities.rs
  config.rs
  diagnostics.rs
  hover.rs
  actions.rs
  state.rs
  uri.rs
  tests.rs
```

## CI proof

```bash
cargo fmt --check
cargo check --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test -p unsafe-review-core lsp_projection --locked
cargo test -p unsafe-review-cli lsp --locked
cargo run --locked -p xtask -- lsp-smoke
cargo run --locked -p xtask -- check-pr
git diff --check
```
