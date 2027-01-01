# `@fret_ui/studio` Visual Fidelity Checklist

This living checklist tracks every exported `@fret_ui/studio` theme token group and component
against Fret's **Neutral Graphite Workbench** visual standard — anchored on **Zed** (achromatic
graphite surface discipline & razor-sharp 1px hairlines), **Blender 4.x** (split-column Inspector,
thin XYZ/RGBA axis hairlines, dual-mode scrubbers, keyframe diamonds, override bars), and
**Rerun / Linear Inspector** (tabular numerals, quiet resting rows, progressive hover disclosure),
alongside Fret's High Contrast, RTL, 2× text scale, and zero-allocation desktop guarantees.

> **Sign-off rule (Anti-Goodhart):** A checkbox may ONLY be marked `[x]` after:
> 1. All token, border, spacing, radius, density, axis-coding, and anatomy details match the
>    Section 0 baseline without weakening any WCAG contrast, focus-ring, or hit-target test.
> 2. Real-GPU screenshots (Dark, Light, High Contrast, narrow 260–320dp dock, and interactive
>    states where relevant) have been visually inspected with `read_file` and confirmed free of
>    stray divider lines, clipping, washed-out linear-light borders, or blue-tinted dark chrome.

See also: [Component Craft Standards](./component-craft-standards.md) |
[Design System](./design-system.md) |
[App shadcn/ui Visual Checklist](./shadcn-visual-checklist.md) |
[Game & HUD Visual Checklist](./game-hud-visual-checklist.md) |
[Plan 49 (Studio Craft Overhaul)](./plans/49-studio-visual-craft-overhaul-and-nara-v04-dcc-polish.md) |
[Plan 64 (`fret-graph` Thin Wrapper)](./plans/64-fret-graph-jellyflow-thin-wrapper-and-retained-fret-cards.md) |
[Plan 71 (Studio 38-Item Visual Audit)](./plans/71-shadcn-v4-source-parity-motion-and-studio-game-visual-audit.md)

---

## 0. One-Page Quantized Baseline & Theme Foundation

| Dimension | Quantized Standard |
| --- | --- |
| **Dark Palette (Zed Graphite)** | Pure achromatic graphite ladder (`#141416` chrome base, `#18181B` panel, `#1E1E22` raised/input, `#27272A` hover/tray, `#323238` / `#3F3F46` linear-light-calibrated hairlines) — zero muddy blue-tinted dark chrome. |
| **Light Palette** | Calm neutral studio light (`#F4F4F5` chrome, `#FAFAFA`/`#FFFFFF` panel/input, `#E4E4E7`/`#D4D4D8` crisp 1px hairlines). |
| **Density & Baseline** | `24dp` compact / `28dp` standard row height; inputs, scrubbers, dropdowns, and toolbar buttons share one vertical baseline. |
| **Geometry & Radii** | Crisp technical radii (`4dp` controls, `6dp` popovers/cards, `corner_smoothing: 0.3`), concentric inner radii (`outer = inner + pad + border`). |
| **Inspector & Axis Grammar (Blender 4.x)** | `~38%` label / `~62%` control split; XYZ/RGBA encoded via `2.5–3dp` left edge color bars + subtle label tint (never loud full-box neon fills); diamond keyframe marker; short left accent bar + hover reset for overrides. |
| **Typography & Data (Rerun)** | Inter Variable + JetBrains Mono, mandatory `tabular-nums` on every numeric readout/timestamp/ruler; quiet resting rows with hover/override progressive disclosure. |
| **Narrow Dock & Scale** | Zero clipping or horizontal overflow across `260–320dp` dock widths, RTL, and `2×` text scale; selectable diagnostics/IDs/paths/logs. |

