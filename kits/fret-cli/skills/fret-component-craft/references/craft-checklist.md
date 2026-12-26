# Fret Component Craft Checklist

## Benchmark Stack

| Responsibility | References | Evidence to Compare |
|---|---|---|
| Headless interaction & accessibility | Base UI, React Aria, Zag, WAI-ARIA APG | Keyboard matrix, roving focus or `aria-activedescendant`, focus restoration, receipts, dismissal, and semantic relations. |
| App defaults & motion (`@fret_ui/app`) | shadcn/ui v4 Nova, coss-ui, Linear, Raycast, Vaul, Embla, Sonner | Compact `32dp` density, state restraint (no gray/inset pressed slop), concentric radii, `ring-1` elevation, translucent scrims, and popup/drawer curves. |
| Studio workbench (`@fret_ui/studio`) | Blender 4.x, Unreal Engine 5, Zed, Figma, Rerun | Tabular numerals, scrub precision, `split_scope` alignment, unbroken 1px gutter dividers, resting resize handles, virtual outliners, and OKLCH/HDR color pickers. |
| Self-drawn engines, OS input & Game HUD | Flutter, GPUI, WinUI 3, AAA Console HUDs | Capture/blur recovery, `PointerLease::claim_pressed`, gesture arbitration, momentum handoff, IME placement, ancestor-clipped local portals, appearance-snap barriers, and `0 B` 120 Hz frames. |

## Default Behavior

- **App (`@fret_ui/app`)**: Follow [app-nova-polish.md](app-nova-polish.md). Use `selectable: false` on interactive chrome, labels, and badges; set `selectable: true` on diagnostic details, alert bodies, read-only paths/identifiers, logs, and code. Editable `Combobox` retains typing focus and projects the active option via `aria-activedescendant`. Keep normal themes free of heavy pressed gray/inset chrome and stark white `.selected` borders while maintaining distinct, accessible states in Light, Dark, and High Contrast.
- **Studio (`@fret_ui/studio`)**: Follow [studio-game-polish.md](studio-game-polish.md). Tie numeric ranges and semantic adjustment routes to the actual focus owner. Separate click-to-edit from drag via slop (`Shift` fine, `Alt` coarse, `Ctrl` snap, `Escape`/capture-loss cancel, multi-selection delta preservation). Keep `split_scope` min/max bounds, double-click reset, resting handle discoverability, and `>= 4dp` `border_start` text clearance.
- **Game HUD (`@fret_ui/game`, `@fret_ui/hud`)**: Follow [studio-game-polish.md](studio-game-polish.md). Give each target one primary focus and activation owner; isolate `@input_seat` across touch, keyboard, and gamepad; keep `0 B` continuous frame allocs, live retained AccessKit values, `IS_EXITING_SNAPSHOT` input stripping, and exact `fret api-check` Mod part masks.
- **Collections & Forms**: Keep typed `RowKey` (`u64`) end-to-end across reorder, eager `for ... key item.id` loops, `@virtual(...)` adapters, and receipts. Exercise range extension, platform-primary toggle, Home/End, typeahead, final item reachability, and controlled accept/veto/delayed receipts. Guard secrets with `Secret<String>` + extrinsic 2D box clipping. In `PinInput`, show a centered caret ONLY on an empty active slot (zero `|•` collision on filled slots; zero caret parts and identical bullets on `SecretPinInput`). In `TagInput`, keep editor, chip, and popup highlights mutually exclusive and hide inline caret while a chip is highlighted.
- **Overlays & Live Presentation**:
  - Open triggers toggle closed cleanly; editable popup inputs keep typing focus; menus close sibling submenus outside safe corridors; hover leaves `.checked` unchanged.
  - Replay `@anchor_to` flip/shift, viewport clamping, local-portal ancestor `scroll_view` clipping (`@portal_host(space: .local)` must never bleed over enclosing chrome/bars), outside press, Escape stacking, and trackpad momentum handoff.
  - **Single-turn live presentation (`T16`)**: Verify triggers (`value_label`, checked state, closed popups) repaint on Frame 1 under real `PlatformEffect::RequestRedraw` with `0ms` artificial timer advance (never masked by multi-step `step_headless` loops).

