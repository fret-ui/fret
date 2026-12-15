# Plan 24: Wave D14 — Fearless Missing-Abstraction Refactoring & Pre-1.0 Hygiene

> **Status**: Completed (Merged to `main` after full CI, RTX 4090 real-GPU parity/goldens, and 3 adversarial Codex Astra closure passes)
> **Scope**: 6 validated missing abstractions + 5 pre-1.0 platform, packaging, and cross-backend parity hygiene tracks, executed in 3 orthogonal parallel phases with **zero new ceremony crates**.
> **Non-Goals**: Do not introduce horizontal utility crates (`fret-common`, `fret-primitives`), do not collapse `fret-table` and `fret-grid` into one mega-widget, do not merge unrelated swipe/hover modules across layers/menus/tree views, and do not freeze an umbrella `fret` facade crate until `AppHost`, `CaptureRequest`, `EditHistory`, and `PointerLease` stabilize.

---

## Architecture & Phase Order

```mermaid
flowchart LR
    P1A["Phase 1 · D14-A\nPublicInterfaceModel\n(compiler + lsp + cli)"]
    P1B["Phase 1 · D14-B\nMountNodeTables +\nPriorOwnershipSnapshot +\nreload split + EventSnapshot"]
    P1C["Phase 1 · D14-C\nStaged Host Input +\nImeHandoff/EnvSync +\nFsAssetProvider/X11/Bevy"]
    P2D["Phase 2 · D14-D\nEditHistory + PointerLease +\nCaptureRequest + TypedProps +\nBaseRuntime Sub-Registries"]
    P2E["Phase 2 · D14-E\nAxisTransform + Kits Migration\n(canvas, table, grid,\ngraph, timeline)"]
    P2F["Phase 2 · D14-F\nInspectorSession +\nColorPickerSession + AppHost\nDogfood + 1 MiB Stack Gate"]
    P3G["Phase 3 · D14-G\nPackaging Seams +\nCross-Backend DrawList\nParity Matrix + Audit"]

    P1A --> P2D
    P1B --> P2D
    P1C --> P2D
    P2D --> P2E
    P2D --> P2F
    P2E --> P3G
    P2F --> P3G
```

---

## Phase 1 — Orthogonal Compiler, Runtime Mount & Host Input Foundations (3 Parallel Tracks)

### Track D14-A: Single Checked Public-Interface Model (`PublicInterfaceModel`)
- **Owned**: `crates/fret-compiler/src/{public_interface, library_api, semver_check, emit, typecheck/library_api, lib}.rs`, `kits/fret-lsp/src/`, `kits/fret-cli/src/api_check.rs`.
- **Problem**: `diff_app_abi`, `LibraryApiSnapshot`, default-expression fingerprinting, and LSP `RootProps` completion independently re-walk raw ASTs and formatted type strings, causing recurring truncation, scope, subpath-export, and wrapper-forwarding drift.
- **Target Contract**:
  1. Produce one post-typecheck `PublicInterfaceModel` in `fret-compiler` capturing public entries (including subpaths and re-export aliases), structured nominal/composite/union type graphs without 4096-byte string truncation, lexically scoped checked default-expression provenance, and multi-hop `forwarded_root` chains.
  2. Drive `semver_check` (`diff_app_abi`), `library_api` (`LibraryApiSnapshot` & `fret api-check`), and `kits/fret-lsp` completions/diagnostics directly from `PublicInterfaceModel`.
  3. Delete duplicated AST/string re-walkers across compiler and LSP while keeping `fret-compiler`, `fret-cli`, and `fret-lsp` tests 100% green.

