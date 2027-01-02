# Fret Component Craft Checklist

## Benchmark Stack

| Responsibility | References | Evidence to Compare |
|---|---|---|
| Headless interaction & accessibility | Base UI, React Aria, Zag, WAI-ARIA APG | Keyboard matrix, roving focus or `aria-activedescendant`, focus restoration, receipts, dismissal, and semantic relations. |
| App defaults & motion (`@fret_ui/app`) | shadcn/ui v4 Nova, coss-ui, Linear, Raycast, Vaul, Embla, Sonner | Compact `32dp` density, state restraint (no gray/inset pressed slop), concentric radii, `ring-1` elevation, translucent scrims, and popup/drawer curves. |
| Studio workbench (`@fret_ui/studio`) | Blender 4.x, Unreal Engine 5, Zed, Figma, Rerun | Tabular numerals, scrub precision, `split_scope` alignment, unbroken 1px gutter dividers, resting resize handles, virtual outliners, and OKLCH/HDR color pickers. |
| Self-drawn engines, OS input & Game HUD | Flutter, GPUI, WinUI 3, AAA Console HUDs | Capture/blur recovery, `PointerLease::claim_pressed`, gesture arbitration, momentum handoff, IME placement, ancestor-clipped local portals, appearance-snap barriers, and `0 B` 120 Hz frames. |

## Default Behavior

- **App (`@fret_ui/app`)**: Follow [app-nova-polish.md](app-nova-polish.md). Rely on safe leaf defaults (`text`/`rich_text` default to `selectable: false`; `icon` defaults to `a11y: .decorative` when `a11y_label` is omitted and `HitMode::Auto -> .none` without pointer handlers); opt in via `selectable: true` on diagnostic details, alert bodies, read-only paths/identifiers, logs, and code. Editable `Combobox` retains typing focus and projects the active option via `aria-activedescendant`. Keep normal themes free of heavy pressed gray/inset chrome and stark white `.selected` borders while maintaining distinct, accessible states in Light, Dark, and High Contrast (including Tier 3.2 `when .disabled && .focus_visible` on focusable `aria-disabled` controls).
- **Studio (`@fret_ui/studio`)**: Follow [studio-game-polish.md](studio-game-polish.md). Tie numeric ranges and semantic adjustment routes to the actual focus owner via explicit `@wire(headless::<Controller>::<Role>)` (including explicit `@wire(headless::ScrollArea::Viewport)` inside `fill viewport` overrides, `T19`). Separate click-to-edit from drag via slop (`Shift` fine, `Alt` coarse, `Ctrl` snap, `Escape`/capture-loss cancel, multi-selection delta preservation). Keep `split_scope` min/max bounds, double-click reset, resting handle discoverability, and `>= 4dp` `border_start` text clearance.
- **Game HUD (`@fret_ui/game`, `@fret_ui/hud`)**: Follow [studio-game-polish.md](studio-game-polish.md). Give each target one primary focus and activation owner; decouple `@wire` strictly from visual/Mod `as export part`; isolate `@input_seat` across touch, keyboard, and gamepad; keep `0 B` continuous frame allocs, live retained AccessKit values, `IS_EXITING_SNAPSHOT` input stripping, and exact `fret api-check` Mod part masks.
- **Collections & Forms**: Keep typed `RowKey` (`u64`) end-to-end across reorder, eager `for ... key item.id` loops, `@virtual(...)` adapters, and receipts. Use `inout` (required `<=>`), `inout?` (zero-slot relay `<=>?`), and `inout = state(expr)` (explicit local state), plus typed Prelude dot-enums on headless controls. Exercise range extension, platform-primary toggle, Home/End, typeahead, final item reachability, and controlled accept/veto/delayed receipts. Bind `PasswordInput` and `SecretPinInput` through `inout value: String`. Verify `secret: true` on the editor, blocked copy/cut, redacted semantics and Inspector output, and host authorization on submit. In `PinInput`, show a centered caret ONLY on an empty active slot (zero `|•` collision on filled slots; zero caret parts and identical bullets on `SecretPinInput`). In `TagInput`, keep editor, chip, and popup highlights mutually exclusive and hide inline caret while a chip is highlighted.
- **Overlays & Live Presentation**:
  - Open triggers toggle closed cleanly; editable popup inputs keep typing focus; menus close sibling submenus outside safe corridors; hover leaves `.checked` unchanged.
  - Replay `@anchor_to` flip/shift, viewport clamping, local-portal ancestor `scroll_view` clipping (`@portal_host(space: .local)` must never bleed over enclosing chrome/bars), outside press, Escape stacking, and trackpad momentum handoff.
  - **Single-turn live presentation (`T16`)**: Verify triggers (`value_label`, checked state, closed popups) repaint on Frame 1 under real `PlatformEffect::RequestRedraw` with `0ms` artificial timer advance (never masked by multi-step `step_headless` loops).

## Wiring and evidence

