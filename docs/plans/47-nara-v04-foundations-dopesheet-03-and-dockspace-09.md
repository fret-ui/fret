# Plan 47: Unified Studio Tokens, `dopesheet 0.3.0`, `dockspace 0.9.0`, Reference Fields & Studio Hardening

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Tier A (`P47-W1` || `P47-W2`) -> Tier B (`P47-W3` || `P47-W4`) -> Adversarial Audit & Visual Verification -> Full CI-Parity Verification
- **Authoritative Specs**: [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [Architecture](../architecture.md), [`@fret(1)` Language Spec](../fret-language-spec.md), [AGENTS.md](../../AGENTS.md)

## Goal

Deliver the highest-leverage v0.4 DCC editor foundations across `@fret_ui/studio`, `kits/fret-dopesheet`, `kits/fret-dockspace`, and `crates/fret-host`:

1. Unify global design tokens across `@fret_ui/studio` and `@fret_ui/app` (`StudioTokens` expansion + Studio-to-App theme bridges) and ship a reusable `StudioScrollArea` wired across Studio panes by default.
2. Upgrade `dopesheet` to `0.3.0` (`MultiViewHost`, `TimelinePaneView`, `dopesheet::format`, `PlaybackIntervals`), codify multi-pane survivor-key selection semantics, and ship a standard `@fret_ui/studio` `DopesheetEditor` wrapper plus a runnable multi-pane `examples/dopesheet_editor`.
3. Promote stateful `AssetReferenceField` and `EntityReferenceField` (`Empty`, `Assigned`, `Missing`, `Incompatible`, `Pending` + `ReadOnly`/`Disabled`/`Mixed` + trailing actions + DnD visuals) into first-party `@fret_ui/studio` components.
4. Upgrade `dockspace` and `dockspace_chrome` to `0.9.0` (`geometry_version()` for hit/click freshness with distinct `FloatingRaised` vs `FloatingUpdated`, `durable_version()` for persistence/auto-save), ship `DockChromeTheme` polish (`splitter_hover`/`splitter_dragging`, `group_shadow`/active border emphasis, tab typography/dirty-dot size, `Top | Bottom` active indicator placement, and visible hover tooltips on header actions), and close 6 verified Studio workbench & GPU readback hardening items.

## Wave Partition

### Tier A (Disjoint Parallel Waves)

- **`P47-W1` (Unified `StudioTokens`, Studio-to-App Theme Bridge & `StudioScrollArea`)**:
  - Expand `StudioTokens` in `registries/fret-ui-studio/src/themes/dark.fret` with typed `focus.{width, offset, color, invalid_color}`, `border.{hairline_width, control_width, divider_width}`, `control.{icon_size, icon_size_small, padding_x, padding_y, minimum_hit_extent}`, `scrollbar.{track_width, thumb_width, min_thumb_length, hit_slop, radius, track, track_hover, thumb, thumb_hover, thumb_dragging}`, `elevation.{control, menu, popover, dialog}`, and `motion.{hover_duration, popup_duration, tooltip_delay, tooltip_close_delay}`, ensuring `StudioTokens.font.ui` inherits cleanly across Studio roots.
  - Export Studio-to-App theme bridges (`studio_app_dark`, `studio_app_slate_dark`, `studio_app_light`, `studio_app_high_contrast`) in `registries/fret-ui-studio/src/themes.fret` so Studio workspaces style embedded `@fret_ui/app` controls from one cohesive palette/density set.
  - Ship reusable `StudioScrollArea` (`Overlay | Always | Hover | Scrolling` visibility policies backed by `StudioTokens.scrollbar.*`, preserving virtual pools, scroll chaining, inertia, and RTL) and wire `TreeOutliner`, `DataTable`, `LogConsole`, `CommandPalette`, and `ContextMenu` to use it by default.
  - Replace hardcoded Studio focus widths, hairline/control borders, icon sizes, motion timings, and elevation shadows with the new tokens, mirror all edits byte-for-byte into `kits/fret-ui-assets/assets/`, update canonical `fret fmt` and token-count tests, and capture visual verification PNGs.

- **`P47-W2` (`dopesheet 0.3.0` Upgrade & Multi-Pane Convergence in `kits/fret-dopesheet`)**:
  - Upgrade `dopesheet` from `0.2.0` to `0.3.0` across `kits/fret-dopesheet/Cargo.toml` and `kits/Cargo.lock`.
  - Converge `kits/fret-dopesheet` onto `dopesheet 0.3.0`'s `MultiViewHost`, `TimelinePaneView`, zero-alloc `dopesheet::format` (`StackLabel<N>`, ruler/playhead/grid/value formatters), and `PlaybackIntervals`.
  - Codify and test the multi-pane survivor-key selection policy when keyframe quantization merges keys (`OverwriteExisting`): rebind stale merged key references to the surviving key consistently across all panes sharing the document while keeping pane viewports and independent selections intact.
  - Preserve steady-state zero-allocation painting/formatting invariants and cover multi-pane sync, playback intervals, and survivor-key selection with unit and pixel/visual tests.

### Tier B (Disjoint Parallel Waves After Tier A Merges)

- **`P47-W3` (Stateful `AssetReferenceField` & `EntityReferenceField` + `@fret_ui/studio` `DopesheetEditor` & Runnable `examples/dopesheet_editor`)**:
  - Ship first-class reusable `AssetReferenceField` and `EntityReferenceField` in `@fret_ui/studio` covering all 5 orthogonal states (`Empty`, `Assigned`, `Missing`, `Incompatible`, `Pending`), orthogonal modifiers (`ReadOnly`, `Disabled`, `Mixed`), trailing actions (`Clear`, `Pick`, `Locate`, `Reveal`), DnD accept/reject visual states, AccessKit semantics, and narrow/RTL craft oracles.
  - Ship standard `@fret_ui/studio` `DopesheetEditor` wrapper (transport bar, `DopeSheet | Curves | Split` mode switch, track header/mute/lock/visibility, snap/fps controls, key inspector binding) built on `P47-W1` tokens and `P47-W2` `fret-dopesheet`.
  - Ship runnable `crates/fret-host/examples/dopesheet_editor` demonstrating dock-pane mount, `PaintOverlay` lifecycle, input capture/cancel, and single-document multi-pane sync (side-by-side Dopesheet + Curves dock panes), with headless verification and PNG captures.

- **`P47-W4` (`dockspace 0.9.0`, `DockChromeTheme` Visual Polish & Studio Host/Editor Hardening)**:
  - Upgrade `dockspace` and `dockspace_chrome` from `0.8.0` to `0.9.0` across all workspaces and lockfiles.
  - Migrate hit/click rect freshness checks in `kits/fret-dockspace` and `crates/fret-host` from `dockspace.version()` to `dockspace.geometry_version()`, handle distinct `DockEvent::FloatingRaised` vs `DockEvent::FloatingUpdated` cleanly without spurious geometry invalidation, and migrate persistence/auto-save dirty checks to `dockspace.durable_version()`.
  - Ship `DockChromeTheme` polish (`splitter_hover` / `splitter_dragging` colors with targeted damage invalidation, optional `group_shadow` / active-group border emphasis in `paint_card`, configurable tab typography and dirty-dot size, `Top | Bottom` active tab indicator placement, and visible hover tooltip rendering for `DockHeaderActionVisual`).
  - Close verified Studio workbench & host test hardening items:
    - Guard empty `FollowActive` inspector selection against implicit fallback to root object `0` (`examples/editor/panels.rs`).
    - Upgrade built-in Inspector panel archive state to v2 preserving binding mode (`FollowActive | Pinned`) and stable document/target IDs with missing-target placeholder (`examples/editor/panels.rs`).
    - Linearize sibling batch-delete and undo/relink merging to `O(n)` with deterministic parent order (`examples/editor/model/hierarchy.rs`).
    - Preserve branch expansion intent across temporary leaf deletion, document switch, and undo (`examples/editor/lists.rs`).
    - Eliminate false duplicate `Undo`/`Redo` startup conflict warnings across distinct scopes (`examples/editor/studio.rs`).
    - Harden software-Vulkan GPU readback tests against 1-code sRGB dithering and late `map_async` callback double-panic (`dock_paint.rs`, `gpu_recovery.rs`).

## Acceptance Criteria

- All `registries/` additions and edits mirrored byte-for-byte into `kits/fret-ui-assets/assets/`, passing canonical `fret fmt`, `parity`, and `registry_foundations` checks.
- Visual PNGs for new tokens/scrollbars, `AssetReferenceField`/`EntityReferenceField`, `DopesheetEditor` dual-pane showcase, and `DockChromeTheme` polish inspected via `read_file`.
- `dockspace 0.9.0` (`geometry_version()`, `durable_version()`, `FloatingRaised` vs `FloatingUpdated`) and `dopesheet 0.3.0` (`MultiViewHost`, `TimelinePaneView`, `dopesheet::format`, `PlaybackIntervals`) verified with dedicated regression tests.
- Adversarial Codex P0/P1/P2 audit and full CI-parity verification (Gates 1–4) green before pushing to `origin/main`.
