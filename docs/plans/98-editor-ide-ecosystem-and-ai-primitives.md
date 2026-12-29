# Plan 98 — IDE Code Editor Ecosystem, AI-Native Streaming Primitives & Framework Stress Track

**Status:** Completed (`98-W0`, `98-W1`, `98-W2`, `98-W3`, `98-W4` Completed and Merged to `main`; Apple M4 Pro Metal release benchmarks recorded in [docs/benchmarks.md](../benchmarks.md))
**Depends On:** [Plan 95](./95-editor-ecosystem-fearless-refactor.md) (Phase I Completed on `main`)  
**Profiling Integration:** Feeds editor-scale workloads into [Plan 97](./97-end-to-end-profiling-and-120hz-performance-hardening.md)  
**Specs:** [Core Contracts](../contracts.md), [Architecture](../architecture.md), [ADR-0002](../adr/0002-capability-placement.md), [ADR-0011](../adr/0011-host-settled-edits.md), [ADR-0016](../adr/0016-retained-text-editing.md), [ADR-0021](../adr/0021-shared-drawlist.md), [ADR-0030](../adr/0030-live-code-editor-surface-and-viewport-projection.md)

## Strategic Objective & Stress-Test Mandate

Plan 95 established Fret's Clean Room (MIT/Apache-2.0 only) three-layer editor foundation (`kits/fret-editor-core`, `kits/fret-editor`, opt-in `kits/fret-editor-treesitter`, `TextSurfaceHostBridge`, and isolated `platform/fret-platform-*`). Plan 98 proves that external hosts can compose **structural diff / 3-way merge, rich IDE ergonomics, transport-agnostic LSP, and AI-native streaming edits** strictly through public, zero-fork Rust APIs — while simultaneously serving as an **adversarial stress harness** for Fret's core layout, text shaping, `LineExtentIndex`, `EditorPaintContext` sandwich layers, GPU batching, memory footprint, and 120/144 Hz frame pacing.

## Sibling Matrix, Crate Topology & Explicit Non-Goals (`arch-design-gate` §1 & §3)

### Sealed Crate Topology (Zero Over-Abstraction)

```text
fret-editor-core (#![forbid(unsafe_code)], unicode-segmentation ONLY)
    ├── fret-editor (+ fret-core + fret-render)
    ├── fret-editor-treesitter (opt-in CST syntax)
    ├── fret-editor-diff (default zero-UI headless; optional feature `editor-view` -> fret-editor)
    ├── fret-editor-lsp (MIT `ls-types 0.0.6` + tiny raw `Vec<u32>` semantic delta wire adapter; WASM-safe)
    └── fret-editor-ai (streaming hunk state machine, conflict policy, citations; reuses `fret-editor-diff` headless)

Host / Gallery / Playground
    └── Selects & composes optional kits without leaking editor deps into `fret-host` normal deps
```

- **Differentiator**: Pure safe Rust (`#![forbid(unsafe_code)]`), hostless document authority, independent views, unified geometry over one immutable `DisplayMap`/`PreparedViewportSnapshot`, single-`DrawList` portability (Desktop wgpu/CPU + WASM Canvas2D/WebGPU), and bidirectional native IME/AccessKit integration.
- **Anchor Consumers**: Fret Gallery & Web Playground first, then `nara` studio workbenches and [Plan 97](./97-end-to-end-profiling-and-120hz-performance-hardening.md)'s 120 Hz profiling suite.
- **Explicit Non-Goals (Out of Scope by Design)**:
  - **No CRDT / Networked Multiplayer (`fret-editor-collab`)**: explicitly excluded; existing `EditOrigin::RemoteSync` + `RevisionLog` seams remain intact.
  - **No Modal Editing Engine (`fret-editor-modal` / Vim / Helix)**: explicitly excluded; existing `CommandId` + Plan 83 `EditorKeymap` seams remain intact.
  - **No Mandatory `tokio`, Git Client, Model SDK, Filesystem Transactions, or Scratch `UiTree`**: all diff, LSP codec/state, and AI hunk state machines remain hostless, deterministic, and `wasm32-unknown-unknown`-compatible (`fret-tooling/src/upgrade/merge.rs` retains DSL semantic upgrade merging; `fret-editor-diff` handles general text diff/merge and emits host-executable patch intents only).
  - **No Second `DisplayMap`, Second `UndoHistory`, Generic OT Engine, or Cross-Kit `Any` Plugin Framework**.
  - **No GPL-3.0 Reference Source**: strict Clean Room (MIT/Apache-2.0/BSD + public papers/specs only — Myers 1986, Patience/Histogram diff, LSP 3.17 specification, TextMate/LSP Snippet Grammar).

