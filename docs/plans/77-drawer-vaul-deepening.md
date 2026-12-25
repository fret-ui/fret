# Plan 77: Drawer Vaul-Grade Deepening

## Status

- **Priority**: P1
- **Status**: Completed (Merged to main)
- **Scope**: Upgrade Fret's headless `Drawer` / `Sheet` engine (`fret-core`, `fret-base`, `fret-compiler`) and `@fret_ui/app` `Drawer*` / `Sheet*` primitives to Vaul-grade tactile depth — controlled `active_snap_point` + half-height viewport clip sync, non-modal background interaction, `handle_only` drag restriction, optional `should_scale_background` compositor transform, nested drawer stack retreat, and Apple Sheet deceleration curves — while preserving the frozen `@fret(1)` language/ABI, `0 B` steady-state allocations, `WakeDemand::Parked`, CPU/GPU `DrawList` parity, and 100% backwards compatibility with existing `Drawer*`, `Sheet*`, and legacy facades.
- **Authoritative References**: [Compound Primitives Roadmap](../compound-primitives-roadmap.md), [ADR-0027 (Compound Primitives)](../adr/0027-compound-primitives-over-frozen-v1.md), [ADR-0012](../adr/0012-skin-agnostic-controls.md), [Core Contracts](../contracts.md), [Component Craft Standards](../component-craft-standards.md)

## Problem Statement

Prior to Plan 77, Fret's `Drawer` and `Sheet` overlays supported basic swipe-to-dismiss and uncontrolled snap points, leaving five tactile and behavioral gaps compared to Vaul and Base UI drawers:

1. **Uncontrolled snap points and clipped half-height scrolling**: `SnapPoints` lacked a controlled `active_snap_point` port, and resting at a partial snap fraction (`s < 1.0`) shifted full-height `content` off-screen so bottom items and `DrawerFooter` inside the inner `scroll_view` were unreachable.
2. **Always-modal edge overlays**: `Drawer` and `Sheet` hardcoded `modal = true`, blocking background click-through, wheel scrolling, and non-modal inspector/tray workflows, and gating swipe on `top_modal`.
3. **No handle-only drag restriction**: Body drags competed with inner `Slider`, `DragNumber`, canvas, or text selection gestures whenever swipe was enabled.
4. **No background scaling effect**: Opening a drawer could dim via scrim/blur but lacked Apple Sheet / Vaul `should_scale_background` surface scaling, rounded corner clipping, and drag-linked interpolation.
5. **No nested drawer retreat**: Stacked drawers painted flat on top of each other without continuous depth-linked scale/peek retreat or drag-linked pull-forward.

## Architecture & Deliverables

### Seam 1: `fret-core` Additive Backdrop Compositing (`Layer` + `paint.rs`)
- **Additive `#[non_exhaustive]` `Layer` fields** (`crates/fret-core/src/behaviors/layers.rs`, `opening.rs`):
  - `backdrop_scale: f32` (default `1.0`), `backdrop_offset: [f32; 2]` (default `[0.0, 0.0]`), `backdrop_radius: f32` (default `0.0`), and `backdrop_fill: Color` (default `Color::TRANSPARENT`).
  - Zero overhead and byte-for-byte `DrawList` fingerprint parity when `backdrop_scale == 1.0` or under `reduced_motion`.
- **Compositor wrapping (`crates/fret-core/src/paint.rs`, `paint/damage.rs`)**:
  - Aggregates active scaling modals per `extent` (`None` for surface root `[0..root_end)` before `surface_layers`, or `Some(panel)` for `PortalModal::Local`), choosing the strongest attenuation so dragging an inner nested modal does not un-scale an outer scaling modal.
  - Emits backing `SdfQuad` (tagged with `PaintKey::Backdrop`), directional origin-aligned `PushTransform(SnapMode::Preserve)`, and rounded `PushClip(ClipShape::Box)`, popped cleanly via `PaintScope` before `surface_layers` paint.

### Seam 2: `fret-base` Vaul-Grade Headless Drawer Engine (`controls/layers/*`, `runtime.rs`, `runtime/transaction.rs`)
- **Controlled `active-snap-point` secondary `ValuePort`**:
  - `EDGE_PORTS` keeps `OPEN` at index 0 (`ControlSpec::value_port()` invariant) and adds `ACTIVE_SNAP_POINT` (`PortPhase::Value`, `PortKind::Number`, `default-snap-point`, `active_snap_point_change`).
  - Mirrors `Collection::open_port` with `settle_layer_snap_request` across both source and `.fretb` bundle mounts, supporting uncontrolled, two-way `<=>`, one-way controlled + `active_snap_point_change`, and read-only rebound with `C^1` velocity-preserving mid-flight retargeting (`retarget_spring_c1`) and Vaul velocity projection (`400 px/s` step threshold, `2000 px/s` fast fling).