## Geometry, Focus & Visual States

- **Concentric Radii**: Enforce `inner_radius <= max(0, outer_radius - inset_padding)` wherever rounded children nest inside rounded containers. Verify joined `ButtonGroup`/`ToggleGroup` strips preserve all 4 continuous outer rounded corners AND unclipped first-item `.selected`/`.invalid`/High-Contrast `:focus_visible` indicators.
- **Focus & Contrast**: Inspect real composited `.focus_visible` halos with ancestor clips and backdrops. Target WCAG AA text contrast (`>= 4.5:1`) and `>= 3:1` for non-text boundaries, tracks, focus rings, and High-Contrast state cues. Never let non-zero `.bg` transitions desync from instant `.color` switches (`desynced_bg_color_transition`).
- **Bounded Portals & Scrollers**: Pair `@portal(to: &host)` with `@anchor_to(...)` (`E310`), bound popup height axes (`clamp(0dp, .fit, max_dp)` + bounded inner `scroll_view`), and verify both short-list shrinking and long-list scrolling to the final enabled item.
- **RTL, Localization & 2× Text Scale**: Use logical edges (`pad_start`/`pad_end`, `text_align: .start`), `mirror_rtl: true` (never manual `-1` scale flip), and `direction: .ltr` on physical islands (digits, coordinates, paths, code bodies, shortcuts). Test long German/French strings, mixed CJK baselines, fractional DPI (125%/150%/200%), and 2× text scale (`rem` + `RatioScale`).
- **Appearance Transitions**: Switching theme/color scheme or activating a surface/route MUST snap cleanly with zero white→black crossfade flash (honoring appearance-change transition suppression and pre-first-paint environment sync).

## Motion, Idle Quiescence & Verification

| State | Default |
|---|---|
| Press | Immediate `0ms` feedback in `when .pressed` (`PointerLease::claim_pressed` for captured controls). |
| Hover, border, thumb & focus | `80ms`–`120ms` `.ease_out` via `@transition`. |
| Anchored popup | `100ms`–`150ms` opacity + subtle scale/micro-slide (`phase: .enter`/`.exit`); verify mid-exit reopen (`IS_EXITING_SNAPSHOT`). |
| Sheet or drawer | Edge slide `200ms`–`260ms` `.ease_out` enter, `160ms`–`200ms` `.ease_in` exit; coordinated scrim/blur across nested modals. |
| Preferences & idle | Snap spatial motion under `$env.prefers_reduced_motion`; disable blur and raise scrim opacity under reduced transparency or high contrast. Assert `WakeDemand::Parked` for 10 consecutive settled frames (no telemetry store feedback loops). |

Render resting, hover, pressed, focused, open, selected, invalid, and disabled states as applicable. Visually inspect real **RTX 4090 Vulkan** PNGs via `read_file` across Light, Dark, High Contrast, RTL, 2× scale, and coarse pointer. For official App, Studio, Game, and icon registries, mirror `registries/` byte-for-byte into `kits/fret-ui-assets/assets/` via `python3 tools/sync_registries.py` and pass `parity`, `fret api-check`, `craft_oracle`, and affected `gpu_goldens`.

## Turn Repeat Defects into Ratchets

1. Reproduce the minimal failing case and confirm ownership across skin, headless controller, and host. Record systemic traps in `docs/component-craft-standards.md` Section 5 and `compound-design-traps.md`.
2. Escalate to the strongest mechanical gate:
   - Source-provable defects -> `fret check` lints (`crates/fret-compiler/src/typecheck/lints/`) or `fret fmt`
   - Public signature / slot / Mod mask breaks -> `fret api-check` / `fret semver-check`
   - Resolved geometry, contrast, clipping, corner arcs, single-turn redraw, or `WakeDemand::Parked` -> `craft_oracle`, `gpu_goldens`, `ux_ratchets`, or `fret preview --check`
   - Interaction/focus/receipt state machines -> `fret-base` / `zag_matrix_app` / `completeness_matrix`
3. Verify failing-before and passing-after on the real mounted registry component in both source and `.fretb` bundle form before marking complete.
