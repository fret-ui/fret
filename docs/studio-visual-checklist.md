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

- [x] **`WorkbenchTitlebar`** *(Plan 71 RTX 4090 verified)* — Clean title/document/action alignment, touch-safe targets, crisp light/dark/HC/RTL overflow handling.
- [x] **`DockTabBar`** *(Plan 71 RTX 4090 verified)* — Crisp tab strip without nested double-boxes, clean active tab top/bottom indicator, subtle close button reveal, pinned-tab affordance, overflow menu reachable.
- [x] **`SplitPanel`** *(Plan 71 RTX 4090 verified)* — Crisp 1px hairline divider at rest with clear hover/drag highlight, axis resize cursor, double-click reset.
- [x] **`StatusBar`** *(Plan 71 RTX 4090 verified)* — Quiet single-line bottom strip, tabular metrics, crisp separators.
- [x] **`MenuBar`** *(Plan 71 RTX 4090 verified)* — Tight desktop menu rhythm, clean active trigger pill, safe submenu navigation.
- [x] **`ToolStrip`** *(Plan 71 RTX 4090 verified)* — Crisp tool mode pills (Move/Rotate/Scale), readable shortcut hints in Dark/Light/HC, zero noisy chrome.
- [x] **`IconButton` / `ToggleButton`** *(Plan 71 RTX 4090 verified)* — Concentric `24/28dp` square targets, explicit `color:` inheritance across hover/selected/disabled/HC.
- [x] **`Breadcrumb`** *(Plan 71 RTX 4090 verified)* — Compact muted path ancestors, sharp current segment, LTR-isolated asset paths.
- [x] **`StudioScrollArea`** *(Plan 71 RTX 4090 verified)* — Overlay/thin scrollbars synchronized with single source of truth, zero layout shift.

---

## 2. Inspector, Numeric Scrubbers & Reference Fields

- [x] **`WorkbenchInspector` / `PropertyInspector`** *(Plan 71 RTX 4090 verified)* — Removed stray vertical hairline under Inspector header; crisp `38%/62%` column alignment; zero overflow at narrow dock widths.
- [x] **`InspectorSection`** *(Plan 71 RTX 4090 verified)* — Quiet collapsible header with crisp chevron, clean bottom hairline, consistent inner padding.
- [x] **`PropertyGroup` / `PropertyRow`** *(Plan 71 RTX 4090 verified)* — Balanced label/control baseline, clear override bar + hover reset affordance, diamond keyframe icon, read-only lock + copy affordance.
- [x] **`ScrubNumber`** *(Plan 71 RTX 4090 verified)* — Clean subtle range fill bar without stray bottom underline artifact, crisp click-to-edit vs drag-to-scrub states, `Mixed` consensus badge, `tabular-nums`.
- [x] **`Vec2Row` / `Vec3Row` / `Vec4Row`** *(Plan 71 RTX 4090 verified)* — Crisp `2.5–3dp` X/Y/Z/W left color hairlines (no full-box neon tint), shared numeric baseline, proportional-link affordance.
- [x] **`ColorField`** *(Plan 71 RTX 4090 verified)* — Crisp swatch border, readable HDR/EV badge in Light/Dark/HC, clean alpha checkerboard contrast.
- [x] **`ColorPickerPopover` / `WorkbenchColorPicker` / `ColorPickerPalette`** *(Plan 71 RTX 4090 verified)* — Crisp SV square/hue/alpha handles, accurate RTL marker alignment, active mode never overridden by hover, unbounded HDR/EV numeric parity.
- [x] **`AssetReferenceField` / `EntityReferenceField`** *(Plan 71 RTX 4090 verified)* — Dashed outline when unassigned, selectable diagnostic path, clean picker/clear triggers.
- [x] **`AssetPickerPopover` / `AssetPickerRow`** *(Plan 71 RTX 4090 verified)* — Crisp search header, clear thumbnail + metadata hierarchy, explicit hover/selected contrast.
- [x] **`PreviewInspector` / `PreviewAssetRow`** *(Plan 71 RTX 4090 verified)* — Clean asset preview card, LTR-isolated raw paths, aligned metadata rows.

