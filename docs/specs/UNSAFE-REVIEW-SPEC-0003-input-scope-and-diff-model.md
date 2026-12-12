# UNSAFE-REVIEW-SPEC-0003: Input scope and diff model

Status: accepted
Owner: core/spec
Created: 2026-05-17
Linked proposal: ../proposals/UNSAFE-REVIEW-PROP-0001-product-contract.md
Linked plan: ../../plans/0.1.0/implementation-plan.md

## Problem

`unsafe-review` needs a precise, checkable behavior contract for input scope and diff model.

## Behavior

Diff mode is default. Repo mode produces inventory and badges. Baseline mode compares current cards to accepted debt.

### Local source selection

`scope`, `work`, and `agent tasks` share one read-only `LocalSourceSnapshot`.
The library also exposes the snapshot for named commit pairs. The table
defines the bytes used for comparison, review cards and static evidence.

| Selection | Previous source | Current source |
| --- | --- | --- |
| `--staged` | HEAD | Git index blobs, even after later edits |
| `--unstaged` | Git index blobs | Tracked working files |
| `--worktree` (default) | HEAD | Final working files, including non-ignored untracked Rust |
| `scope --base B --head H` | Commit B | Commit H (defaults to HEAD) |

The selected directory determines the Git checkout and its normal index.
Explicit commit pairs need only the two selected commits and their trees.
An unchanged non-Rust asset with an unencodable path does not block a
review. The full raw index still contributes to the identity. Selected
paths and supporting Rust sources must be representable in UTF-8.
A staged scan can report that the count of unrelated unstaged changes
could not be verified. Working selections still require a stable listing.
Repository paths, object directories and alternate indexes exported by a
calling Git hook do not override that selection.
Working comparisons disable configured Git clean and process commands,
including required drivers. Review sees the bytes present on disk.
A timestamp-only difference or an untracked non-Rust asset does not
require a display name. Selected paths must be valid UTF-8.

An unborn HEAD supplies an empty base. A file marked with `git add -N` has
working bytes and no staged content. Actually staging an empty file changes
the index identity. Git links remain excluded even where `core.symlinks=false`
stores a target path in a regular file.

Renames keep the previous path and text. When the original Rust path is
recreated as an untracked file, combined review treats the destination as
new and compares the original path with its previous text. A regular-file
deletion counts as a changed path and has no current text to scan.
A restoration cancels its deletion when both content and tracked mode
match. Git's built-in clean conversion handles line endings without storing
objects. If a restored path names an external filter, only byte equality
cancels the deletion. An explicitly unset filter still allows built-in
conversion. Review and identity retain the actual working bytes.

Local review examines selected owners within each file, so it
inherits unmatched baseline entries even when another function in that
file changed. Use a complete repository review to establish removal.
Removing a guard or an attached safety contract may bring the enclosing
function into review while the surviving operation remains unchanged.
An edit confined to a nested function belongs to that inner function.
When declarations share a line, the lookup uses their syntax byte
ranges. For every hunk, the comparison first separates each function's
own bytes from those of its neighbors and nested items. Each name at
the corresponding unchanged line or in that replacement can match only
once. Common prefixes and suffixes are compared within one function,
including when the number of lines changes. Changing the declaration
itself on that line still counts as an added line,
including when a function name or parameter list is shortened.
Changes spanning multiple declarations can select each of them.
A removed guard belongs to its original function even if a nested item
immediately follows it. For syntax-detected operations the parsed
function bounds also disambiguate an operation that follows a nested
helper on the same line. Local, repository and external diff review use
the same parsed owner. An operation on a replacement line counts as
changed even when the edit only removed bytes, such as comment markers.
Removing a guard on a different line keeps the surviving operation
unchanged. Functions on a shared line retain separate syntax findings
even when both functions contain the same operation family.
On any line shared by multiple functions, a matching parsed site takes
precedence over the line-based fallback, including after a closing brace.
For local review the scanner counts occurrences in source order across
each captured file before applying the selection. An unselected occurrence
reserves its ordinal without a policy lookup, evidence search or emitted
card. A later identical method in the same file therefore keeps its
repository ID and cannot take the first method's suppression or baseline.
These ordinals describe the current source. They cannot prove continuity
after reordering or removal of identical occurrences.
A corrected owner can change the card ID. Review
the current finding before updating a baseline or reusing prior evidence.
Line comparisons normalize CRLF. The identity covers the original bytes.

The analysis uses selected Rust sources and tests, the root manifest and
tracked review policy. Local snapshots exclude imported checkout receipts.
Policy reports derived from these outputs use the captured ledgers, including
their absence. A complete repository scan can resolve entries for a
deleted file even when other Rust files survive. Interrupted, capped,
explicitly filtered or parse-limited scans inherit unseen entries, as
does a diff with missing inputs.

An external `check --diff` preserves its normal selection. When a ledger
card for an unambiguous selected path is absent from those hunks, the
scanner verifies its identity against the full text it already read for
that file. This comparison emits no additional cards. A surviving site
elsewhere in the file remains inherited. Local snapshots use selected
owners only and always inherit unseen entries.
The JSON `changeset` names the Git identities, source digest, selected and
omitted files, renames, and scope limitations. In a `work` report the outer
`scope` describes the detector mode (`diff`). Use `changeset.scope` for the
local selection. A partial scope or an empty set of cards cannot establish
that the entire repository is clean.

From a workbench checkout, review a staged change and list its tasks with

```bash
cargo run --locked -p unsafe-review -- work --staged
cargo run --locked -p unsafe-review -- agent tasks --staged
```

Use the printed `explain` or `context` command to inspect a card. Each command
names the root, local scope and full `--changeset` digest. This includes
sibling lookups in grouped target-feature packets. For explicit commit pairs,
the SDK omits sibling commands because the CLI cannot repeat that lookup.
A mismatched digest
or a changed input detected during acquisition or analysis requires a fresh
review. Library callers delaying publication should call `verify_current`
again. These checks detect observed changes without locking the checkout.

### Limits and omissions

Git listings and individual file reads are limited to 16 MiB each. Each
endpoint retains up to 50,000 source files and 64 MiB of UTF-8 text. The
local line comparison accepts up to one million lines across both sides.
Oversized input, ambiguous index stages, NUL bytes in source, invalid encoding,
unavailable blobs and unresolved commit names produce an error. Working-file
review also fails when `--assume-unchanged` or `--skip-worktree` could hide
edits to a tracked input, including paths outside a sparse checkout.

Selected links and submodules, including deletions, appear as omissions.
An unreadable working file appears as an omission when Git can still
enumerate the changes. If Git cannot compare the working files, the
working review fails before emitting a report. Submodule checkouts stay
outside the scan. A changed gitlink is reported even when Git is configured
to hide submodules. A parent with submodules cannot establish clean-tree
receipt provenance without inspecting those checkouts.
A change in these omissions invalidates the report. Only available history
is used in a shallow clone. A failed local query never widens to a repository
scan.

## Non-goals

- no soundness claim
- no hidden blocking unless policy mode explicitly enables it
- no duplicate truth outside this spec and linked policy files

## Required evidence

- fixture-backed examples for positive and negative cases
- JSON output contract coverage
- human output smoke coverage
- policy documentation when behavior is configurable

## Acceptance examples

- A changed unsafe seam produces one review card with stable identity.
- The card includes missing evidence and a next action.
- If evidence is not knowable statically, the card names the limitation instead of overclaiming.

## CI proof

```bash
cargo xtask check-pr
cargo test --workspace
```

## Promotion rule

Move from experimental to usable alpha only after fixture, golden, and dogfood receipts exist.
