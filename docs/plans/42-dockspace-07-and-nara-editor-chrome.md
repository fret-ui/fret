# Plan 42: `dockspace 0.7.0` Upgrade, Card-Style Dock Chrome, Frameless Client Titlebar & Named SVG Icons

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Tier A (`P42-W1` || `P42-W4`) -> Tier B (`P42-W2` || `P42-W3`) -> Adversarial Audit & Visual Verification -> Full CI-Parity Verification
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Component Craft Standards](../component-craft-standards.md), [`@fret(1)` Language Spec](../fret-language-spec.md)

## Goal

Upgrade Fret's dockspace foundation from `dockspace` / `dockspace_chrome` `0.4.1` to `0.7.0` and deliver modern DCC / studio editor capabilities across `fret-dockspace`, `fret-host`, `fret-data`, and `@fret_ui/icons` without changing frozen `@fret(1)` syntax or `.fretb`/`.fretpak` ABI v1:

1. **`dockspace 0.7.0` & `dockspace_chrome 0.7.0` Migration (`P42-W1`)**:
   - Upgrade `kits/fret-dockspace` and `crates/fret-host` (plus workspace lockfiles across root, `kits`, `fuzz`, `examples/settings-starter`, `site/wasm-demos`) to `dockspace = "0.7.0"` and `dockspace_chrome = "0.7.0"`.
   - Adopt `0.6.0`/`0.7.0` core geometry & interaction contracts: `LayoutConfig::{surface_padding, pane_gap, edge_dock_gap, island_inset}`, `EdgeDockMode::{Docked, Island}`, `ViewportSnapshot::with_chrome_insets` / desktop-local transforms, `DragHoverState` & `DragUpdate::over_own_chrome`, `SolvedOverlay::target_owner`, `SurfaceCloseBatch`, unified floating title-bar clamp, and `dockspace_chrome::SolvedTabStrip::solve_with_actions` / `TabStripHit::Action` / `TabStripDropHit`.
   - Expose typed dock layout spacing/island options through `fret-dockspace` and `fret-host` while keeping existing defaults, focus/occlusion contracts, and fuzz/WASM/editor suites green.

2. **Runtime Named SVG Icon Registry & DCC Icon Expansion (`P42-W4`)**:
   - Add zero-grammar-change runtime named SVG icon registration in `fret-data`:
     - `DataStore` reactive named icon publication (`publish_icon`, `publish_icon_svg`, `remove_icon`, `icon`) with monotonic change subscriptions (mirroring texture resources, zero steady-state per-frame heap allocations).
     - `BundleMountOptions::named_icons` (`&'a [(&'a str, fret_render::Icon)]`) static fallback preserved across reload/rebuild via exhaustive destructuring.
     - Resolve `"icon://<name>"` on `icon(path: ...)` nodes in `crates/fret-data/src/runtime/mount/style/media.rs` (including dynamic `extern` string bindings and runtime hot-swap invalidation), preserving multi-path fills/strokes, optional `view_box`/`stroke_width` overrides, `mirror_rtl`, automatic `color` tinting, and HiDPI rasterization.
   - Add an exported `NamedIcon(name: String, ...)` component and DCC vector icons (`select`, `move_tool`, `rotate_tool`, `scale_tool`, `point_light`, `prefab`) to `registries/fret-ui-icons` (alongside existing `eye`, `eye_off`, `lock`, `unlock`, `light`, `mesh`), mirrored byte-for-byte into `kits/fret-ui-assets/assets/fret-ui-icons/` and verified with `fret-ui-assets --test parity` plus visual PNG inspection.