---

## 3. Outliner, Collections, Tables & Logs

- [x] **`TreeOutliner` / `TreeOutlinerRow` / `OutlinerRow`** *(Plan 71 RTX 4090 verified)* — Quiet resting rows, focused vs unfocused selection border differentiation, progressive reveal for eye/lock toggles, crisp drag-and-drop insertion line & spring-load highlight.
- [x] **`WorkbenchOutliner` / `WorkbenchOutlinerRow`** *(Plan 71 RTX 4090 verified)* — Unified outliner chrome matching `TreeOutliner` density and scrollbar sync.
- [x] **`AssetGrid` / `AssetTile`** *(Plan 71 RTX 4090 verified)* — Clean tile proportion, single-line ellipsis captions without mid-word breaks, crisp drag/drop capture feedback.
- [x] **`DataTable`** *(Plan 71 RTX 4090 verified)* — Aligned sticky headers, crisp column resize divider, hairline rows, clear multi-select/sort/filter badges (`gridloom-core v0.3.0`).
- [x] **`ReorderableList`** *(Plan 71 RTX 4090 verified)* — Crisp drag handle, clear drop indicator, smooth reorder feedback.
- [x] **`LogConsole` / `LogRow`** *(Plan 71 RTX 4090 verified)* — Zero bottom clipping at compact workbench heights, 24dp header parity, selectable log body, crisp severity pills, compact single-row toolbar merge without overflow at `2×` text scale.

---

## 4. Command, Context Menus & Specialized Editors

- [x] **`CommandPalette` (`CommandGroup` / `CommandOption` / `CommandSeparator`)** *(Plan 71 RTX 4090 verified)* — Neutral graphite monochrome modal matching Plan 65 `cmdk++` polish (live bold match highlights, leading icons, `Kbd` pills, breadcrumbs).
- [x] **`ContextMenu` / `Submenu`** *(Plan 71 RTX 4090 verified)* — Compact desktop menu item height, clean icon/check alignment, trailing shortcuts, crisp border & shadow.
- [x] **`DopesheetEditor`** *(Plan 71 RTX 4090 verified)* — Upgraded to `dopesheet v0.5.0` (`LayerRevisions` playhead-only fast path, 1-2-5 `ValueAxis` ticks, variable row heights, Retime Cage, clean Dark/Light/HC themes, zero clipping at `2×` text scale).
- [x] **`TimelineEditor` / `DopeSheet` / `CurveEditor`** *(Plan 71 RTX 4090 verified)* — Clean ruler ticks, crisp keyframe diamonds, subtle grid hairlines, explicit drag/press feedback.
- [x] **`CanvasEditors` / `BezierCurve` / `GradientRamp`** *(Plan 71 RTX 4090 verified)* — Crisp control handles, clear selected handle ring, accurate color stops.
- [x] **`NodeGraph`** *(Plan 64 RTX 4090 Dark/Light/HC verified)* — Upgraded `kits/fret-graph` to `jellyflow 0.19.0` thin wrapper (`-7,263` LOC net), real retained `.fret` node cards with inline controls & `< 0.05px` measured sockets, 0 B warmed frames, `WakeDemand::Parked`, dot-matrix grid, smooth 1.9px arrowhead-free two-tone shader noodles, and colored minimap.
- [x] **`FrameHistoryBarChart` / `ProfilerFlameGraph`** *(Plan 71 RTX 4090 verified)* — High-contrast frame bars, readable non-hover baseline summary, clear selected span focus ring.
- [x] **`DevTools` / `DevToolsElement`** *(Plan 71 RTX 4090 verified)* — Clean split inspector/elements/style/perf chrome, selectable properties, reliable reset.

---

## 5. Studio Gallery Hygiene

- [x] **`Gallery` (`registries/fret-ui-studio/src/gallery.fret`, `GalleryTint`, `GalleryDensityPicker`)** *(Plan 71 RTX 4090 verified)* — Verified Dark, Light, High Contrast, RTL, and compact heights on RTX 4090 with zero stray lines, zero bottom clipping on `Diagnostics`, and pure neutral graphite palette discipline.
