# `@fret_ui/studio` & `@fret_ui/game` Polish Constitution

`@fret_ui/studio` and `@fret_ui/game` serve fundamentally different ergonomics from consumer web apps. Never dilute Studio's dense precision or Game HUD's 120 Hz zero-allocation clarity with App defaults.

---

## 1. `@fret_ui/studio` — Precision DCC Workbench Craft

Reference stack: **Blender 4.x, Unreal Engine 5, Figma, Zed, Rerun**.

### Visual & Layout Standards
- **Compact Information Density**: Default Studio control heights stay crisp (`24dp`–`28dp` compact rows, `32dp` toolbars) while expanding cleanly to `>= 44dp` hit targets under `$env.pointer_coarse` / `touch` density without breaking alignment or dividers.
- **Tabular Numerals Everywhere**: Every coordinate, scrub readout, frame counter, timeline tick, line number, hex/OKLCH channel, and status-bar metric uses tabular figures (`tnum`) so live scrubbing never jitters horizontally.
- **Unbroken Per-Line Gutter Dividers**: Dual-column editors (`CodeEditor*`, `LogConsole`, `TreeOutliner`) use per-line flex rows (`[Gutter | Content]`) with a continuous `1px` vertical divider so wrapped multi-line content and inline diagnostics NEVER bleed left across the line-number gutter (verified at 2× text scale on narrow panes).
- **`border_start` Text Clearance (`T18`)**: Any row carrying a colored leading override/state bar (`PropertyRow`, diagnostic banner, active outliner row) MUST reserve `>= 4dp`–`8dp` explicit `pad_start` past the border so glyphs never touch the bar.
- **Resting Handle Discoverability (`T18`)**: Every split-pane divider, table column resize handle, and reorder grip MUST expose `>= 10dp`–`12dp` effective hit width (`size + 2 * hit_slop`) AND a subtle resting hairline/grip indicator that brightens crisply on `.hover` and `.pressed`.
- **Two-Column Inspector Alignment (`split_scope`) & Concentric Nesting**: Align label columns through `split_scope` with explicit `min`/`max` bounds and `.split_lead`, keeping label-to-value separation crisp across narrow (`260dp`) panes and RTL. Use paint-domain `radius: .concentric` / `.parent_radius` for nested inspector fields/cards, and `@state_scope` / `&handle.<state>` for row-hover reveal actions without stealing child self-hover.
- **Explicit `@wire` on Replaced Viewport Slots (`T19`)**: When composing `StudioScrollArea` or `VirtualListScrollHost` with a custom `fill viewport(...) { scroll_view(...) }`, attach explicit `@wire(headless::ScrollArea::Viewport)` on the replacement `scroll_view` and use typed Prelude dot-enums (`.always`, `.hover`, `.scrolling`) on controller props — never rely on `as part viewport` or legacy string literals.

### Interaction & Precision Standards
- **Scrub & Numeric Inputs (`ScrubNumber`, `Vec2/3/4Row`)**:
  - Click-to-edit vs drag-to-scrub separated by explicit slop; preserve `PointerLease::claim_pressed` (`T15`) on stepper/trigger buttons.
  - `Shift` = fine, `Alt` = coarse, `Ctrl` = snap; `Escape` or capture loss cancels cleanly back to pre-drag value; multi-selection relative scrub preserves per-object deltas.
  - Soft-range progress fill stays behind label/value text at `>= 3:1` contrast without obscuring readability.
- **Color & Wide-Gamut Seams (`ColorPickerPopover`, `ColorInspector`)**:
  - Support OKLCH / Display P3 / APCA contrast / HDR EV controls with **`0 B` continuous drag allocations** and explicit alpha checkerboard behind translucent swatches.
- **Code Editor & Docking (`CodeEditor*`, `DockTabBar`, `NodeGraph`, `Timeline`)**:
  - No dead `focusable: true` Tab stops on passive container roots; keep keyboard focus on real interactive viewports/controls.
  - Guard `Enter` submit handlers identically to disabled action buttons (e.g. `total > 0` in `CodeEditorFindBar`).
  - Keep `popLayout` tab close/reflow smooth, cursor-anchored pinch-zoom exact, and Escape dismissal lossless.