Before editing, trace one input through host data, controller capture, skin and brand resolution, final paint order and clipping, then presentation and wake. Include cancellation and the first idle frame. Never use `#[cfg(test)]` to change compile or asset cache behavior.

Capture rest, hover, press and focus at both 0% and 100%, including independent brand overlays. Underline the intrinsic label inside its flexible cell, keep thumbs inside the clip without shrinking hit targets, and paint range feedback beneath digits with a bottom edge.

Run four mandatory adversarial probes.

1. Remove each optional part (including wide gamut) and repeat continuous drags. Count allocations and editor writes during moves and check canonical text on release and cancel.
2. After finite motion settles, require 60 idle frames with unchanged `value_revision()` and `WakeDemand::Parked`. Check that telemetry leaves paint-only motion alone.
3. Toggle ten times rapidly. Interrupt gestures with Escape and blur, then reopen and verify capture, modal scope and focus return.
4. Check hue fidelity alongside contrast against actual adjacent surfaces. Cross brand and scheme independently and retain high-contrast overrides.

## Geometry, Focus & Visual States

- **Concentric Radii & `@item_group`**: Use paint-domain `radius: .concentric` / `.parent_radius` (with optional mixed per-corner overrides) and logical edge-pair radii wherever rounded children nest inside rounded containers, and pure `@item_group` (`.first_item`/`.last_item`) on joined `ButtonGroup`/`ToggleGroup` strips so all 4 continuous outer rounded corners and first-item `.selected`/`.invalid`/High-Contrast `:focus_visible` indicators remain unclipped.
- **Focus, State Observation & Contrast**: Inspect real composited `.focus_visible` halos with ancestor clips and backdrops. Use `&handle.<state>` and same-tree `@state_scope` (`scope::<name>.<state>`, rejected across `@portal` with `E310`) instead of clobbering parent/child states. Rely on rendered-host slot typography (`NodeTypographySlots`, `.inherit`/`.transparent`) so `SlotSurfaceContract` checks contrast against real rendered backdrops. Target WCAG AA text contrast (`>= 4.5:1`) and `>= 3:1` for non-text boundaries, tracks, focus rings, and High-Contrast state cues. Never let non-zero `.bg` transitions desync from instant `.color` switches (`desynced_bg_color_transition`).
- **Bounded Portals & Scrollers**: Pair `@portal(to: &host)` with `@anchor_to(...)` (`E310`), bound popup height axes (`clamp(0dp, .fit, max_dp)` + bounded inner `scroll_view`), and verify both short-list shrinking and long-list scrolling to the final enabled item.
- **RTL, Localization & 2× Text Scale**: Use logical edges (`pad_start`/`pad_end`, `text_align: .start`), `mirror_rtl: true` (never manual `-1` scale flip), and `direction: .ltr` on physical islands (digits, coordinates, paths, code bodies, shortcuts). Test long German/French strings, mixed CJK baselines, fractional DPI (125%/150%/200%), and 2× text scale (`rem` + `RatioScale`).
- **Appearance Transitions**: Switching theme/color scheme or activating a surface/route MUST snap cleanly with zero white→black crossfade flash (honoring appearance-change transition suppression and pre-first-paint environment sync).

## Motion, Idle Quiescence & Verification

Choose the lowest motion tier that expresses the transition without triggering per-frame layout reflow or mid-flight text re-wrapping:

1. **Tier 1 — Paint & Composite `@transition` (`skin`, node, `@mod`)**: Strictly restricted to the 16 layout-free channels (`opacity`, `bg`, `border_color`, `tint`, `box_shadow`, `color`, `transform`, `x`, `y`, `rotate`, `scale`, `scale_x`, `scale_y`, `pivot`, `origin_x`, `origin_y`). Never attempt layout properties (`.w`/`.h`/`.pad`/`.gap` -> `E212`). Use for press/hover/focus colors, micro-scales (`Checkbox`/`Radio` check-mark pop-in, `Rating` star feedback), opacity/transform enter & exit (`Alert`/`Tag` exit, `ActionBar` slide-in), and overlay transitions.
2. **Tier 2 — Target-Layout `@flip(duration: ..., mode: .redraw)` (component node only; forbidden in `skin` and `@mod`)**: Taffy solves the final layout once (supporting `.fit`, `1fr`, `%`, and `clamp(...)` seamlessly) and interpolates painted bounds + child translation with zero per-frame reflow and zero text/corner stretching. Prefer for shared-element indicators (`Tabs`, `SegmentedControl`, `DockTabBar`), list/chip reorder (`Sortable`, `Combobox`), badge/chip width adjustments, and self-contained box geometry shifts.
3. **Tier 3 — Natural-Extent Clip-Reveal (controller-owned `reveal_start_extent` / `reveal_natural_extent` spring)**: Reserve exclusively for collapsing/expanding regions where siblings must push/follow continuously AND inner content must keep its natural width/height without re-wrapping mid-flight (`Accordion`, `Collapsible`, `AppSidebar` / `SplitPane`, `Sidebar`, `InspectorSection`). Always obey `$env.prefers_reduced_motion` / high contrast (`0ms` snap), use critically damped `~160ms`–`200ms` curves (`damping 1.0`, zero bounce), and allow `0ms` opt-out for power-user workbenches.

