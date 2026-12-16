# Plan 27: Engine Integration Foundations, Core Orthogonality Slimming & Pre-1.0 Facade

> **Status**: Completed (All 3 waves `P27-A`, `P27-B`, and `P27-C` merged to `main`)
> **Scope**: Promote the workbench primitives proven in Plan 26 into hostless core abstractions (`EditHistory` grouping/timed coalescing/`SaveTicket`, `Keymap` token-scoped unbinding, single-source `CommandDescriptor` projection, zero-cost `ProfilerSink`), execute Rust-grade core slimming across `fret-data` (unified mount/reload reconciler) and `fret-base` (composable `ControlledChannel<T>` & `TypedProps`), and close Track 1 + Track 8 foundations with the Downstream Engine Embedding Contract Suite, thin `fret` umbrella facade crate, and pre-1.0 public API stability guards.

---

## Operating Principles

1. **Zero-Cost, Hostless Forever.** Every new core primitive (`ProfilerSink`, `EditHistory` grouping & `SaveTicket`, `Keymap` token unbinding, `CommandProjection`, `ControlledChannel<T>`) injects clocks and sinks with zero ambient `Instant::now()`, zero mandatory runtime telemetry dependencies, and zero steady-state heap allocations.
2. **Delete Drift Structurally.** Converge cold-mount vs hot-reload paths in `fret-data` and controlled/read-only/self-backed state transitions in `fret-base` onto shared single-source primitives rather than maintaining parallel glue.
3. **Preserve Hard Budgets.** Keep `authored_tree_heap <= 8.35 MB`, `NodeKind <= 48 B`, zero steady-state per-frame heap allocations, and pure `opt-level = 0` 1 MiB stack discipline intact across every wave.
4. **Fix Once, Ratchet Forever.** Lock every API stability rule, boundary constraint, and embedding invariant into permanent automated tests (`trybuild` `compile_fail`, `check_boundaries.py`, `check_package.py`, and real-GPU contract suites).

---

## Wave Roadmap (`P27-A` | `P27-B` → `P27-C`)

| Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- |
| **P27-A** | Hostless Command/History Foundations & Zero-Cost Profiling | `crates/fret-render/src/**`, `crates/fret-core/src/{behaviors/history.rs,input/commands.rs,input/keymap.rs,tree.rs,layout/**}`, `crates/fret-wgpu/src/**`, `crates/fret-host/src/**` | `ProfilerSink` zero-cost frame spans (`flush`/`layout`/`extract`/`prepare`/`record`), `EditHistory<T>` transaction groups + injected-clock coalescing + ABA-safe `SaveTicket`, `KeymapBindingToken` exact unbinding, single-source `CommandDescriptor` projection | Completed |
| **P27-B** | Rust-Grade Core Slimming & Orthogonality | `crates/fret-data/src/runtime/mount/**`, `crates/fret-base/src/controls/**` | Unified Mount & Reload reconciliation core (`fret-data`), composable `ControlledChannel<T>` & `TypedProps` slimming (`fret-base`) | Completed |
| **P27-C** | Engine Embedding Contract Suite, `fret` Facade & Pre-1.0 API Gate | `crates/fret/**` (new umbrella facade), `crates/fret-host/tests/**`, `crates/fret-host/examples/editor/**`, `tools/check_boundaries.py`, `tools/check_package.py` | End-to-end 3D engine embedding contract suite (shared `wgpu::Device`/`Queue`, dual-size HUD + Studio viewport + App surface, mid-input hot-reload, Mod quarantine, HDR + multi-seat, rejected save modal), thin `fret` umbrella crate, `#[non_exhaustive]` + `compile_fail` stability gate, editor dogfooding | Completed |

---

## Wave Acceptance Details

### Wave P27-A — Hostless Command/History Foundations & Zero-Cost Profiling
- **Zero-Overhead Frame Profiling Seam (`crates/fret-render`, `fret-core`, `fret-wgpu`, `fret-host`)**:
  - Define a minimal host-injected `ProfilerSink` trait and `ProfileSpan` enum (`Flush`, `Layout`, `Extract`, `Prepare`, `Record`, plus custom label extension) in `fret-render` with zero mandatory dependencies and zero heap allocations when disabled (`None`).
  - Wire optional profiling hooks through `fret-core` (`layout` / `extract`), `fret-wgpu` (`prepare` / `record`), and `fret-host` (`flush` + full frame orchestration via `HostSession::set_profiler(...)`).
  - Prove deterministic span nesting/ordering via a lightweight test `RecordingProfiler` AND verify zero allocation overhead when profiling is disabled.