- [x] **Graphite Dark tokens (`themes/dark.fret`)** *(Plan 71 RTX 4090 verified)* — Pure neutral graphite ladder with zero blue cast, linear-light-calibrated 1px borders, restrained single studio accent reserved for focus/selection/active keyframes.
- [x] **Studio Light tokens (`themes/light.fret`)** *(Plan 71 RTX 4090 verified)* — Crisp neutral light chrome, unmistakable input/panel separation, passing HDR/warning/axis contrast.
- [x] **High Contrast theme (`themes/high_contrast.fret`)** *(Plan 71 RTX 4090 verified)* — >= 7:1 primary ink, >= 3:1 borders/controls/resize handles, zero blur, instant snap, unmistakable hover vs resting state.
- [x] **Typography, Radius & Axis Scale** *(Plan 71 RTX 4090 verified)* — `24/28dp` baseline parity, `4/6dp` `0.3` squircle radii, `tabular-nums` on scrubbers/rulers/logs/profilers, muted resting chrome.

---

## 1. Workbench Chrome, Docking & Navigation

- [x] **`WorkbenchTitlebar`** — Converged facade + compound on `WorkbenchTitlebarSkin` / `WorkbenchTitlebarActionsSkin`, unbroken 1px bottom hairline under menus, native `truncate: .middle` document paths, `has_slot` tools collapse, touch-safe targets across Dark/Slate/Light/HC/RTL/2×.
- [x] **`DockTabBar`** — Converged facade + compound on `DockTabBarHeaderSkin` / `DockTabSkin` / `DockCloseSkin` / `DockDirtyDotSkin` / `DockReorderGripSkin`, Zed single-owner `border_end` hairline, `state_scope dock_tab` (`.focus_within` safe) dirty/close exclusivity, circular `corner_smoothing: 0.0` dirty dot, container-scoped `DockTabBarTools`, reduced-motion/HC FLIP guards.
- [x] **`SplitPanel`** — Exported `SplitHandleSkin` with axis resize cursors, 1px hairline + 11dp hit slop, `quiet_handle` hover/focus discoverability, double-click reset.
- [x] **`StatusBar`** — Exported `StatusBarSkin` / `StatusBarMetricSkin` / `StatusBarChordSkin`, elastic `Kbd` chord pills (zero clipping at 2× RTL), tabular LTR metrics, container-scoped priority yielding.
- [x] **`MenuBar`** — Converged facade + compound on `StudioMenuBarSkin` / `StudioMenuTriggerSkin`, `has_slot` trailing/leading collapse, clean transparent disabled triggers, hover sibling switch, safe submenu navigation.
- [x] **`ToolStrip`** — Exported `StudioToolItemSkin` / `StudioToolJoinedSkin`, contiguous `@item_group` mode pills with zero double interior borders, crisp 1px separators, priority overflow, LTR shortcuts, multi-line narrow tooltips.
- [x] **`IconButton` / `ToggleButton`** — Exported `StudioButtonSkin` / `StudioIconButtonSkin` / `StudioToggleButtonSkin`, coarse `>= 44dp` target parity, `bg_clip: .padding_box`, explicit `color:` inheritance across hover/checked/disabled/HC.
- [x] **`Breadcrumb`** — Exported `StudioBreadcrumbLinkSkin` / `StudioBreadcrumbCurrentSkin`, single-line `wrap: false` with native `truncate: .middle` shrinking ancestors + crisp selectable `aria_current: .page` current segment, 2× accessibility wrap, LTR paths with RTL-mirrored chevrons.
- [x] **`StudioScrollArea`** — Exported `StudioScrollViewportSkin` / `StudioScrollTrackSkin` / `StudioScrollThumbSkin`, `Props<Layout - pad>` viewport partition, unified built-in `Visibility` (`.always` / `.hover` / `.scrolling` / `.never` with automatic High Contrast discoverability) × orthogonal `ScrollBarPlacement` (`.Overlay` / `.Gutter`), circular thumbs (`corner_smoothing: 0.0`), zero layout shift.

---

## 2. Inspector, Numeric Scrubbers & Reference Fields

