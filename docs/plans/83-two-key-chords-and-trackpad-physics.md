# Plan 83 — Two-Key Chord Router & Precision Trackpad Gesture Physics

Status: Completed (Merged to `main`; `@fret(1)` frozen `v1.0-final` ABI preserved; zero new `$env.*` slots or opcodes).

## 1. Two-Key Chord Router (VS Code `KeybindingService` / `tinykeys` Parity)

### Core Keymap & Conflict Diagnostics (`crates/fret-core/src/input/{keymap.rs, keymap/catalog.rs, keyboard.rs, keys.rs}`)
- **`ChordMissPolicy` & `ChordPolicy` (`#[non_exhaustive]` + `Default`)**:
  - `ChordMissPolicy::ConsumeAndReport` (default): an unmatched non-modifier second stroke cancels the armed prefix, consumes the keystroke (preventing leakage into text input or standalone bindings), and records `ChordFeedback::Unbound { prefix, second }`.
  - `ChordMissPolicy::FlushFallbackThenConsume`: immediately executes a live shorter fallback binding (when bound) and consumes the unmatched second stroke; otherwise reports `Unbound`.
  - `ChordMissPolicy::Replay`: cancels the armed prefix and replays the unmatched stroke through normal standalone shortcut and key routing (`tinykeys`-compatible).
  - Configurable `prefix_timeout` and `fallback_timeout` (default `1s` for backwards compatibility).
- **Modifier & Lock Key Guard (`keyboard.rs`, `keymap.rs`)**:
  - Replaced `stroke.key != KeyCode::Modifier` with `!stroke.key.is_modifier()` so `CapsLock` and `NumLock` never abort an in-progress chord.
- **Zero-Alloc Chord Storage & Status Projection**:
  - Replaced `Box<CommandContext>` per chord prefix with inline `CommandContext` inside `SmallVec<[PendingChord; 1]>` and in-place extension via shared-borrow probing.
  - Added `PendingKeyChord::write_label(&mut String, ShortcutPlatform)`, `UiTree::pending_chord_revision() -> u64`, `UiTree::pending_chord_feedback(surface, seat) -> Option<ChordFeedback<'_>>`, `UiTree::write_chord_status(...) -> bool`, and `UiTree::clear_chord_feedback(...)`.
  - Preserves `WakeDemand::OneShotDeadline` while a chord is armed and returns to `WakeDemand::Parked` once completed, cancelled, or expired (`0 B` steady-state).
- **Prefix-Shadow Conflict Diagnostics (`keymap/catalog.rs`)**:
  - Added `ShortcutConflictKind::{ExactDuplicate, PrefixShadow, BuiltinShadow}` and `ShortcutCatalog::conflicts_detailed(&self) -> Vec<DetailedShortcutConflict<'_>>` combining first-stroke modifier bucketing, prefix overlap, scope overlap (`overlaps`), and the bounded SAT `disjoint()` solver while keeping `conflicts()` backwards-compatible.

### Multi-Stroke Keybind Recording (`crates/fret-base/src/controls/input_capture.rs`)
- Added optional `max_strokes` (default `1`, `2` for two-key chords) and `chord_timeout_ms` (default `1500 ms`, clamped `100..=30_000 ms`) props to `headless::InputCapture` and `fret-compiler` (`typecheck/nodes.rs`).
- Recording two-key chords transitions `data-state` to `"capturing-chord"`, schedules a `WakeDemand::OneShotDeadline` timer (`WakeReason::ShortcutChord`), exposes `BaseRuntime::input_capture_pending_prefix`, ignores modifier/lock keys between strokes, commits space-separated `"<stroke1> <stroke2>"` on second stroke, and cancels cleanly on `Escape`, `Cancel`, blur, or timeout.

### Registry Components (`@fret_ui/app` & `@fret_ui/studio`)
- `registries/fret-ui-app/src/components/kbd.fret`:
  - Exported `active_chord_prefix: String? = null` context.
  - Added `active: Bool = false` prop and high-contrast `when active` highlight to `Kbd` / `KbdSkin`.
  - Exported `KbdSequence(strokes, chord, active_prefix, platform, ...)` rendering adjacent keycap pills with active first-stroke highlighting across Light, Dark, and High-Contrast themes.