- **Half-height viewport clip sync (`drawer_viewport` + `LayoutOverride`)**:
  - Optional internal `drawer_viewport` part (`PartPlacement::DescendantOf("content")`, zero Mod ABI churn) with zero-alloc scrollable-descendant fallback for custom/legacy drawers.
  - At rest on `s < 1.0`, locks `content`'s single-slot extent (`E_full`) to prevent Zeno feedback loops and caps `scroll_viewport` to the exact visible extent `H_vis` (plus leading margin for non-reversed `Top`/`Left` custom drawers), recalculating `scroll_limit` once on settle.
  - Clears viewport cap immediately on swipe claim (`0` blank void dragging up from `0.5 -> 1.0`, `0` per-frame relayouts during drag) and resets all overrides on viewport resize, `s == 1.0`, close, or retirement.
- **Non-modal `modal: false`**:
  - Maps non-modal `Drawer`/`Sheet` to `LayerKind::Popover` with `occlude = false`, `safe_corridor = false`, `ClickThroughOutsidePress`, `0.0` edge gap/margin, `!at_edge()` anchor-detachment guards, non-modal defaults (`dismiss_on_backdrop = false`, `dismiss_on_blur = false` unless explicitly authored), and `!tree.layer_dismissal_blocked(surface, content)` swipe gating.
- **`handle_only: Bool`**:
  - Strictly restricts swipe initiation and `set_touch_drag` to the `HANDLE` subtree for Mouse, Pen, and Touch; updates `layer_has_exit` so a modal drawer without `HANDLE` cannot trap the user; projects `data-handle-only`.
- **`should_scale_background: Bool`**:
  - Drives smooth `ValueSmoother` (`response = 0.32`) backdrop presence on modal drawers (suppressed under `reduced_motion`, high contrast, or `modal: false`), linearly linked to swipe drag progress.
- **Nested drawer retreat (`sync_nested_drawer_retreat`)**:
  - Collects live same-physical-side `Drawer` stacks in a stack-allocated `SmallVec` (`0 B` heap alloc), computing continuous drag-linked effective depth `d_eff = max(0, depth - frontmost_drag_progress)`, applying paint-only `set_paint_transform` (`scale = clamp(1 - 0.05 * d_eff, 0.80, 1.0)`, `peek = min(14 * d_eff, 42)` opposite the physical edge), projecting `data-nested-depth` and `data-nested-swiping`, and parking cleanly on settle.

### Seam 3: `@fret_ui/app` Primitives & Compiler Contract
- **`crates/fret-compiler/src/typecheck/nodes.rs`**: Registers `handle_only`, `should_scale_background`, `active_snap_point`, and `active_snap_point_change` on `Controller::Overlay`.
- **`registries/fret-ui-app/src/components/edge_overlays.fret`** (+ exact mirror in `kits/fret-ui-assets/assets/fret-ui-app/src/components/edge_overlays.fret`):
  - Applies Apple Sheet deceleration curve `.cubic_bezier(0.32, 0.72, 0.0, 1.0)` on drawer enter/exit motion while preserving Sheet motion untouched.
  - Tags `EdgeDrawerPanel`'s `scroll_view` with `as part drawer_viewport` (non-exported) and wires `active_snap_point`, `active_snap_point_change`, `modal`, `handle_only`, and `should_scale_background` into `DrawerRoot`/`Drawer` (and `active_snap_point`/`modal`/`handle_only` into `SheetRoot`/`Sheet`) with zero breaking changes to existing props or exported parts.

### Seam 4: Verification Suites
- `crates/fret-core/src/paint/verify/tests/overlays.rs`: Core backdrop scaling, nested modal aggregation, `reduced_motion` suppression, no-op fingerprint parity, and `PortalModal::Local` panel scoping.
- `crates/fret-base/tests/controls/drawer_vaul.rs`: Comprehensive headless suite covering all 5 Vaul capabilities, 60Hz/120Hz invariance, `C^1` mid-flight reversal, `WakeDemand::Parked`, `0 B` steady-state allocations, source & `.fretb` bundle parity, resize/RTL/`reduced_motion`, and veto/rebound recovery.
- `kits/fret-ui-assets/tests/gpu_goldens/drawer_vaul.rs`: Real-GPU RTX 4090 visual verification including a 6-frame filmstrip capture (`FRET_P77_CAPTURE_DIR`) plus backdrop scale, half-height snap scrolling, non-modal click-through, `handle_only` inner slider, and nested drawer stacking.

## Acceptance Criteria

1. All existing `fret-core`, `fret-base` (`compound_overlays`, `family3`, `waves`, `control_catalog_parity`), and `@fret_ui/app` tests pass with zero regressions.
2. Controlled `active_snap_point` (two-way, one-way + event, read-only rebound, programmatic `C^1` retarget) and half-height viewport clip sync work identically in source and `.fretb` bundle mounts with zero blank void on upward drag and zero Zeno loop on resize.
3. Non-modal drawers allow background clicks, focus, and wheel scrolling while supporting swipe dismissal, Escape, and blocking when a modal opens above them.
4. `handle_only: true` prevents body drags from hijacking inner `Slider`/scrollable content across Mouse, Pen, and Touch while allowing full handle dragging.
5. `should_scale_background` and nested drawer retreat run at `0 B` steady-state, converge deterministically across 60Hz/120Hz to `WakeDemand::Parked`, and cleanly suppress motion under `reduced_motion` / high contrast.
