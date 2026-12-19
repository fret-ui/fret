# Plan 46: Multi-DPI Correctness, `dockspace 0.8.0` Convergence & Component Craft Polish

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Parallel Disjoint Waves (`P46-DPI` || `P46-Dock08` || `P46-W1` || `P46-W2` || `P46-W3` || `P46-W4`) -> Scale Semantic Cleanup & CI Hardening -> Adversarial Audit & Visual Verification -> Full CI-Parity Verification
- **Authoritative Specs**: [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [`@fret(1)` Language Spec](../fret-language-spec.md), [AGENTS.md](../../AGENTS.md)

## Goal

Fix two engine-wide multi-DPI correctness bugs (`dp` double-scaling under display DPI and fractional-DPI IEEE-754 1-ULP text wrapping), upgrade `dockspace` and `dockspace_chrome` to `0.8.0` with full chrome-solver convergence, resolve 17 verified Phase 3 component craft defects (`7 P1 + 10 P2`) across `@fret_ui/base`, Studio, App, and Game HUD controls, and tighten scale semantics (`dpi` display-scale consistency and idempotent `with_font_scale`) plus Windows `hot_reload::fs` test determinism.

## Wave Partition

- **`P46-DPI` (Multi-DPI `hud_scale` Decoupling & Fractional-DPI Text Rounding)**:
  - Decouple logical `dp` / `$view.hud_scale` (`SurfaceEnvironment::hud_scale`, default `1.0`) from physical display raster `scale` (`SurfaceMapping::scale()`), eliminating `dpi^2` inflation on 125%/150%/175%/200% displays.
  - Eliminate fractional-DPI 1-ULP round-trip text wrapping/clipping (`logical_measure_width` + round-trip tolerance across `MeasuredText`, `width_key`, `SingleLineFit::AtLeast`, `horizontal_overflow`, numeric fast path, and aligned line-break separation).
  - Verify `gallery` logical layout parity and single-line monospace wrapping across `1.0x / 1.25x / 1.5x / 1.75x / 2.0x` with visual PNG captures.
- **`P46-Dock08` (`dockspace 0.8.0` & `dockspace_chrome 0.8.0` Upgrade & Chrome Convergence)**:
  - Upgrade `dockspace` and `dockspace_chrome` to `0.8.0` cleanly across all 5 workspace lockfiles.
  - Converge `kits/fret-dockspace` and `crates/fret-host` onto `SolvedContentSlots` / `solve_content_slots`, `reveal_scroll_offset`, `SolvedEdgeStrip` / `EdgeStripHit::ModeToggle` (with AccessKit `Action::Click` + Docked/Island toggling), `SolvedHeader`, `FloatingTitleTarget`, `resolve_tab_gap_index`, `solve_popup_placement`, and `PlacementOptions` / `ResolvedPlacement`.
- **`P46-W1` (`fret-base` Multi-Seat Semantic Actions — `3 P1` + 7 Sibling Sweep + `R1`)**:
  - Fix `NumberField`/`ScrubNumber`, `RadioGroup`/`SegmentedControl`, `TypewriterDialog`, and 7 sibling controllers (`Button`, `HoldButton`, `CheckboxGroup`, `ToggleGroup`, `InputCapture`, `TreeView`, `Slider`) to use seat-scoped interaction checks under local focus traps.
- **`P46-W2` (Studio `AssetBrowser`, `WorkbenchInspector`, `DevTools` — `3 P1 + 3 P2`)**:
  - Scope `AssetBrowser` click/marquee modifiers and `InputEvent::Cancel` per seat (`B04`–`B05`).
  - Fix `WorkbenchInspector` read-only vector + `Copy` wrapping at `200dp x 2x` (`B06`), `touch` density list action bar wrapping at `200dp` (`B07`), `DevToolsElementPoolRow` keyboard focus ring (`B08`), and Dark enum dropdown `selected + active` indicator contrast (`B09`, plus sibling toggle borders).
- **`P46-W3` (App Narrow Layouts & 3-Theme State-Intersection Contrast — `5 P2`)**:
  - Fix `SegmentedControl` narrow `180dp x 2x` RTL overflow (`B10`), `Tooltip`/`HoverCard` short `220x240dp x 2x` viewport containment (`B11`), `Input`/`TextArea`/`SearchInput` text selection contrast (`B12`), Dark `Checkbox`/`RadioGroup`/`Switch` interactive border state-intersection contrast (`B13`), and Dark `Carousel`/`FileDropzone` active/drag-over contrast (`B14`).
- **`P46-W4` (Game HUD `WorldMarkerPool`, `CrossHotbar`, `DialogBox` — `1 P1 + 2 P2`)**:
  - Fix `WorldMarkerPool` local `@container(axis: .size)` bounds (`B15`), narrow `CrossHotbar` responsive sizing at `180/220dp` (`B16`), and reduced-motion `DialogBox` first `press_advance()` semantics (`B17`).
- **`P46-Cleanup` (Scale Semantic Single-Source Cleanup & CI Determinism)**:
  - Unify `SurfaceEnvironment::dpi` documentation/tests as display scale factor, make `with_font_scale` idempotent (removing manual `/= text_scale` workarounds), and harden `hot_reload::fs::tests::background_package_remount_publishes_pending_and_replacement_revisions` against Windows background-thread timing races.

## Acceptance Criteria

- All multi-DPI, `dockspace 0.8.0`, and `B01`–`B17` component craft waves verified with automated regression/oracle tests and visual PNG inspection via `read_file`.
- All modified `.fret` files under `registries/` mirrored byte-for-byte into `kits/fret-ui-assets/assets/` passing `parity` and canonical `fret fmt`.
- Adversarial Codex P0/P1/P2 audit and full CI-parity verification green.