---

## 2. `@fret_ui/game` & `@fret_ui/hud` — 120/240 Hz AAA HUD Craft

Reference stack: **AAA console/PC HUDs, Destiny 2, Cyberpunk 2077, Elden Ring, Dead Space**.

### Performance & Determinism Red Lines
- **Strict `0 B` Continuous Frame Allocations (`T13`)**: Retained resource projections (`GameHudMount::project_resource`), cooldown sweeps, health trails, world marker projection updates, cast bars, and radial aim frames MUST execute with **`0 B` heap allocations** at 120 Hz / 240 Hz across both source and `.fretb` mounts.
- **Zero-Lag Settlement & `WakeDemand::Parked`**: Never spin idle frames once cooldowns, health trails, or toast curtains finish; never write telemetry back into reactive stores inside `sync` passes (avoids `"Active" <-> "Parked"` self-wake oscillation).
- **Retained Accessibility Parity**: When retained fast paths update numeric resources (HP/MP/stamina/shield), never leave stale static `aria_valuetext` strings out of sync with live `numeric_value`.

### Legibility, Multi-Seat & Mod Safety
- **Noisy 3D Scene Readability**: All HUD typography and bars maintain crisp contrast over arbitrary bright/dark 3D frames via deliberate dark scrim plates, subtle text backing/edges, and `>= 3:1` critical/trail separators in High Contrast.
- **Seat-Local Isolation & Multimodal Input**:
  - Every interactive overlay (`PauseMenuShell`, `RadialWheel`, `InventoryGrid`) respects its presenting `@input_seat` (multiplayer split-screen isolation), switches prompt glyphs cleanly across Keyboard/Mouse, Xbox, PlayStation, Switch, and Touch, and uses `@portal_host(space: .local)` clipped to ancestor viewport/scroll bounds.
  - `HoldAction` / `HoldButton` supports smooth cancel on release/blur/disable and strips input during `IS_EXITING_SNAPSHOT`.
- **Zero-Trust Mod Contract Discipline**:
  - Mark protected host paths `PathPrivacy::Secret`. Verify `Sandboxed` Mods cannot mount, read, write or import them through `KeyedTable` even when allowlisted. On `Trusted` mounts, promote a live path and check that ordinary readers and restart triggers lose access immediately. Only `secret: true` editors may keep reading.
  - Keep structural controller wiring (`@wire(headless::<Controller>::<Role>)`, `wraps headless::<Controller>::<Role>`) strictly separate from public visual/Mod `as export part` surfaces (`fret api-check` exit `0`, zero accidental widening or narrowing); Mods cannot inject `@wire`, `@state_scope`, `@item_group`, or `@theme(patch:)` (`E507` / `E610`).
  - Decorative `icon` / `image` slot art automatically resolves `HitMode::Auto -> .none` and `icon` defaults to `a11y: .decorative` when `a11y_label` is omitted; keep outer custom decorative overlays at `hit: .none` + `a11y: .decorative` so custom faces cannot hijack pointer hits or focus from the owning slot button.
  - Clamp fixed-width retained numeric counters (e.g. `999.9s`) strictly at the retained numeric display boundary without mangling longer free-text buff timers (`1800.0s`) or accessible descriptions.

---

## 3. Mandatory Studio / Game Visual Inspection Matrix

Inspect RTX 4090 Vulkan PNGs via `read_file` across:
- **Studio**: Dark, Light, High Contrast, Narrow (`260dp`–`320dp`) RTL + 2× text scale, plus 6-frame motion filmstrips (`popLayout` dock tab reflow / active drag).
- **Game**: Desktop 1×, TV/Handheld 1.5×–2× (`>= 44dp` touch targets), High Contrast, RTL (with `.ltr` numeric/keybind islands), and scrolled/play-in-editor local-portal clipping views.