## Sealed Architectural Contracts (`arch-design-gate` Amendments A–D)

### 1. Unified `BlockBand`, Intrinsic Heights & Unidirectional Dual-Pane Solver
- Replace single-per-line `BlockSpacer` internals with independently owned, ordered **`BlockBand`**s (`BlockId`, `BlockOwnerId`, `BlockPlacement::{BeforeLine(usize), AfterLine(usize), DocumentStart, DocumentEnd}`, `order: i32`, `height: f32`), keeping `BlockSpacer::new()` as a simple convenience facade over the same model.
  - Supports multiple stacked bands at one line, BOF/EOF placements, exact single-band removal and per-owner bulk retirement, explicit fold-hiding & deletion retirement rules, and incremental range queries (`O(log S + V)` visible scan, never scanning all `S` offscreen bands or clearing measured wrap heights on unchanged updates!).
  - `PreparedViewportSnapshot` publishes visible band IDs, frozen rects, layout generation, and full viewport-inside-tall-band support.
- **Intrinsic vs Alignment Height Separation**: Separate natural content height, non-alignment band height, and coordinator alignment padding (`H = max(left_intrinsic, right_intrinsic)`, `left_padding = H - left_intrinsic`, `right_padding = H - right_intrinsic`). One unidirectional `SideBySideDiffCoordinator` solves frozen widths/folds/revisions in a single bounded pass (zero `left.scroll -> right.scroll -> left.scroll` feedback oscillation!), aligning paired logical group tops on a common pixel grid with deterministic reading-anchor fallback when an anchor row is deleted or folded.
- Fix offscreen `estimate()` (`layout.rs`) to include leading row gap consistently with visible text origin.

### 2. Frozen Interactive Overlays (`OverlayHitRegion`) & Removable Extension Handles
- Preparation emits frozen `OverlayHitRegion { id, bounds, action, z_order }` records alongside `PreparedViewportSnapshot`.
- Pointer routing evaluates hits in reverse paint order **before** document selection, snippet clearing, or preedit cancellation:
  `Host retained overlay / captured target -> Completion/popup -> Sticky header / hunk action / CodeLens -> Gutter / minimap -> Document text`.
- Fix `ForegroundOverlay` paint ordering relative to built-in completion popups and support removable extension handles (`remove_layer` / `remove_gutter_column` / `remove_overview_contributor` or handle-scoped guards) so toggling Diff / Sticky Scroll / Ghost Diff never leaks permanent layers.

### 3. Host-Owned Interactive Overlays (Inline Peek & Inline `@fret(1)` Prompt)
- **`BlockBand`s reserve editor geometry only.** Interactive Peek editors and inline `@fret(1)` prompts are **retained sibling overlays mounted by the host in the existing `UiTree`**, positioned from frozen band rectangles and clipped to the visible editor region.
- Each Peek editor owns a distinct retained `NodeId`, `ViewKey`, `TextInputTarget`, `TextA11ySource`, and `TextSurfaceHostBridge`. Views of the same document share one `DocumentKey` authority and `UndoHistory`; Prompt drafts own independent editing state.
- The host prepares all participating views before extraction and dispatches their paint overlays into the same `DrawList` by `NodeId` (`EditorView` kits never construct a scratch `UiTree` or replace the host `DrawList`).
- Lifecycle contract: first `Escape` during composition cancels composition; next `Escape` closes Peek/Prompt and restores valid parent focus; position-only updates refresh geometry without restarting native IME sessions (`target.rs:616-689`); teardown/node reuse revokes capture, wake, AccessKit, IME, and action incarnation; closing a `ViewKey` with a pending `HostSettled` proposal explicitly defers teardown or cancels & reconciles the receipt cleanly; wheel events scroll child first and bubble unconsumed delta to parent.