- [x] **`WorkbenchInspector` / `PropertyInspector`** — Adopted `StudioScrollArea` (`@scroll_scope` vertical fade, hover/HC scrollbars) cleanly inside direct `export part sections` (preserving `reflection_inspector` part-boundary contract), `fill actions => slot section_actions` relay, canonical `asset_reference_field.fret` import (removed obsolete duplicate from `property_row.fret`), 3-channel responsive breakpoints, 2× optical checkboxes, and HC `.selected` vs `.active` separation.
- [x] **`InspectorSection`** — Converged facade + compound on `StudioInspectorSectionSkin` / `StudioInspectorSectionHeaderSkin`, optional `heading_level: 1..=6` projection, `has_slot` empty tools collapse, unified 14dp chevron, clean bottom hairline.
- [x] **`PropertyGroup` / `PropertyRow`** — Exported `StudioPropertyRowSkin` / `StudioColorSwatchSkin`, `state_scope property_row` quiet progressive disclosure, container-scoped narrow 2× label stacking while keeping 1× `.split_lead` column-divider sync, override bar + diamond keyframe + read-only copy affordance.
- [x] **`ScrubNumber`** — Exported `StudioInputSkin` / `StudioScrubNumberSkin` (`bg_clip: .padding_box`), desktop `.default` stepper cursor, `@item_group` joined steppers, full-height stretch 3dp axis bars with zero bottom notch, `Mixed` zero-width guard, `tabular-nums`, and range-bar HC/focus-inset parity.
- [x] **`Vec2Row` / `Vec3Row` / `Vec4Row`** — Flat unified responsive breakpoints, `export on` forwarding, crisp 3dp X/Y/Z/W axis hairlines, proportional-link HC contrast, single-receipt multi-axis scrub.
- [x] **`ColorField`** — Concentric `StudioColorSwatchSkin` over alpha checkerboard, elastic narrow-2× flow with concentric `HDR` badge, crisp Light/Dark/Slate/HC contrast.
- [x] **`ColorPickerPopover` / `WorkbenchColorPicker` / `ColorPickerPalette`** — Converged facade + compound strips/markers, circular `corner_smoothing: 0.0` handles with dual-stroke focus cues, `hue_ramp`/`perceptual_hue_ramp`, 1px inset `AlphaRamp` hairline, `StudioColorContrastSkin`, HC dashed disabled border (zero opacity-only state), `export slot { plane, hue_track, alpha_track, exposure_track }`, and unbounded HDR/EV numeric parity.
- [x] **`AssetReferenceField` / `EntityReferenceField`** — Exported `StudioReferenceFieldSkin`, unified canonical component (retired duplicate in `property_row.fret`), native `truncate: .middle` on assigned/missing paths with selectable full diagnostics, `export on` forwarding, non-color state icons, and `< 240dp` elastic action wrapping.
- [x] **`AssetPickerPopover` / `AssetPickerRow`** — Converged facade + compound on `StudioPopupSkin`, `bg_clip: .padding_box`, concentric thumbnails, `truncate: .middle` references, delegated dismiss, and crisp hover/selected/HC contrast.
- [x] **`PreviewInspector` / `PreviewAssetRow`** — Exported `StudioPreviewInspectorSkin`, `export on` forwarding, selectable LTR raw `Source Mesh` path, aligned metadata rows, and windowed empty-state parity.

---

## 3. Outliner, Collections, Tables & Logs