### Track D14-B: `MountNodeTables`, `PriorOwnershipSnapshot`, `reload/` Modularization & `EventSnapshot`
- **Owned**: `crates/fret-data/src/runtime/mount/{mod, build, events, presentation_reload, reload/, row_pool, style/mod}.rs` and `crates/fret-data/tests/`.
- **Problem**: `reload.rs` exceeds 4,300 LOC across 4 interacting state machines; 14 per-node side tables are cleaned up manually across cold/full/scoped/presentation reload paths; `events::Image` acquires 6–8 separate `RwLock`s per event dispatch; fat debug stack frames block a 1 MiB Windows main-thread stack gate.
- **Target Contract**:
  1. Group per-node side tables into `MountNodeTables` with single-source `retain_live`, `remove_nodes`, and `clear_for_initial_publish`.
  2. Unify read-only `PriorOwnershipSnapshot` (package/module identity, instance/loop scopes, survivor slots, pre-mutation host attachment classification) shared by full reload, scoped reload, presentation reload, and `row_pool`.
  3. Split `reload.rs` into cohesive submodules (`reload/{mod, pipeline, prior, plan, commit, window, scoped}.rs`).
  4. Consolidate `events::Image`'s separate `RwLock` fields into a single `RwLock<EventSnapshot>`.
  5. Box or outline the largest debug stack frames in `mount/build` and `mount/reload` without adding steady-state per-frame heap allocations.

### Track D14-C: Staged Host Input Pipeline, `fret-driver` Seams & Platform/Concurrency Hygiene
- **Owned**: `crates/fret-driver/src/`, `crates/fret-host/src/shell/{driver/input/, files.rs, clipboard.rs}`, `crates/fret-host/src/hot_reload/fs.rs`, `bridges/fret-bevy/src/reflect.rs`.
- **Problem**: `shell/driver/input.rs` exceeds 4,200 LOC and duplicates modal-gate / IME-fence / pointer-capture invariants; IME handoff and window environment sync drift across `fret-host` and `fret-driver`; `FsAssetProvider::poll_changes` destructively drains changes (starving multi-pane subscribers), holds its lock across `Wake`, and performs blocking I/O on the UI thread; Linux X11 file-drop and clipboard hold locks across blocking round-trips or leak background workers; `bridges/fret-bevy` retains a deprecated `BevyReflect` alias and an unbounded raw-pointer global cache.
- **Target Contract**:
  1. Split `shell/driver/input.rs` into staged submodules (`input/{mod, decode, modal_fence, dock_router, file_drop, surface_dispatch}.rs`) with one modal-gate / cleanup fence.
  2. Extract shared `ImeHandoffSession` and window-level `EnvironmentSync` in `fret-driver` and consume them from `fret-host`.
  3. Upgrade `FsAssetProvider` to monotonic `change_epoch` + per-subscriber `AssetCursor`, invoke `Wake` outside internal locks, and keep blocking filesystem scans/reads off the UI thread.
  4. Fix Linux X11 `files.rs` stale-slot/worker teardown and `clipboard.rs` lock-before-roundtrip hazards.
  5. Remove `BevyReflect` compatibility alias and replace the raw-pointer global cache in `bridges/fret-bevy/src/reflect.rs` with bounded/safe ownership (`TypeId`/indexed or adapter-scoped cache).

---

## Phase 2 — Core Interaction Primitives, Kits Migration & Workbench Dogfooding (3 Parallel Tracks)

### Track D14-D: Core Primitives (`EditHistory`, `PointerLease`, `CaptureRequest`, `TypedProps`, `BaseRuntime` Sub-Registries)
- **Owned**: `crates/fret-core/src/`, `crates/fret-base/src/`.
- **Target Contract**:
  1. Move `EditHistory<T>` into `fret-core::behaviors::history` with an O(1) `VecDeque`-backed history cap.
  2. Promote `PointerLease` + `SlopDragLease` to public API and add zero-alloc `fret_core::input::edge_scroll::edge_scroll_velocity`.
  3. Consolidate overlapping `UiTree::capture_*pointer*` overloads into a single typed `#[non_exhaustive] CaptureRequest` seam.
  4. Add `TypedProps<F>` across all 15 `Behavior::configure` implementations; partition `BaseRuntime`'s family side tables into `NumberRuntime`, `MenuRuntime`, and `TabRuntime` sub-registries with `.retire_control`/`.cleanup_surface`; move the `DragNumber` input router into `controls/drag_number/input.rs`; route remaining single-shot commits through `commit_atomic_edit_with`; extract `VirtualFocusAnchor<K>` and `CachedEligibility<K>` into `fret-base/controls/collection`.

