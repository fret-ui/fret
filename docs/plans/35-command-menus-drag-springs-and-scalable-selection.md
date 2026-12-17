# Plan 35: Command Menus, Direct Drag Springs & Scalable Selection

> **Status**: In Progress (Tier A: `P35-W1` || `P35-W2` || `P35-W3` -> Tier B: `P35-W4`, off `5afc37c889`)
> **Scope**: Build the reusable command-menu projection & unified shortcut collision catalog (unblocking Plan 36's native macOS `NSMenu`), zero-trail pointer-tracking drag springs & parameterized `ScrollBounce`, O(1) `AllExcept` selection & hybrid host-managed table sort/filter, and Tier B cross-node selectable document scope & cross-field form validation—without introducing any `v1.0` freeze or cross-version compatibility forks.

---

## Codebase-Truth Baseline

Verified against `main` (`5afc37c889`) before starting Plan 35:
- **Already implemented**: `EditHistory<T>` (`crates/fret-core/src/behaviors/history.rs`), `TransactionSink<Batch>` (`edit_session.rs`), `GestureEditCoalescer` (`fret-inspector/src/transaction.rs`), `CommandDescriptor` / `CommandRegistry` / `ContextKey` / `WhenExpr` (`crates/fret-core/src/input/{commands.rs,keymap/when.rs}`), field-level `dirty`/`touched`/async form validation (`crates/fret-base/src/controls/form.rs`), base `SpringState` (`behaviors/motion/spring.rs`), injected-clock overscroll/rebound (`layout/scroll.rs`), and table column pinning/grouping/local sort/filter (`kits/fret-table`).
- **Confirmed Plan 35 gaps**:
  1. No reusable `MenuRegistry` placement/group/order/submenu projection layer over `CommandDescriptor`, and no unified collision catalog across built-in editing shortcuts, host `KeyBinding`s, and command `shortcut_hint`s.
  2. No direct 1:1 pointer-tracking `DragSpring` (`with_travel(false)` velocity sampling + release handoff) and `ScrollBounce` physics constants are hardcoded rather than host-configurable.
  3. `SelectionCore<K>` only stores explicit `FxHashSet<K>` keys (`Ctrl+A` over 100k+ rows allocates O(N)), and `fret-table` only executes local Gridloom sort/filter without an opt-in host-managed remote query + stale-response rejection protocol.
  4. Multi-node document selection across sibling `selectable` text leaves and cross-field form validation rules remain open for Tier B.

---

## Plan 35 Wave Roadmap

Tier A runs three strictly file-disjoint waves in parallel (workers edit & format only; coordinator merges and runs tests/Clippy strictly serially on `main`). Tier B (`P35-W4`) runs after Tier A merges cleanly because cross-node document selection touches `crates/fret-core/src/text/`.

| Tier | Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- | --- |
| **A** | **P35-W1** | `MenuRegistry`, Shortcut Collision Catalog & Native Shortcut Formatting | `crates/fret-core/src/input/{commands.rs,commands/menu.rs,keymap.rs,keymap/catalog.rs,keyboard.rs,mod.rs}`, `crates/fret-core/src/text/edit.rs`, `crates/fret-core/src/lib.rs`, `crates/fret-core/tests/suite/{commands.rs,keymap.rs}`, `crates/fret-host/examples/editor/studio.rs` | Add `MenuRegistry` / `MenuPlacement` / `MenuNode` / `ProjectedMenu` projecting `CommandRegistry` + `CommandContext` into menu bars, submenus, and context menus with deterministic group ordering, deduplicated separators, `Hidden` pruning, `Disabled { reason }`, `checked`, and resolved shortcuts (ready for Plan 36 macOS `NSMenu`); add `ShortcutCatalog` unifying built-in editing/navigation shortcuts, host `KeyBinding`s, and command hints with conflict detection (`ShortcutConflict`) and platform-native shortcut formatting (`MacOs`/`Windows`/`Linux`) | **In Progress** |
| **A** | **P35-W2** | Direct Drag Springs & Parameterized `ScrollBounce` | `crates/fret-core/src/behaviors/motion/{spring.rs,api.rs}`, `crates/fret-core/src/behaviors/{motion.rs,mod.rs}`, `crates/fret-core/src/layout/scroll.rs`, `crates/fret-core/tests/suite/core_integration/scroll.rs` | Add `DragSpring` / `DragSpring2D` with `with_travel(bool)` (zero trailing lag while dragging, filtered/clamped velocity sampling immune to dt/NaN spikes, velocity handoff on release, interruptible mid-flight re-grab) and monotonic `rubber_band` helper; introduce `#[non_exhaustive]` `ScrollBounceConfig` (`Default` matching current physics + monotonic clamping/sanitization tests) configurable per scroll container without steady-state allocations | **In Progress** |
| **A** | **P35-W3** | O(1) `SelectionModel::AllExcept` & Hybrid Host-Managed Table Query | `crates/fret-core/src/behaviors/selection*`, `kits/fret-table/src/{lib.rs,selection.rs,query.rs,mount/mod.rs,mount/keyboard.rs}`, `kits/fret-grid/src/selection.rs`, `kits/fret-table/tests/{suite/table.rs,suite/mount/selection.rs,alloc_steady.rs}`, `kits/fret-grid/tests/suite/mounted_selection.rs` | Add collection-aware `AllExcept` representation to `SelectionCore<K>` so `Ctrl+A` / `select_all` over 100k+ rows is O(1) memory, `Ctrl+Click` toggles exceptions in O(1), disabled/non-selectable items are excluded via `ItemEligibility`, multi-seat cursors and `retain_with_topology` stay sound, and `fret-table`/`fret-grid` adopt it with zero steady-state allocation regression; add opt-in `QueryMode::Remote` + monotonic `TableQueryGeneration` + `TableQueryRequest` + stale-rejecting `apply_remote_rows` in `kits/fret-table` | **In Progress** |
| **B** | **P35-W4** | Cross-Node Selectable Document Scope & Cross-Field Form Validation | `crates/fret-core/src/text/**`, `crates/fret-base/src/controls/form.rs`, `crates/fret-core/tests/**`, `crates/fret-base/tests/**` | Add multi-node selectable text document scope across sibling read-only text leaves (pointer drag + Shift-arrow + Ctrl+A + ordered copy across nodes while skipping `SECRET`/hidden nodes); add cross-field form validation dependency rules & atomic re-validation on `headless::Form` | **Pending** |

---

## Verification & Acceptance Gates

- **Parallel Tier A workers**: Edit code within disjoint owned files + `cargo fmt` only (no concurrent `cargo nextest` across worktrees).
- **Merged `main` (strictly serial)**: Full root/kits/fuzz/ffi/bevy suites, Clippy (`-D warnings`), `rustdoc -D warnings`, `wasm32-unknown-unknown` checks, `check_boundaries.py`, `check_docs.py`, `cargo package --locked --no-verify` + `check_package.py`, post-merge adversarial P0/P1/P2 audit, and full `git log -p` privacy/attribution scan.