| State | Default |
|---|---|
| Press | Immediate `0ms` feedback in `when .pressed` (`PointerLease::claim_pressed` for captured controls). |
| Hover, border, thumb & focus | `80ms`–`120ms` `.ease_out` via Tier 1 `@transition`. |
| Checkmark / indicator micro-motion | `100ms`–`120ms` `.ease_out` subtle scale/opacity (`Checkbox`/`Radio` indicator, `Rating` star); instant under reduced motion. |
| Anchored popup & floating bar | `100ms`–`160ms` opacity + subtle scale or `4dp`–`12dp` slide (`phase: .enter`/`.exit`; `ActionBar`, `Popover`, `Menu`, `Tooltip`); verify mid-exit reopen (`IS_EXITING_SNAPSHOT`). |
| Dismissible inline (`Alert`, `Tag`) | `120ms` `phase: .exit` opacity + subtle scale (`0.96`) teardown; zero layout thrash. |
| Sheet, drawer & collapsible chrome | Edge slide `200ms`–`260ms` `.ease_out` enter, `160ms`–`200ms` `.ease_in` exit; `AppSidebar`/`Sidebar`/`Accordion`/`Collapsible` `180ms`–`200ms` critically damped reveal (`damping 1.0`) with fixed inner extent to prevent text reflow; Studio `InspectorSection` optional `0ms` / `120ms`–`150ms`. |
| Preferences & idle | Snap spatial motion under `$env.prefers_reduced_motion`; disable blur and raise scrim opacity under reduced transparency or high contrast. Assert `WakeDemand::Parked` for 10 consecutive settled frames (no telemetry store feedback loops). |

Render resting, hover, pressed, focused, open, selected, invalid, and disabled states as applicable. Visually inspect real **GPU Vulkan/Metal** PNGs via `read_file` across Light, Dark, High Contrast, RTL, 2× scale, and coarse pointer. For official App, Studio, Game, and icon registries, mirror `registries/` byte-for-byte into `kits/fret-ui-assets/assets/` via `python3 tools/sync_registries.py` and pass `parity`, `fret api-check`, `craft_oracle`, and affected `gpu_goldens`.

### Zero-Recompile Real-GPU Single-Component Preview Recipe

When polishing a `.fret` component in `registries/fret-ui-app`, mount a minimal scratch preview app package (outside the repository) with versioned dependencies and redirect `--package` to your live workspace checkout — no Rust recompilation required:

```toml
# <scratch>/fret.toml
[package]
name = "component_preview"
version = "0.1.0"
role = "app"
entry = "preview.fret"

[dependencies]
"@fret_ui/app" = "0.1.0"
"@fret_ui/icons" = "0.1.0"
```

Define explicit `@theme(apply: light)`, `@theme(apply: dark)`, and `@theme(apply: high_contrast)` entrypoints (`PreviewLight`, `PreviewDark`, `PreviewHighContrast`) in `preview.fret` (note `--theme dark` sets `$env.color_scheme` and does not implicitly override an un-themed root!), then invoke:

```sh
fret preview <scratch>/preview.fret \
  --entry PreviewDark \
  --package "@fret_ui/app=<repo>/registries/fret-ui-app" \
  --package "@fret_ui/icons=<repo>/registries/fret-ui-icons" \
  --backend gpu --theme dark --size 820x560 --check --oracle \
  --out <scratch>/preview-dark.png
```

Repeat with `--entry PreviewLight --theme light`, `--entry PreviewHighContrast --theme high-contrast`, `--rtl`, `--text-scale 2.0`, and `--focus <key>`, and inspect every PNG with `read_file`.

## Turn Repeat Defects into Ratchets

1. Reproduce the minimal failing case and confirm ownership across skin, headless controller, and host. Record systemic traps in `docs/component-craft-standards.md` Section 5 and `compound-design-traps.md`.
2. Escalate to the strongest mechanical gate:
   - Source-provable & post-LUT defects -> `hir_lint` (`crates/fret-compiler/src/hir_lint/`) or `fret fmt`
   - Public signature / slot / Mod mask breaks -> `fret api-check` / `fret semver-check`
   - Resolved geometry, contrast (`ProofStatus::Unknown` handoff), clipping, corner arcs, single-turn redraw, or `WakeDemand::Parked` -> `craft_oracle`, `gpu_goldens`, `ux_ratchets`, or `fret preview --check`
   - Interaction/focus/receipt/wire state machines -> `fret-base` / `zag_matrix_app` / `completeness_matrix`
3. Verify failing-before and passing-after on the real mounted registry component in both source and `.fretb` bundle form before marking complete.