### Track D14-E: 1D `AxisTransform` & Domain Kits Migration
- **Owned**: `crates/fret-canvas/src/`, `kits/fret-{timeline, graph, table, grid}/src/`.
- **Target Contract**:
  1. Add `fret_canvas::panner::AxisTransform` and back `fret-timeline` pan/zoom/ticks with it (removing string-based Y-up tick sign workarounds).
  2. Migrate `fret-table`, `fret-grid`, `fret-graph`, and `fret-timeline` onto public `PointerLease`, `SlopDragLease`, `edge_scroll_velocity`, and `VirtualFocusAnchor<K>` (eliminating `Ctrl+Escape`/IME drag abort drift and per-tick dummy controller/graph heap allocations in `fret-graph`).
  3. Finish modularizing `kits/fret-table/src/mount.rs` (`mod`, `focus`, `keyboard`, `headers`, `gestures`).

### Track D14-F: Unified Inspector/Color Sessions, `AppHost` Dogfooding & 1 MiB Windows Stack Gate
- **Owned**: `crates/fret-inspector/src/`, `crates/fret-host/src/app/`, `crates/fret-host/examples/{editor, gallery}/`.
- **Target Contract**:
  1. Re-export `EditHistory` from `fret-core::behaviors::history` and remove hand-rolled O(N) history stacks in `examples/editor/vector.rs`.
  2. Ship `InspectorSession` and `ColorPickerSession` in `fret-inspector` absorbing `pending_axes` settlement, popover lifecycle, and eyedropper capture.
  3. Bring `AppHost` to full workbench parity (`with_dockspace_document`, `with_dock_chrome`, `textures`, `text_cache_mut`, `ActionContext::{clipboard, text}`) and dogfood it in `examples/editor` (joining smoke timer threads cleanly on `Drop`).
  4. Tighten `examples/editor/stack_gate.rs` from 2 MiB to **1 MiB** (Windows MSVC `main()` default) and delete the 8 MiB `with_workbench_stack` debug crutch.

---

## Phase 3 — Packaging Hygiene, Cross-Backend Parity Matrix & Closure Audit

### Track D14-G: Public Seam Cleanup & Cross-Backend DrawList Parity Matrix
- **Owned**: `crates/fret-devtools`, `kits/fret-{game, graph, timeline, test}`, `crates/fret-wgpu/tests/`, `ffi/fret-ffi/tests/`, `tools/check_boundaries.py`.
- **Target Contract**:
  1. Export `devtools_skin` behind `#[cfg(feature = "devtools")]`, expose domain tag specs cleanly on `fret-{game, graph, timeline}`, and eliminate cross-crate `#[path = "../../..."]` test/example escapes by moving shared test helpers into `fret-test`.
  2. Add a shared parameterized cross-backend DrawList pixel parity matrix verifying `fret-cpu`, `fret-wgpu`, and `ffi/fret-ffi` across indexed gradients, `bg_image`, 9-slice, premultiplied colors, mip/clamp, and HDR targets.
  3. Lock anti-regression ratchets into `tools/check_boundaries.py`, run an independent adversarial audit (Wave D14-I closure), verify full CI + real-GPU goldens with visual inspection, and merge cleanly to `main`.

---

## Acceptance Gates

- `cargo fmt --check` and `cargo clippy --locked --workspace --all-targets -- -D warnings` across root, `kits/`, `fuzz/`, `ffi/fret-ffi`, `ffi/fret-ffi/tests/gpu`, and `bridges/fret-bevy`.
- `RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps`.
- Full test pass across root workspace, `kits/`, `fuzz/` corpus, `ffi/fret-ffi`, `bridges/fret-bevy`, `examples/settings-starter`, and `site/wasm-demos` (`wasm32-unknown-unknown`).
- Real-GPU tests (`fret-wgpu::pixel_tests`, `vello_layer`, `ffi/fret-ffi/tests/gpu::packet`, and `fret-ui-assets::gpu_goldens` 52/52) + visual PNG inspection.
- `python3 tools/check_boundaries.py`, `python3 -m unittest tools/test_check_boundaries.py`, `python3 tools/check_docs.py`, and `kits/fret-fluent/tools/generate_cldr.py --check`.