- `registries/fret-ui-studio/src/components/status_bar.fret`:
  - Added optional `pending_chord: String? = null` and `chord_feedback: String? = null` props rendering a trailing polite live-region (`a11y_role: .status, a11y_live: .polite`) chord pill and warning feedback.

## 2. Precision Trackpad Gesture Physics & Inertial Wheel Normalization

### Pure Gesture Math & Target Locking (`crates/fret-core/src/input/{gestures.rs, pointer.rs}`, `layout/scroll.rs`)
- Added zero-allocation gesture math & wheel normalizers (`@use-gesture` parity):
  - `LockedAxis`, `AxisLockConfig` (`default` 45 deg, `for_pointer`, `trackpad_scroll()` 30 deg cone + 2.0 dp deadzone), `select_locked_axis`, `restrict_to_locked_axis`.
  - `PINCH_WHEEL_RATIO`, `PINCH_SCALE_ANGLE_RATIO_DEG`, `pinch_magnification_factor(delta)` (`delta.clamp(-4.0, 4.0).exp()`), `wheel_pinch_magnification_factor`, `cursor_anchored_zoom`, `PinchAxis`, `select_pinch_axis`, `PinchAngleUnwrapper`.
  - `WheelDeltaUnit`, `ScrollInputKind::{DiscreteNotch, PrecisionPan, SyntheticPinch}`, `WheelNormalizationConfig`, `normalize_wheel_delta`, `classify_wheel_input`, `WheelInertiaTracker`.
- Added zero-alloc `UiTree` `PinchSession` target lock (`pointer.rs`, `active_pinch_target`, `cancel_pinch_sessions`) anchoring `Pinch(Started)` through `Moved`/`Ended`/`Cancelled` and retiring on node removal, blur, seat retirement, or modal fence.
- Wired `AxisLockConfig::trackpad_scroll()` into `route_smooth_wheel` and `chain_smooth_wheel` (`layout/scroll.rs`) to prevent diagonal trackpad jitter from leaking across nested horizontal/vertical scrollers.

### Canvas Viewport Physics (`crates/fret-canvas/src/panner.rs`)
- Fixed linear `1.0 + magnification` bug in `ViewPanner::zoom_pinch` with `pinch_magnification_factor`.
- Added `ViewportPhysicsConfig` (`#[non_exhaustive]` + `Default`), inline 8-sample `VelocityTracker`, cursor-anchored pinch session (`begin_pinch`, `update_pinch` with `rubber_band` overshoot past `[min_zoom, max_zoom]`, `end_pinch` critically-damped rebound, `cancel_pinch`), `pan_trackpad` (1:1 tracking + inertial coasting), `zoom_wheel_glided`, and zero-alloc `tick(dt_secs) -> bool` returning `false` (`WakeDemand::Parked`) once settled (with instant snap when `reduced_motion == true`).

### Host, Dock Router, and Kit Gesture Wiring
- `crates/fret-host/src/shell/input.rs`: added `InputEvent::Pinch` and `InputEvent::Rotate` to `prepare_input_layout()`.
- `crates/fret-host/src/shell/driver/input/{decode.rs, dock_router/*}`: preserved `device_id` and per-device cursor in `route_gesture`, routed wheel normalization through `normalize_wheel_delta`, and added `DockGestures` / `DockGestureStream` pane locking (cancelling active streams on modal fence, pane retirement, or window blur).
- `kits/fret-graph/src/jellyflow_adapter/input.rs`: replaced linear `(1.0 + delta)` with `pinch_magnification_factor(delta)`.
- `kits/fret-timeline/src/controller/pointer.rs`: added `handle_viewport_gesture` / `handle_viewport_gesture_with_modifiers` for cursor-anchored `Pinch` (time axis, or value axis with Shift/Alt in `CurveEditor`), 2D `TrackpadScroll` pan, and `Ctrl+Wheel`/`Ctrl+TrackpadScroll` synthetic pinch.
- `kits/fret-dopesheet/src/input.rs`: handled `InputEvent::Pinch` with exponential cursor-anchored zoom and respected `ScrollPhase::Cancelled` + `Ctrl+TrackpadScroll` normalization.
