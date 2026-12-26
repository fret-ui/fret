# Plan 89 — `kits/fret-editor` Core Engine & `fret-core` `BeforeInputPolicy`

**Status:** Completed (Merged to `main`, `13789dd294`)  
**Specs:** [Core Contracts](../contracts.md), [Architecture](../architecture.md), [ADR-0016](../adr/0016-retained-text-editing.md), [Compound Primitives Tracker](../compound-primitives-roadmap.md)

## Goal

Upgrade `kits/fret-editor` from flat-string storage to a zero-external-dependency, `#![forbid(unsafe_code)]`, WASM-safe code/log editor core built on Plan 85's immutable `ChangeDesc`/`ChangeSet`/`RangeSet<Decoration>`, while keeping `crates/fret-core/src/text/` lean with a unified `BeforeInputPolicy` input/IME interception hook.

## Shipped Deliverables

1. **Balanced B-Tree `Rope` (`kits/fret-editor/src/rope.rs`)**:
   - Strict LF/CR/CRLF line-break tracking, non-root `MIN_CHILDREN = 4` rebalancing, `MAX_ROPE_BYTES` overflow and OOM exception-safety guards, structural `Arc` sharing, and linear `O(N + M)` streaming cross-leaf KMP search.
2. **Multi-Cursor `SelectionSet` & `UndoHistory` (`selection.rs`, `history.rs`, `document.rs`, `change.rs`)**:
   - `0 B` inline stack normalization for `1..=4` cursors, monotone `O(K + S)` `ChangeDesc::map_cursor`, extended-grapheme-safe editing beyond 64-byte clusters (ZWJ / combining / RI runs), `Ctrl/Cmd+D` occurrence selection, and dual-stack byte/depth-budgeted `UndoHistory` with lossless `Arc` decoration snapshots.
3. **Zero-Alloc `VirtualLineViewport` (`viewport.rs`)**:
   - 2-level chunked (`BLOCK_CAP = 64`) sparse Fenwick `LineExtentIndex` (`O(log M)` updates and binary-lifting `line_at_offset`), ABA-proof cross-document cache keying, reading-anchor scroll compensation, UTF-8 boundary snapping, and `0 B` steady-state scroll/prewarm reuse.
4. **Core Input Interception (`crates/fret-core/src/text/{filter.rs, edit.rs, ime.rs}`)**:
   - Unified `BeforeInputPolicy` (`Accept`, `Reject`, `Replace`, `Strip`) covering keyboard, paste, blur/exit IME auto-commit, semantic edits, and native UTF-16 replacement with post-rewrite selection remapping and unified `reject_composition_commit` cleanup.

## Verification

- Fresh-context Codex adversarial audit resolved **25/25** findings (8 P1 + 17 P2) with dedicated regression tests.
- `fret-core` (1,669/1,669), `fret-editor` (61/61), dual Clippy `-D warnings`, `wasm32-unknown-unknown` checks, `RUSTDOCFLAGS="-D warnings" cargo doc`, `tools/check_boundaries.py`, and `tools/check_docs.py` all passed.
