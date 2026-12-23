# Plan 66: High-Craft Micro-Interactions & Motion Physics (Sonner Toast, Vaul Drawer/Sheet & FLIP Indicators)

- **Status**: Completed
- **Goal**: Elevate Fret's core interactive feedback, edge overlays, and selection switches to match and exceed best-in-class frontend craft (`Sonner`, `Vaul`, `Radix`/`Base UI`) while paying down underlying swipe, toast-slot, and projection technical debt first.

---

## Tech-Debt & Missing-Abstraction Prerequisites (Wave 0)

Before adding new visual polish, refactor two shared P1 abstractions:
1. **Unified Swipe Release Sample Contract (`crates/fret-base/src/controls/layers/swipe.rs`, `crates/fret-base/src/controls/pointer_lease.rs`, `crates/fret-core/src/behaviors/motion/spring.rs`)**:
   - Currently `route_swipe` only emits a release sample when a gesture crosses the dismiss threshold; `ToastViewport` and edge `Drawer`/`Sheet` separately reconstruct rebound and fly-out velocity.
   - Refactor `route_swipe` to return a complete release sample (`offset`, `velocity`, `direction`, `cancelled`, `seat`) on every pointer release/cancel, and wire `DragSpring::track` / `DragSpring::release` + `rubber_band` as the single physics engine shared by dismiss fly-out, snap-point settling, and vetoed rebound.
2. **Typed Toast Slot Depth & Module Split (`crates/fret-base/src/controls/toasts.rs`)**:
   - Eliminate the string round-trip where retained toast slots read `"data-stack-depth"` back from projected state attributes and parse it back into a `usize`; store typed `stack_depth` directly on `RetainedSlot`.
   - Split `Meter` out of `toasts.rs` into its own focused module (`crates/fret-base/src/controls/meter.rs`) so toast queue, slot retention, and timer logic stay clean and cohesive.

---

## Architecture & Disjoint Parallel Waves

### Wave 1A (`P66-W1A`): Sonner-Grade `ToastViewport`
- **Owned files**: `crates/fret-base/src/controls/toasts.rs` (plus split `meter.rs`), `registries/fret-ui-app/src/components/toast.fret`.
- **Headless**:
  - Project continuous stack depth (`scale`, `y_offset`, `opacity`) for collapsed stacks using typed `RetainedSlot` depth; fan out smoothly by measured card heights on hover or focus-within; retain exiting slots until exit settles.
  - Add host-side in-place promise settlement by `ToastId` (`loading` → `success` / `error`) preserving card identity, resetting auto-dismiss duration, announcing live status once, and ignoring stale settlements after dismissal.
  - Drive swipe fly-out and rebound directly from the unified Wave 0 release sample (`DragSpring`) from current offset and velocity.
- **App Skin (`toast.fret`)**:
  - Switch default toast cards from `.Info` blue-tinted background to crisp monochrome Zinc surface (`$AppTokens.surface.elevated` + `$AppTokens.border.default`), reserving colored tints for explicit semantic variants (`.Success`, `.Warning`, `.Danger`, `.Info`).
  - Stack collapsed toast slots in an overlapping depth-scaled Sonner deck that expands seamlessly on hover/focus-within (while keeping an accessible expand toggle).
- **Acceptance**: Conformance tests for mid-stack dismiss while expanded, pointer capture loss / finger switch, duplicate & stale promise settlement, focus restoration, warmed zero-alloc ticks, `WakeDemand::Parked` at rest, and RTX 4090 visual inspection across Light / Dark / High Contrast / RTL / 2x text.

### Wave 1B (`P66-W1B`): Vaul-Grade Interactive `Drawer` / `Sheet`
- **Owned files**: `crates/fret-base/src/controls/layers/{mod.rs,input.rs,presentation.rs,projection.rs}`, `registries/fret-ui-app/src/components/edge_overlays.fret`.
- **Headless**:
  - Add optional bounded, sorted `snap_points` (e.g. `[0.4, 0.85, 1.0]`) to edge overlays (`Drawer`/`Sheet`), supporting slow-drag nearest snap and fast-fling directional snap with velocity continuity via `DragSpring::track`/`release`.
  - Apply `rubber_band` resistance past the maximum open extent instead of hard-clamping offset at `0.0`.
  - Preserve `PointerLease` + gesture arena handoff from inner `scroll_view` and keep `DismissIntent` vetoed rebounds springing smoothly back from current offset & release velocity to the accepted snap point.
- **App Skin (`edge_overlays.fret`)**:
  - Refine grab handle ergonomics, tactile edge border/elevation, and continuous scrim opacity curve tied to real drag progress.
- **Acceptance**: Conformance tests for reverse-axis rubber-band, inner scroll handoff, mid-rebound re-grab interruption, controlled dismiss veto, snap-point selection, RTL left/right edges, `WakeDemand::Parked`, and RTX 4090 captures.

### Wave 1C (`P66-W1C`): Declarative FLIP Sliding Indicators (`Tabs`, `SegmentedControl`)
- **Owned files**: `crates/fret-base/src/controls/tabs.rs`, `crates/fret-base/src/runtime/tabs.rs`, `crates/fret-core/src/behaviors/motion/flip.rs`, `registries/fret-ui-app/src/components/{tabs,segmented_control}.fret`.
- **Implementation**:
  - Upgrade `@fret_ui/app::SegmentedControl` and `@fret_ui/app::Tabs` (`.Segmented` variant) so the actual active pill surface glides via declarative keyed `@flip(key: "selection", ...)` with `.redraw` and `.spring(...)` physics (single motion writer — `PaintFlip::publish` already yields to declarative FLIP nodes).
  - Keep `.Underline` and custom `indicator` slots driven cleanly by the existing measurement path with zero duplicate writers.
- **Acceptance**: Rapid tab switches, varying label widths, horizontal/vertical scroll containers, RTL, high-contrast, reduced-motion instant snap, warmed zero-alloc regression test, and RTX 4090 visual verification.
