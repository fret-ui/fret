# Plan 79: Dynamic Variable-Height Virtualization (TanStack Virtual Parity)

## Status

- **Priority**: P1
- **Status**: Completed (Merged to main)
- **Scope**: Upgrade Fret's hostless `@virtual` runtime (`fret-data`), `TreeView` & `Collection` controllers (`fret-base`), AccessKit virtual viewport projection (`fret-a11y` & `fret-host`), and `@fret_ui/{app,studio}` components to TanStack Virtual parity for dynamic variable-height rows — with zero `@fret(1)` grammar or `.fretb` binary ABI changes, single-frame convergence, `0px` upward scroll anchor shift, and `0 B` steady-state scroll allocations.
- **Authoritative References**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [`@fret(1)` Language Spec](../fret-language-spec.md), [Package & Binary ABI Spec](../fret-pkg-abi-spec.md), [Component Craft Standards](../component-craft-standards.md)

## Problem Statement

Prior to Plan 79, Fret had foundational virtualization pieces (`VirtualAxis`/`SegmentTree`, `VirtualAxisSize::Estimated`, `WindowGeometry` measurement + `PendingAnchor`, and `fret_a11y::VirtualWindows`), but six concrete gaps prevented TanStack Virtual parity for variable-height lists, consoles, trees, and rich pickers:

1. **Multi-frame measurement latency & 1-frame upward jump (G79-1)**: `MountedBundle::has_pending_container_feedback` checked only `@container` scopes (ignoring `@virtual` measurement feedback), `WindowGeometry` deferred `compensate_prepend_f64` to the next layout revision (`pending.layout != sample.layout`), and `SurfaceFrame::step` ran `settle_container_metrics` with a no-op feedback hook — causing 2–3 frame convergence latency and visible jumps when scrolling upward into unmeasured taller rows.
2. **Cache complexity, 4-window eviction cliff & scroll-path churn (G79-2)**: `WindowGeometry` stored measurements in `BTreeMap<usize, MeasuredRow>` + `Vec<(usize, f64)>` with `O(M)` linear `rebuild_adjustments()`, a `4 * budget.rows` eviction cliff, `O(log N * log M)` nested binary search in `sample_reading`, and `O(M)` `oracle.index_of` key re-resolution + full geometry clones on every scroll-only `set_virtual_adapter` slide.
3. **Missing `VirtualRowSize::Estimated(f32)` & live re-measurement (G79-3)**: `KeyedVecAdapter` only supported `Fixed` and pre-computed `Measured(Arc<[f32]>)`; `VirtualWindowSnapshot` had no opt-in live re-measurement when a provider supplied initial row hints.
4. **`TreeView` fixed-height lock & `O(R)` axis rebuilds (G79-4)**: `TreeView` forced `style.h = Fixed(height)` on every pooled row root and rebuilt `OnceLock<Option<Arc<VirtualAxis>>>` from scratch on every height change.
5. **Unwired AccessKit `@virtual` bridge & zero-bound stubs (G79-5)**: `fret-host` left `publish_virtual_viewports` as an empty no-op and `fret-a11y` emitted unrealized `WindowItem::stub` nodes with zero bounds.
6. **Registry row-height locks & missing `VirtualList<T>` (G79-6)**: `@fret_ui/app` had no general `VirtualList<T>` primitive, and virtualized `Select`, `Combobox`, `Autocomplete`, `CommandPalette`, `DataTable`, and Studio `LogConsole` / `DataTable` / `TreeOutliner` locked rows to fixed single-line heights.

## Architecture & Deliverables

### Layer 1: `crates/fret-data` — Single-Frame Variable-Height Runtime & `0 B` `MeasuredExtentIndex`
- **`MeasuredExtentIndex` (`crates/fret-data/src/patch/virtual_adapter/extent_index.rs`)**:
  - Flat slab-backed two-level chunked sparse prefix-sum index (`BLOCK_CAP = 64`) with a Fenwick tree over chunk delta totals and recycled slab slot free-list.
  - `O(log M)` point `upsert` and `prefix_delta`, single-pass `O(log M)` Fenwick binary-lifting `index_at_offset`, in-place `evict_farthest` without releasing slab capacity, and `0 B` steady-state allocations.
  - Default retention cap raised to `DEFAULT_MEASURED_CAPACITY = 4096` (configurable via `BundleMountOptions::with_virtual_measured_capacity(usize)`).