- [x] **`TreeOutliner` / `TreeOutlinerRow` / `OutlinerRow`** — Converged facade + compound on `StudioOutlinerSkin` / `StudioOutlinerHeaderSkin` / `StudioOutlinerViewportSkin` / `StudioOutlinerStatusSkin` / `StudioOutlinerActionSkin` / `StudioOutlinerRowSkin` / `StudioOutlinerDisclosureSkin`, `state_scope outliner_row` progressive disclosure (`.hover`/`.selected`/`.focused`/`.focus_within`) with HC/locked disabled preservation, `if has_slot` inline collapse while keeping `OutlinerPoolRow` static for `@virtual` recycling, 2× row breathing room, and 0 B warmed pump.
- [x] **`WorkbenchOutliner` / `WorkbenchOutlinerRow`** — Unified onto shared outliner skins, `export on` forwarding for identical-signature events, independent child accessory hover/press feedback, and `flex_fit(0)` header title yielding generous search width on narrow 2× docks.
- [x] **`AssetGrid` / `AssetTile`** — Converged facade + compound on `StudioAssetTileSkin` / `StudioAssetPreviewSkin` / `StudioAssetCaptionSkin`, concentric preview chrome, descender-safe body `line_height` single-line ellipsis captions, `has_slot()` badges collapse, and crisp drag-lift/reject/drop-target feedback.
- [x] **`DataTable`** — Exported `StudioTableSkin` / `StudioTableToolbarSkin` / `StudioTableHeaderSkin` / `StudioTableSortButtonSkin` / `StudioTableCellSkin` / `StudioTableRowSkin` / `StudioTableFilterChipSkin` / `StudioTableStatusSkin`, flat `TableSortHeader` pixel-aligned with body rows (`2px` selection bar), `@item_group` subtle column hairlines, tabular numeric alignment, and preserved `ux_ratchet_c` column resize handle discoverability.
- [x] **`ReorderableList`** — Exported `StudioReorderListSkin` / `StudioReorderHeaderSkin` / `StudioReorderRowSkin` / `StudioReorderHandleSkin`, `.grab`/`.grabbing` cursor on passive 6-dot grip keeping `TreeView` interaction ownership, distinct `before`/`after`/`inside` drop zones across Dark/Slate/Light/HC, and `export on` forwarding.
- [x] **`LogConsole` / `LogRow`** — Converged facade + compound on 9 exported `StudioLog*Skin` skins, zero raw `line_height` literals, 6dp circular severity filter dots (`corner_smoothing: 0.0`), continuous 1px wide-layout gutter, `has_slot(controls)` filter collapse, `SplitHandleSkin` harmonization, HC-only `pad_end` scrollbar clearance preserving narrow 320px 2× single-line reflow, and preserved `plan79` <= 0.05px variable-height scroll anchor & `S2651`/`P224` dual compact/narrow layout invariants.

---

## 4. Command, Context Menus & Specialized Editors

- [x] **`CommandPalette` (`CommandGroup` / `CommandOption` / `CommandSeparator`)** — Converged facade + compound on `StudioCommandPaletteSkin` / `StudioCommandOptionSkin` / `StudioCommandSearchSkin`, native `default_open`/`default_query`/writable `inout? query` + `&palette.open`, preserved `@wire(headless::CommandPalette::OptionLabel)` & 0 B `@virtual` rows, and reserved scrollbar gutter preventing keycap overlap.
- [x] **`ContextMenu` / `Submenu`** — Converged facade + compound on `StudioMenuSurfaceSkin` / `StudioMenuRowSkin` / `StudioMenuCheckSkin` / `StudioMenuHeadingSkin` / `StudioMenuShortcutSkin`, quiet resting checked/radio rows with crisp accent marks, flat borderless submenu triggers, concentric row radii, tabular LTR shortcuts, preserved mount-time `default_checked` ownership.
- [x] **`DopesheetEditor`** — Exported dopesheet skins, `@item_group` 3-mode radio strip, fixed `ds_headers` 28px bottom clip (`clamp(0dp, sheet_height, 100% - ruler_height)`), semantic typography tokens + compact `< 300dp` 2× quaternion readout reflow, clean Dark/Slate/Light/HC themes.
- [x] **`TimelineEditor` / `DopeSheet` / `CurveEditor`** — Exported transport/readout/track skins, `@item_group` 4-button transport & 3-mode radio, converged `TimelineSplitPanel` onto `SplitHandleSkin`, `state_scope timeline_track_row` `.focus_within` reveal for Mute/Lock, preserved all 6 `FocusMode::None` keys & part aliases.
- [x] **`CanvasEditors` / `BezierCurve` / `GradientRamp`** — Exported `StudioCanvasSkin` / `CanvasFocusSkin` / `StudioCurveHandleSkin` / `StudioGradientStopSkin`, split clean single-branch `CurveHandleSlider` / `StopHandleSlider`, circular `corner_smoothing: 0.0` curve handles, and 4×4 tiled 8-stop alpha checkerboard behind `GradientRamp`.
- [x] **`NodeGraph`** — Exported graph surface/status skins, elevated rejected-connection banner with 4dp inset & `has_slot(actions)` header collapse, preserving retained `.fret` cards (`jellyflow`), 0 B warmed frames, and `WakeDemand::Parked`.
- [x] **`FrameHistoryBarChart` / `ProfilerFlameGraph`** — Exported `StudioChartSurfaceSkin` / `StudioChartPlotSkin` / `StudioChartMetricSkin` / `StudioFlameSpanSkin`, recessed plot + outlined alternating flame spans fixing Light-theme visibility, LTR budget legend chips, `u64::MAX` tabular readout, and preserved zoom `2.0/0.5/0.0` + span `"12:3"` contracts.
- [x] **`DevTools` / `DevToolsElement`** — Exported `StudioDevTools*Skin` family, fixed inline `DevToolsElement` vertical stacking inside `host_slot("element_rows")`, flat interactive `StorePathRow` with redacted lock icons, elastic narrow-2× `flow` toolbars, and preserved RTL focus/HC/dual-virtual-pool invariants.
- [x] **`CodeEditor` (`compound/code_editor.fret`)** — Exported 8 `StudioCode*Skin` skins, replaced raw `1.5x` line heights with `$StudioTokens.font.leading_relaxed`, unbroken >450px 1px gutter hairline verified on GPU, `@container` narrow-2× header wrap, circular `corner_smoothing: 0.0` dirty dot, 8dp diagnostic clearance, and non-washed translucent minimap slider border.