### 4. Single Settlement Authority & Multi-Document Atomic Batches
- Preserve full `TransactionOutcome` across `EditorView` adapters (`Committed`, `Proposed`, `Rejected`, `Superseded`, `CommittedWithFollowUpError` — never retrying a committed primary transaction or installing a `SnippetSession` / marking an AI hunk `Accepted` before host settlement!).
- Add `EditorStore` **multi-document atomic batch commit** (`prepare -> revalidate all revisions & policies -> publish all documents -> defer observer/reactor notifications -> atomic grouped multi-doc Undo/Redo` with fault-injection tests proving zero partial visibility on conflict at document #N!). Under `HostSettled`, reject atomic multi-file requests unless the host supplies batch settlement.

### 5. Async Snapshot Identity & Conservative Conflict Rules (LSP & AI)
- **LSP (`kits/fret-editor-lsp`)**:
  - Incremental `didChange` derives from `Previous DocumentSnapshot + committed canonical ChangeSet` -> sequential UTF-16 `contentChanges` (reverse/cumulative multi-edit coordinates + CRLF undo widening/full-text fallback — NEVER from textless `ChangeDesc`!).
  - Every async request binds `(connection_gen, uri, open_gen, doc_key, revision, lsp_version, request_id, base_rope_snapshot, provider_gen, optional_result_id)`. Responses decode against their base snapshot first, then remap or discard+resync (with explicit `RebaseResult::Evicted` tests using tightened `RevisionLog` limits).
  - Use MIT `ls-types 0.0.6` for standard LSP 3.17 payloads + a minimal raw `Vec<u32>` wire adapter for `textDocument/semanticTokens/full/delta` (working around `ls-types 0.0.6`'s 5-tuple deserialization bug; fallback to full on invalid delta).
  - Maintain a dedicated diagnostic model preserving zero-width diagnostics (which `RangeSet<Decoration>` drops) alongside bulk-built underline decorations.
  - Honest E2E split: real `kits/fret-lsp` end-to-end tests cover `didOpen`/`didChange`/`didSave`/`didClose`, `publishDiagnostics`, `completion`, `hover`, `documentSymbol`, `definition`, `references`, `inlayHint`, `prepareRename`/`rename`, `codeAction`, `semanticTokens/full`, and `semanticTokens/range`; a deterministic scripted protocol peer covers `textDocument/semanticTokens/full/delta`, `codeLens`, `signatureHelp`, out-of-order responses, and stale/evicted recovery.
- **AI Streaming (`kits/fret-editor-ai`)**:
  - Explicit hunk state machine: `Streaming -> Ready -> PendingSettlement -> Accepted` and `Streaming | Ready -> Rejected | Conflicted | Stale`.
  - Precondition-verified conservative remapping (NEVER misusing `RevisionLog` as general OT or `EditOrigin::RemoteSync` for local user accepts): duplicate packets are idempotent, out-of-order packets handled explicitly, overlapping/touching user edits transition conflicting hunks to `Conflicted` (preserving user text), default Accept All rejects atomically if any unresolved conflict exists, single Accept All = one canonical `ChangeSet` + one isolated Undo step, and Citations retain metadata with explicit `Orphaned` state when their anchor collapses.
  - Shared preview projection: deletions use calm JetBrains/Cursor muted deletion fill + 2px left accent rail + dimmed foreground + intraline word highlight (no harsh strikethrough), whole virtual inserted lines use owned `BlockBand`s + pre-shaped virtual paragraphs (single vertical height contributor!), inline replacements use ordered inline projections in `TransformMap`, and native IME/copy/primary A11y always read committed document text only.

## Execution Waves & Integration Order (`arch-design-gate` Amendment E)

Note: Waves touching shared core files (`layout.rs`, `store.rs`, `text_surface.rs`, `tools/check_boundaries.py`) integrate sequentially per the dependency column below.

| Wave | Scope | Depends On | Primary Owned Paths | Primary Exit Gates |
| --- | --- | --- | --- | --- |
| **98-W0** | **Shared Projection, Alignment, Interactive Overlay, Settlement & Multi-Doc Batch Seams**: Owned `BlockBand` + incremental `O(log S + V)` band index + intrinsic vs alignment height separation + `estimate()` gap fix + `OverlayHitRegion` reverse-Z hit routing & removable extension handles + full `TransactionOutcome` preservation + `EditorStore` multi-doc atomic batch commit + deterministic instrumentation counters (`visited_bands`, `extent_rebuilds`, `paragraph_hits/misses`, `offscreen_measurements`, `alignment_rounds`, `anchor_compensation`). | None | `kits/fret-editor-core/`, `kits/fret-editor/`, `crates/fret-host/` (multi-node overlay routing contract), `tools/check_boundaries.py` | External zero-fork crate proof mounting 2 editors + stacked same-line bands with bounded `visited_bands` (no full-table scan when adding offscreen bands); atomic multi-doc batch fault-injection test (zero partial publish); `TransactionOutcome` host-rejection & `CommittedWithFollowUpError` tests; full CI/WASM/boundary gates green. |
| **98-W1** | **`kits/fret-editor-diff` (`W1a` Headless Diff/Merge + `W1b` Dual-Pane Coordinator & Unified Diff)**: Myers + Histogram line diff, bounded intra-line word/grapheme diff, EOL-aware (`CR`/`LF`/`CRLF`/trailing newline) byte-exact replay, budgeted resumable `DiffStepper`, hunk accept/reject/patch planners, 3-way merge + `SideBySideDiffCoordinator` (unidirectional single-pass intrinsic solver, common pixel grid alignment, zero oscillation under word wrap), `UnifiedInlineDiffView`, and cached overview markers. | `98-W0` | `kits/fret-editor-diff/`, `kits/fret-editor/` (overview cache), `kits/Cargo.toml`, `tools/check_boundaries.py`, `tools/check_package.py` | Property tests verifying `apply(base, diff(base, target)) == target` across `CR`/`LF`/`CRLF`/Emoji/trailing-newline + adversarial LCS non-locality cases; 2 × 100k-line resident side-by-side scroll `0 B` + bounded `visited_bands` + `alignment_rounds` + `WakeDemand::Parked`; visual CPU/Metal GPU screenshots verified; WASM + `check_package.py` green. |
| **98-W2** | **Hardened Snippet Tabstops + Linked IME Host Replay, Sticky Scroll (`ScopeHeader`) & Multi-File `SearchWorkspace`**: Nested placeholders `${1:a ${2:b}}`, choices `${1|a,b,c|}`, `Shift+Tab`, settlement-gated snippet installation, linked-target native IME shadow reconciliation (`macos`/`windows`/`linux` replay!); versioned scope-header index (`fret-editor-core` + `fret-editor-treesitter`) + `StickyScrollLayer` using `OverlayHitRegion` click-to-jump + bounded offscreen paragraph pin; multi-file `SearchWorkspace` (`SearchStepper` scheduler + compiled-query reuse + atomic `EditorStore` batch replace). | `98-W0` | `kits/fret-editor-core/`, `kits/fret-editor/`, `kits/fret-editor-treesitter/`, `crates/fret-host/` (linked IME replay) | Nested/choice/Shift+Tab/HostSettled-rejection/linked-IME native replay matrix green; Sticky Scroll `0 B` resident scroll + click-without-preedit-loss + CPU/Metal screenshot verified; 100-file `SearchWorkspace` budgeted stepping + atomic multi-file conflict rollback green. |
| **98-W3** | **`kits/fret-editor-lsp` (`W3a` Protocol Bridge + Live `fret-lsp` E2E + `W3b` Host Multi-Text-Node & Inline Peek)**: WASM-safe LSP 3.17 bridge (`ls-types 0.0.6` + raw `Vec<u32>` semantic delta wire adapter, `DocumentSnapshot + ChangeSet -> sequential UTF-16 didChange`, CRLF undo safety, zero-width diagnostics store, capability negotiation, `RevisionLog` eviction auto-resync); host multi-text-node overlay dispatch + sibling `UiTree` Inline Peek (`EditorView` inside `BlockBand`, wheel propagation, Escape focus/IME lifecycle, pending-settlement teardown). | `98-W0`, `98-W2` (batch edits) | `kits/fret-editor-lsp/`, `kits/fret-editor/`, `crates/fret-host/`, `kits/Cargo.toml`, `tools/check_boundaries.py`, `tools/check_package.py` | Live E2E against `kits/fret-lsp` (`didOpen`/`didChange`, diagnostics, completion, hover, documentSymbol, definition/references, inlayHint, rename, codeAction, `semanticTokens/full`+`range`); scripted peer for `semanticTokens/full/delta`, `codeLens`, `signatureHelp`, out-of-order & `RebaseResult::Evicted`; multi-node Inline Peek focus/IME/wheel/Escape/teardown matrix + visual render; WASM + `check_package.py` green. |
| **98-W4** | **`kits/fret-editor-ai` (Streaming Hunks, Shared Ghost Diff Preview, Inline `@fret(1)` Prompt) & Editor Stress Benchmark Harness**: Hunk state machine (`Streaming -> Ready -> PendingSettlement -> Accepted | Rejected | Conflicted | Stale`), conservative precondition remapping, idempotent/out-of-order stream handling, atomic Accept-All Undo group, orphaned Citation preservation, shared multi-line Ghost Diff preview over `BlockBand` + `TransformMap`, host-mounted inline `@fret(1)` prompt overlay, and stage-breakdown editor stress benchmarks feeding Plan 97. | `98-W1`, `98-W3` | `kits/fret-editor-ai/`, `kits/fret-editor/`, `crates/fret-host/examples/`, `kits/Cargo.toml`, `tools/check_boundaries.py`, `tools/check_package.py`, `docs/benchmarks.md` | Concurrent user-edit + 60 Hz streaming hunk conflict/idempotency/Accept-All/Undo matrix; resident Ghost Diff scroll `0 B` + CPU/Metal screenshot; inline `@fret(1)` prompt focus/IME handoff; reproducible stage-breakdown stress report (`2×100k` diff, 200k syntax/wrap, 60 Hz streaming hunks); full 3-workspace CI/WASM/boundary/docs/GPU gates green. |

## Enforced vs. Measured Gates (`arch-design-gate` §4 Anti-Goodhart)

| Enforced (Mechanical CI Gates) | Measured (Observability Feeding Plan 97 — No Brittle Wall-Clock Asserts) |
| --- | --- |
| `#![forbid(unsafe_code)]`, `#![warn(missing_docs)]`, `wasm32-unknown-unknown`, `check_boundaries.py` & `check_package.py` across all new kits; `fret-editor-core` strictly `unicode-segmentation` only; `fret-host` normal dep graph unchanged | Cold first-visit allocation & latency when entering uncached regions |
| Resident cache-hit dual-pane scroll, Sticky Scroll, and Ghost Diff repaint at `0 B` heap allocs | `2k` / `20k` / `100k` `BlockBand` throughput curves |
| Bounded `visited_bands` & `extent_rebuilds` counters proving adding offscreen bands never triggers full-table scans on a fixed viewport | Cold word-wrap measurement & width-reflow cost |
| Bounded dual-pane `alignment_rounds` with zero height-compensation oscillation, aligned paired group tops, and `0.0 px` drift for surviving compensable anchors | 120/144 Hz frame-time `p50/p95/p99` stage breakdown (`layout`, `shape`, `paint`, `wgpu_prepare`, `wgpu_render`) |
| Byte-exact diff replay (`apply(a, diff(a, b)) == b`) across `CR`, `LF`, `CRLF`, trailing blank lines, Emoji, and non-local LCS cases | Myers/Histogram cold diff & incremental recompute `p50/p95/p99` |
| Hard operation, byte, and memory budgets on `DiffStepper` and `SearchWorkspace` | GPU draw calls, staging upload bytes, batch breaks, PSO switches, RSS/VRAM |
| Atomic multi-document batch fault-injection at any index with zero partial publication; single Accept All & single Undo | Single-threaded WASM `<= 4 ms` slice achievement rate & 100-file workspace stage breakdown |
| Strict rejection of stale receipts, retired targets, evicted revisions, and duplicate stream packets; `WakeDemand::Parked` when truly idle | Native IME & AccessKit snapshot copy cost & physical-device AT experience |
| CPU + real Metal GPU screenshots and real interactive `OverlayHitRegion` click/focus/IME oracles | Active typing & background scheduling overhead |