- **Transactional `EditHistory<T>` & Built-in `SaveTicket` (`crates/fret-core/src/behaviors/history.rs`)**:
  - Extend `EditHistory<T>` with:
    - Explicit nested transaction grouping (`begin_group` / `end_group` / `abort_group`),
    - Injected-clock timed coalescing (`group_interval` using caller-supplied monotonic timestamps — zero ambient `Instant::now()`!) for continuous 60fps drag/scrub edits,
    - Reentrancy guard (`is_replaying` / `ignoring` scope so replay callbacks never recursively push corrupt history entries),
    - `capacity == 0` / redo-clearing invariants,
    - Built-in ABA-safe async save versioning (`SaveTicket { request_id, revision }`, `begin_save`, `complete_save`, `fail_save`, `has_in_flight_save`, `is_dirty`).
- **Exact `Keymap` Unbinding & Single-Source `CommandDescriptor` Projection (`crates/fret-core/src/input/`)**:
  - Add opaque `KeymapBindingToken` / `KeymapOwnerId` handles on `Keymap` so hosts and dynamic plugins can register and cleanly remove individual bindings or owner groups without rebuilding the global keymap or resurrecting retired chords on re-registration.
  - Enrich `CommandDescriptor` with optional single-source presentation metadata (`icon`, `category`, dynamic `checked` predicate) and a `CommandProjection` view API evaluating label, effective OS-formatted shortcut, availability/disabled reason, and checked state in one call for MenuBar, ContextMenu, Toolbar, and CommandPalette consumers.

### Wave P27-B — Rust-Grade Core Slimming & Orthogonality
- **Unified Mount & Reload Reconciler (`crates/fret-data/src/runtime/mount/**`)**:
  - Audit cold mount (`build.rs`) and hot reload (`reload/*.rs`, `controls.rs`, `style/*.rs`) to eliminate duplicated node/attribute/binding/slot/controller admission logic.
  - Converge shared admission, attribute/style projection, slot wiring, and controller initialization paths into one reconciliation core (treating initial mount as reconciliation from an empty prior state where clean) while preserving rollback atomicity, `authored_tree_heap <= 8.35 MB`, zero steady-state allocations, and pure `opt-level = 0` 1 MiB stack compliance.
  - Add parity regression tests proving cold mount and hot reload produce identical trees, bindings, semantics, and control states for the same blueprint.
- **Composable Headless Control Primitives (`crates/fret-base/src/controls/**`)**:
  - Extract a minimal, zero-alloc `ControlledChannel<T>` (unifying controlled, read-only controlled, and self-backed state transitions with consistent dirty/change emission) and strengthen `TypedProps` in `crates/fret-base/src/controls/`.
  - Refactor repetitive controlled/uncontrolled boilerplate across `form.rs`, `range.rs`, `disclosure.rs`, `choices.rs`, `menus/`, and `layers/` to eliminate asymmetric controlled/uncontrolled edge cases and reduce net control LOC while passing 100% of existing behavior, fuzz, and AccessKit regression suites.

### Wave P27-C — Downstream Engine Embedding Contract Suite, Thin `fret` Facade & Pre-1.0 API Gate
- **Downstream Engine Embedding Contract Suite (`crates/fret-host/tests/`)**:
  - Real-GPU (`wgpu`) + headless integration contract suite verifying:
    1. Shared caller-owned `wgpu::Device`/`Queue` zero-readback rendering,
    2. Same HUD blueprint mounted concurrently at two interactive viewport sizes alongside a Studio 3D viewport and an independent App surface,
    3. Live hot-reload arriving mid-pointer drag and mid-keyboard/IME input without dangling captures or corrupted state,
    4. Mod sandbox quota quarantine and clean rollback to last good state,
    5. HDR surface format + multi-seat HUD input/focus composition,
    6. Rejected document save leaving its confirmation modal open until the host accepts a later request and writes back `extern` state,
    7. Dual-Inspector multi-document stress (`T09`): pinned Document A + following Document B with Chinese IME search, multi-tag selection, page switch, undo remove, mid-exit overlay reopen, document switch, stale async response delivery, per-pane wake isolation (shadowed local override does not spuriously wake), and post-idle rest,
    8. End-to-end `ProfilerSink` frame span coverage across `flush` / `layout` / `extract` / `prepare` / `record`.
- **Thin `fret` Umbrella Facade Crate (`crates/fret/`) & Pre-1.0 API Stability Gate**:
  - Add a thin `fret` workspace crate (`crates/fret/`) with additive feature flags (`core`, `data`, `base`, `render`, `wgpu`, `host`, `a11y`, `canvas`, `inspector`, `devtools`, `source`) re-exporting matching workspace crates under `fret::*` while keeping every underlying crate independently usable and hostless.
  - Register `crates/fret/` cleanly in `tools/check_boundaries.py` and `tools/check_package.py` (verifying `.crate` archive packaging).
  - Audit workspace-wide cross-crate public structs for `#[non_exhaustive]` + `Default` or private-field builder protection and add `trybuild` `compile_fail` boundary guards locking non-exhaustive evolution.
- **Workbench Dogfooding (`crates/fret-host/examples/editor/`)**:
  - Migrate `examples/editor` onto `fret-core`'s promoted `EditHistory` (`SaveTicket`), `KeymapBindingToken`, and single-source `CommandDescriptor` projection so zero duplicate workbench glue remains.