3. **Card-Style Dock Chrome, Per-Tab Icons, Dirty Dot & Tab Bar Trailing Actions (`P42-W2`)**:
   - Extend `DockChromeTheme` (`#[non_exhaustive]`) with card-style chrome tokens: `group_corner_radius`, `group_border`, `group_border_width`, `canvas_backdrop`, `dirty_indicator`, and `tab_icon_size` (with finite/range sanitization and WCAG-safe contrast defaults).
   - Add per-pane/per-tab `DockTabDecoration` (`icon: Option<Icon>`, `dirty: bool`) and per-group `DockHeaderAction` (`HeaderActionId`, icon, accessible label, tooltip, priority) wired into `dockspace_chrome 0.7.0`'s `SolvedTabStrip::solve_with_actions`, `TabStripHit::Action`, and `HostEvent` dispatch.
   - Paint rounded card-style dock groups with `canvas_backdrop` gaps + subtle borders, leading 14-16dp tinted tab icons, independent amber dirty indicator dots (without mutating title strings), and right-aligned compact tab-bar actions (`⋮`, Pin, Float) in `crates/fret-host/src/shell/driver/dock_paint.rs` with full LTR/RTL parity and accurate CPU chrome damage fingerprinting (`dock_damage.rs`).
   - Capture offscreen composite PNGs via `HostSession::capture_dock_composite` and inspect visually.

4. **Custom Frameless Integrated Client Titlebar (`P42-W3`)**:
   - Add typed frameless/integrated titlebar configuration (`ClientTitlebarConfig` / `WindowTitlebarMode` with private fields or `#[non_exhaustive]` + `Default`, consumed via exhaustive destructuring) on `HostConfig` / `WindowChromeSlots`.
   - Support empty-region window dragging (`HostCommand::DragWindow` when pointer-down hits non-interactive top-chrome drag space without hijacking interactive descendants such as `MenuBar`, buttons, or text inputs), double-click maximize/restore toggle (`HostCommand::SetMaximized`), 8-way frameless resize hit zones & cursors (`HostCommand::DragResizeWindow`), macOS transparent titlebar / full-size content view + traffic-light safe insets, and Windows undecorated frame / caption safe-zone reservations.
   - Lock deterministic headless/hostless regression tests for drag vs interactive widget pass-through, double-click maximize/restore, 8-way resize edge & cursor mapping, RTL safe insets, and secondary windows.

## Worktree & Ownership Partition

| Wave | Tier | Owned Write Set | Out of Scope |
| --- | --- | --- | --- |
| `P42-W1` | Tier A | `kits/fret-dockspace/**`, `crates/fret-host/Cargo.toml`, `crates/fret-host/src/shell/{docking*,driver/dock*,input*,window_chrome*,a11y*}`, `examples/editor/**`, `fuzz/tests/vertical/dockspace_fuzz.rs`, `site/wasm-demos/src/studio/docking.rs`, workspace `Cargo.lock` files | `crates/fret-data/**`, `registries/**`, `kits/fret-ui-assets/**`, card chrome visual styling (`P42-W2`), frameless titlebar (`P42-W3`) |
| `P42-W4` | Tier A | `crates/fret-data/**`, `registries/fret-ui-icons/**`, `kits/fret-ui-assets/assets/fret-ui-icons/**`, icon rendering/parity tests | `kits/fret-dockspace/**`, `crates/fret-host/**`, lockfiles |
| `P42-W2` | Tier B | `crates/fret-host/src/shell/{docking*,driver/dock_paint.rs,driver/dock_damage.rs,driver/mod.rs,events.rs}` + dock chrome tests & visual capture test | frameless titlebar (`window_chrome.rs`, `window/lifecycle.rs`), `crates/fret-data/**` |
| `P42-W3` | Tier B | `crates/fret-host/src/shell/{window_chrome.rs,window/lifecycle.rs,window/mod.rs,commands.rs,config.rs,input.rs}` + frameless titlebar tests | `dock_paint.rs`, `dock_damage.rs`, `DockChromeTheme` |

## Acceptance Criteria

- All 5 workspace lockfiles resolve `dockspace 0.7.0` & `dockspace_chrome 0.7.0` with zero legacy `0.4.x` duplicates.
- Visual PNG captures for both card-style Dock Chrome (rounded groups, `pane_gap`, border, leading tab icons, dirty dot, trailing header actions) and named/DCC SVG icons (tinted, HiDPI) pass visual inspection.
- `fret-ui-assets --test parity`, `tools/check_boundaries.py`, `tools/test_check_boundaries.py`, `tools/check_docs.py`, pure `opt-level = 0` 1 MiB stack gate, all root/kits/fuzz/ffi/bevy/wasm-demos checks, and adversarial Codex P0/P1/P2 audit pass cleanly.