---

## 5. Studio Gallery Hygiene

- [x] **`Gallery` (`registries/fret-ui-studio/src/gallery.fret`, `GalleryTint`, `GalleryDensityPicker`)** *(Plan 71 RTX 4090 verified)* — Verified Dark, Light, High Contrast, RTL, and compact heights on RTX 4090 with zero stray lines, zero bottom clipping on `Diagnostics`, and pure neutral graphite palette discipline.

---

## 6. Sub-Domain Benchmark Matrix, Shared Infrastructure Reuse & User Customization

Unlike `@fret_ui/app` (where `shadcn/ui` v4 + `Base UI` cover ~85% of surface patterns),
`@fret_ui/studio` targets high-density direct manipulation, multi-object `Mixed` consensus,
atomic undo transactions, and narrow `260dp` docks. Studio components therefore combine **one
shared visual chassis** (Section 0: Zed Graphite + Rerun tabular quietness + Blender 4.x column
grammar) with **six specialized open-source/industry benchmarks**:

| Studio Component Family | Primary Reference Benchmarks | Reusable Composable Pattern (Plan 85–86 Target) |
| --- | --- | --- |
| **Workbench Chrome & Docking** (`WorkbenchTitlebar*`, `DockTabBar*`, `SplitPanel`, `MenuBar*`, `ToolStrip*`, `StatusBar*`) | **Zed** (`crates/ui`, `crates/workspace`), **VS Code**, **Figma** | Seamless single-border tabs, `24/28dp` unified baseline, `popLayout` tab-close reflow (Plan 80), priority overflow collapse, and live two-key chord readouts in `StatusBar` (Plan 83). |
| **Inspector & Numeric Controls** (`InspectorSection*`, `PropertyRow*`, `ScrubNumber`, `Vec2/3/4Row`, `Asset/EntityReferenceField*`) | **Blender 4.x** (`editors/interface`), **Figma Design Panel**, **Godot 4** | Decompose into `PropertyRowRoot` + `Label` (`split_scope` alignment + override bar) + `Control` slot + `Accessories` slot (keyframe diamond, reset, lock, binding chip) rather than boolean-flag explosion; keep atomic `Begin/Update/Commit/Cancel`, relative multi-select scrub, and `Mixed` state. |
| **Outliner, Asset Grid & Logs** (`TreeOutliner*`, `OutlinerRow*`, `AssetGrid*`, `LogConsole*`) | **Blender Outliner**, **Rerun**, **VS Code Tree** | Domain-agnostic `trailing` action slots with hover/active progressive disclosure (3D eye/lock, DAW mute/solo, UI export), 3-zone `Sortable` drop indicator + `spring_load_delay` auto-expand (Plan 81), `F2` inline rename, and variable-height `@virtual` log expansion with zero scroll jump (Plan 79). |
| **Color, Gradient & Curve** (`ColorPickerPopover*`, `ColorField`, `GradientRamp`, `BezierCurve`) | **Adobe Spectrum Color**, **Figma**, **Blender Color Ramp** | OKLCH / Display P3 gamut boundary curves, HDR EV exposure, live APCA/WCAG contrast readouts (Plan 85), and composable `ColorPickerRoot` / `Area` / `HueSlider` / `AlphaSlider` / `ChannelInputs` / `Swatches`. |
| **Graph & Timeline Editors** (`NodeGraph`, `TimelineEditor`, `DopesheetEditor`, `CurveEditor`) | **Blender Shader/Graph**, **Rive**, **AE** + `jellyflow` / `dopesheet` | Thin adapters over Fret's Rust engines plus composable `.fret` `NodeCard*` / track-header primitives so material, blueprint, and audio editors customize cards without engine forks. |
| **Profiler & DevTools** (`ProfilerFlameGraph`, `FrameHistoryBarChart`, `DevTools*`) | **Tracy Profiler**, **Chrome DevTools**, **Rerun Viewer** | Frame-budget markers (`16.6ms` / `8.3ms`), tabular timestamps, inertial trackpad zoom/pan (Plan 83), and `selectable: true` diagnostics. |