- **Adapter Seams (`crates/fret-data/src/patch/virtual_adapter.rs` & `window.rs`)**:
  - Added `VirtualRowSize::Estimated(f32)` for intrinsic variable-height measurement on `KeyedVecAdapter` and eager `VirtualAdapterSnapshot`.
  - Separated `order_revision` from scroll-only `revision` (`VirtualAdapterSnapshot::with_order_revision`, `VirtualWindowSnapshot::with_order_revision`, automatic in `KeyedVecAdapter::set_visible`) and added `GeometryUpdate::ReuseInPlace` in `reload/window.rs` so scroll-only slides skip `O(M)` `oracle.index_of` calls and reuse `MeasuredExtentIndex` in place (`0 B` alloc).
  - Added opt-in `VirtualWindowSnapshot::with_live_remeasure(bool)` so mounted `Estimated` rows with provider hints re-measure dynamically when content changes.
- **Same-Frame Convergence & Atomic `0px` Upward Scroll Anchoring (`virtual_window.rs`, `queries.rs`, `frame.rs`)**:
  - Added `WindowGeometry::has_pending_measurement_feedback` / `MountedBundle::has_pending_virtual_feedback` (capped at `<= 2` feedback passes per frame with `0.25px` epsilon for guaranteed `WakeDemand::Parked`) and wired it into `MountedBundle::has_pending_container_feedback` (while keeping `dirty.rs` structural reload checks isolated to `@container` queries).
  - Updated `SurfaceFrame::step` to run `settle_layout_with_feedback` over mounts so single-call embedded/headless frames converge variable heights atomically.
  - Applied `compensate_prepend_f64` immediately in the same feedback pass (retaining an `awaiting_limit` anchor only when the target exceeds a stale pre-layout `scroll_limit` so pass 2 finishes it inside the same frame), preserving active `ScrollMode::Wheel` glide inertia and skipping held drag leases.
- **Zero-Alloc Inspection Seam (`inspection.rs`, `reconcile.rs`)**:
  - Added `VirtualViewportSummary<'a>` (private fields + zero-alloc accessors: `container`, `adapter`, `total_count`, `visible`, `mounted_row_count`, `visit_mounted_rows`, `row_node`, `row_key`, `item_rect`, `is_virtual_row_node`) and `visit_virtual_viewports` on both `MountedBundle` and `MountedBlueprint`.

### Layer 2: `crates/fret-base` (`TreeView` + `Collection`) & `crates/fret-compiler`
- **`TreeView` (`crates/fret-base/src/controls/tree_view/{mod.rs, model.rs, row_pool.rs, pool_reload.rs, input.rs}`)**:
  - Added `PropSpec::new("variable-row-height", PropType::Bool)` (and typecheck support in `crates/fret-compiler/src/typecheck/nodes.rs`).
  - Replaced `OnceLock<Option<Arc<VirtualAxis>>>` with a directly owned `axis_cache: Option<VirtualAxis>` mutated in-place via `VirtualAxis::resize(idx, h)` in `O(log R)`.
  - Released pooled row root `style.h` to intrinsic `.fit` / authored `clamp(..., .fit, .unbounded)` in variable-height mode (without unconsumed resize-observer accumulation), measuring `local_bounds` post-layout, capturing/restoring `ReadingAnchor`, and applying `compensate_prepend_f64` within the same frame's layout-feedback pass (`<= 2` passes per frame epoch, `0.25px` epsilon).
- **`Collection` (`crates/fret-base/src/controls/collection/virtual_window.rs`)**:
  - Deferred/re-settled reveal scrolling whenever a newly bound or dirty virtual row has pending variable-height layout so keyboard navigation never clips the bottom edge of tall items across popup or inline scroll viewports.
