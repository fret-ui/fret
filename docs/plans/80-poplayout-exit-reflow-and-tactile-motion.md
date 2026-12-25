# Plan 80: `popLayout` Exit Reflow, Interruptible Velocity, Three-Tier Tactile Motion Tokens & 6-Frame Kinematics Verification

- **Status**: Completed (Merged to main)
- **Date**: 2026-12-25
- **Frozen Spec Compatibility**: Zero `@fret(1)` DSL grammar changes and zero `.fretb`/`.fretpak` binary ABI changes (`v1.0-final` unchanged). `#![forbid(unsafe_code)]`, `0 B` continuous per-frame allocations, deterministic `WakeDemand::Parked`, CPU/GPU `DrawList` parity.

## Summary

Brings Framer Motion `popLayout` exit reflow, SwiftUI/Motion perceptual spring authoring, lossless $C^1$ velocity-continuous interruption, and three-tier tactile motion tokens across `fret-core`, `fret-data`, `fret-base`, `fret-compiler`, and all three official UI registries (`@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`).

## Architecture & Implemented Seams

### 1. `fret-core` — Springs, Unified Rubber-Band, `popLayout` Detachment & Parent-Shrink Compensation
- **Perceptual & physics spring helpers (`crates/fret-core/src/behaviors/motion/spring.rs`, `easing.rs`)**:
  - `bounce_to_damping_ratio`, `overdamped_freq_scale`, `SpringSpec::{from_visual_duration_bounce, from_stiffness_damping_mass, to_curve, to_transition}`, `SpringState::{from_visual_duration, from_stiffness_damping_mass}`, `DragSpringConfig::from_visual_duration`, and `Curve::spring_from_visual_duration`.
  - `DragSpring::{from_motion, retarget, track_bounded}` and `DragSpring2D::{from_motion, retarget, track_bounded}` with live-velocity preservation across mid-flight `retarget` / `release`.
  - `IOS_RUBBER_BAND_CONSTANT`, `USE_GESTURE_RUBBER_BAND_CONSTANT`, `rubber_band_inverse`, `rubber_band_if_out_of_bounds`, and `rubber_band_2d`.
- **Monotone timed curve & FLIP retargeting (`curve.rs`, `flip.rs`)**:
  - Bounds same-direction Hermite carry tangents on monotonic `CubicBezier` curves so rapid mid-flight retargets never overshoot while preserving exact $C^1$ tangents on reversals.
  - Clamps critically/overdamped (`damping >= 1.0`) spring FLIP retarget velocity via `shared_spring_velocity` and preserves spring specs across `PaintFlip` resizes.
- **`popLayout` exit snapshots & parent-shrink compensation (`tree/exit.rs`, `layout.rs`, `spatial.rs`, `paint.rs`)**:
  - `UiTree::begin_pop_layout_exit` and `UiTree::begin_pop_layout_branch_exit` freeze live FLIP-shifted exit bounds, retire subtree FLIP tracks, detach exiting nodes from Taffy on Frame 0, and record scroll-compensated `PopLayoutAnchor`s.
  - `UiTree::compensate_pop_layout_exits` adjusts pinned exit boxes after layout and scroll reclamping.
  - `publish_layout` snapshots pre-pass `@flip` parent surface origins into a reusable scratch buffer (`0 B` steady-state) so shrinking bottom-/center-anchored containers neither trigger false reverse FLIPs on stationary siblings nor miss genuine screen displacement when end items pop out.
  - `PaintOrder::refresh` sorts exiting snapshot roots behind surviving siblings at equal `z_index`, and `spatial.rs` isolates exiting snapshot roots from ancestor `@flip` transforms.
- **Collision-resolved `data-side` popup micro-slide & warm tooltip handoff (`layers.rs`, `timeline.rs`, `player.rs`, `spatial.rs`)**:
  - Added `Layer::entrance_slide_px` (default `0.0`) sampled along the collision-resolved `PlacementSide` during active entrance/exit timelines (`0.0` at rest, disabled under `reduced_motion` and `data-instant`).
  - Enabled `data-instant="group"` to snap outgoing exit timelines as well as incoming entrances.