### Shared UI Infrastructure & Motion Reuse

- **100% shared headless & physics core**: Studio directly inherits every `fret-core` and
  `fret-base` capability (`@virtual` dynamic heights, `popLayout` FLIP, `Sortable` DnD, two-key
  chords, trackpad pinch/inertia, `Display::Contents` triggers, `0 B` steady-state,
  `WakeDemand::Parked`).
- **Shared `@fret_ui/app` foundation via `app_bridge.fret`**: `@fret_ui/studio` depends on
  `@fret_ui/app` and bridges its graphite tokens onto `AppTokens`. Studio reuses App's compound
  overlay/menu/tab/sortable mechanics and `snappy` / `smooth` motion skins (zero overshoot;
  expressive `bouncy` presets stay restricted to `@fret_ui/game`), while overriding palette,
  `24/28dp` compact density, `4dp` technical radii, and crisp inset focus cues.

### Four-Layer User Customization Ladder

Users customize `@fret_ui/app`, `@fret_ui/studio`, and `@fret_ui/game` cleanly without forking
component source code or breaking frozen `@fret(1)` / `ADR-0012` / `ADR-0027` contracts:

1. **Layer 1 — Theme & Token Overrides (`@theme(apply: [...])`)**: Swap palette, sharp `0dp` vs
   rounded radii, density tiers (`compact` / `studio_standard` / `touch`), typography, and motion
   duration tokens with zero remounting.
2. **Layer 2 — Skin Composition & Mod `export part` (`skin: [...]`, `...root`, Mod overrides)**:
   Replace or layer visual paint, borders, shadows, and motion curves (`@transition` /
   `@animation` / `.spring(...)` / `.cubic_bezier(...)`) on any exported part while keeping
   headless behavior intact.
3. **Layer 3 — Compound Primitives & Named Slots (`*Root` / `*Trigger` / `*Content` / `slot`)**:
   Compose arbitrary subtrees, custom accessories (e.g., `OutlinerRow` trailing buttons,
   `PropertyRow` editors, `PopoverRoot` + `Calendar`, `DrawerRoot` + `DrawerHandle`), and reorder
   or omit chrome without prop explosion.
4. **Layer 4 — Headless & Custom Graphics Escape Hatch (`wraps headless::*`, `CustomMaterial`,
   `RenderSlot`)**: Build fully bespoke visuals or WGSL shaders directly on top of Fret's headless
   controllers, keyboard/focus/A11y contracts, and transaction receipts.