- **DSL Lint Ratchet (`crates/fret-compiler/src/typecheck/lints/craft.rs`)**:
  - Extended `fixed_virtual_row_extent` to warn on fixed `dp`/`px` literal `estimated_extent` or fixed literal row `h:` inside `VirtualList` `fill item`.

### Layer 3: `crates/fret-a11y` & `crates/fret-host`
- **`fret-a11y` (`crates/fret-a11y/src/virtual_viewport.rs`)**:
  - Added `pub estimated_bounds: Option<fret_render::Rect>` (`#[non_exhaustive]` + `Default` + `VirtualItem::new` + `with_estimated_bounds`), projecting non-zero spatial bounds onto unrealized `WindowItem::stub` nodes and propagating geometry dirtiness whenever measured heights shift stub offsets.
- **`fret-host` (`crates/fret-host/src/{live_mount.rs, shell/mounts.rs, shell/window.rs, shell/docking.rs}`)**:
  - Added `HostedSurface::publish_mounted_virtual_viewports(&self, bridge: &mut Accessibility)` (plus blueprint/bundle helpers) and wired automatic `@virtual` viewport publication into both window and docked accessibility updates prior to `HostApp::publish_virtual_viewports`.

### Layer 4: Component Adoption (`registries/fret-ui-{app,studio}` + Byte-for-Byte Asset Mirrors)
- **`@fret_ui/app`**:
  - New `VirtualList<T>` (`registries/fret-ui-app/src/components/virtual_list.fret`, exported in `index.fret`) with `rem`-based default `estimated_extent: Length = 2.5rem`, `scroll_bounce`, `item`/`empty`/`loading` slots, focus-visible outline, and RTL/2x scaling safety.
  - Opt-in `variable_height: Bool = false` and `rich_adapter: VirtualAdapter<ChoiceGroupItem>? = null` on `Select`, `Combobox`, and `Autocomplete` (restoring `icon` & wrapping `description` in virtualized mode while preserving `ChoiceItem`'s 3-field ABI).
  - Opt-in `variable_height: Bool = false` on `CommandPalette` (unlocking intrinsic height and `compact_secondary: false` inside `@virtual`).
  - Opt-in `variable_row_height: Bool = false` on `DataTable` (unlocking wrapped multi-line cells inside `@virtual`).
- **`@fret_ui/studio`**:
  - Opt-in `wrap_rows: Bool = false` on `LogConsole` (unlocking multi-line wrapped log messages and inline `entry.detail` inside `@virtual`).
  - Opt-in `wrap_cells: Bool = false` on Studio `DataTable`.
  - Opt-in `variable_row_height: Bool = false` on `TreeOutliner` forwarded to `headless::TreeView`.

## Acceptance Criteria

1. Single-frame convergence: mounting `VirtualRowSize::Estimated` with varying intrinsic row heights and running `SurfaceFrame::step` once converges `local_bounds`, `scroll_limit`, zero overlap, and `WakeDemand::Parked` on Frame 1.
2. Upward scroll anchor: scrolling up into unmeasured taller rows keeps the visible anchor row's `visual_bounds.y` shift at `0.0px` on the first frame, and shifts active `ScrollMode::Wheel` glide targets smoothly without canceling glide inertia.
3. Scale & allocation budgets: 100k-item `KeyedVecAdapter` (`Estimated`) allocates `0 B` in steady-state scroll/update paths, performs `0` `oracle.index_of` calls on scroll-only `order_revision` slides, and retains `4096` measured heights without a 4-window cliff.
4. `TreeView` variable-row-height auto-measures intrinsic pooled rows, resizes `VirtualAxis` in `O(log R)` in place, and anchors upward scroll shifts cleanly; `Collection` reveals tall virtualized rows without bottom-edge clipping.
5. `HostedSurface` auto-publishes `@virtual` viewports into `fret-a11y` with non-zero stub bounds that update when rows measure taller.
6. All `@fret_ui/app` and `@fret_ui/studio` libraries compile cleanly, format cleanly under `fret fmt`, and match byte-for-byte in `kits/fret-ui-assets/assets/`.