### 2. `fret-data` & `fret-compiler` — Keyed Loop `RowExit` & `E212` Guidance
- `RowExit::start` (`crates/fret-data/src/runtime/mount/reload/commit.rs`) delegates to `UiTree::begin_pop_layout_branch_exit`, ensuring two-layer keyed loops (outer `@flip` + inner `phase: .exit`) freeze live bounds and reflow siblings on Frame 0 in both full and scoped reloads.
- Enriched `E212` diagnostic guidance in `crates/fret-compiler/src/typecheck/body/directives.rs` to point authors directly to the two-layer `popLayout` pattern without altering frozen v1 ABI rules.

### 3. `fret-base` — `ToastViewport`, `Disclosure`, Popup Micro-Slide & Warm Tooltip Handoff
- **`ToastViewport` (`crates/fret-base/src/controls/toasts.rs`)**: Decoupled `RetainedSlot::deferred` (hover-reflow pause) from `RetainedSlot::exit` (`begin_pop_layout_exit`), freeing `stack_depth`, grid rows, and stack spacing on Frame 0 for non-deferred dismisses while preserving hover anti-misclick hold; replaced synthetic 8ms release tracking with `DragSpring::from_motion`.
- **`Disclosure` (`crates/fret-base/src/controls/disclosure.rs`)**: Replaced linear `progress` + cubic ease-out `Reveal` with critically damped `SpringState` (`from_visual_duration(duration, 0.0)`) plus piecewise $C^1$ `open_from` visible-pixel anchoring so mid-flight reversals preserve velocity and never jump even when natural extent changes.
- **Deduplicated rubber-band & spring retargeting (`layers/swipe.rs`, `carousel.rs`)**: Replaced ad-hoc inverse math and synthetic 1ms spring tracking with `rubber_band_inverse` and `DragSpring::from_motion`.
- **Popup micro-slide & warm tooltip handoff (`layers/{presentation,hover,projection}.rs`, `collection/popup.rs`)**: Set `entrance_slide_px` (`4.0` for `Popover`/`HoverCard`/collection popups, `3.0` for `Tooltip`) and stamped `data-instant="group"` on outgoing tooltip peers during `handoff_tooltip`.

### 4. Three-Tier Tactile Motion Tokens & Component Adoption (`@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`)
- Added additive `snappy` / `smooth` / `bouncy` spring response/damping tokens, `sheet_enter` / `sheet_exit`, and `press_scale` across `AppTokens.motion`, `StudioTokens.motion`, and `GameTokens.motion` (with `0ms` duration overrides and `press_scale = 1.0` in all three `high_contrast` themes, preserving positive spring responses so curves stay valid).
- Added `MotionTier`, `SpringTransformMotionSkin`, and `TactilePressMotionSkin` in `@fret_ui/app`'s `overlay_motion.fret`, upgraded `EdgeMotion` side sheets to Apple Sheet `cubic_bezier(0.32, 0.72, 0.0, 1.0)`, upgraded `Switch` thumb & `Accordion`/`Collapsible` chevrons to spring curves, removed the `TooltipProvider` animation bypass in `tooltip.fret`, and adopted two-layer `popLayout` across `TagInput`, Studio `DockTabBar` & `DataTable` filter chips, Studio `InspectorSection`, and Game `AuraStrip` & `ToastQueue`.
- Mirrored every edited `.fret` file byte-for-byte into `kits/fret-ui-assets/assets/` and verified with `fret-ui-assets --test parity`.

### 5. Verification & 6-Frame RTX 4090 Kinematics Harness
- Added unit and contract tests in `fret-core` (`drag_spring.rs`, `plan40_shared_flip.rs`), `fret-data` (`motion.rs`), and `fret-base` (`family5_disclosure_choices.rs`, `overlay_settlement.rs`, `desktop_ergonomics.rs`).
- Added standalone RTX 4090 6-frame kinematics suite `kits/fret-ui-assets/tests/gpu_goldens/plan80_motion_tactile.rs` verifying Frame-0 motion, $C^1$ mid-flight reversal continuity, 60 Hz vs 120 Hz invariance, `popLayout` sibling reflow & bottom-anchored parent-shrink compensation, `ToastViewport` immediate reflow vs hover hold, warm tooltip 0ms peer handoff, `0 B` continuous frame allocations, reduced-motion instant settle, and `WakeDemand::Parked`.
