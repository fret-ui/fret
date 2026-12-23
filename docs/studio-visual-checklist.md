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
[Plan 49 (Studio Craft Overhaul)](./plans/49-studio-visual-craft-overhaul-and-nara-v04-dcc-polish.md)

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

- [ ] **Graphite Dark tokens (`themes/dark.fret`)** — Pure neutral graphite ladder with zero blue cast, linear-light-calibrated 1px borders, restrained single studio accent reserved for focus/selection/active keyframes.
- [ ] **Studio Light tokens (`themes/light.fret`)** — Crisp neutral light chrome, unmistakable input/panel separation, passing HDR/warning/axis contrast.
- [ ] **High Contrast theme (`themes/high_contrast.fret`)** — >= 7:1 primary ink, >= 3:1 borders/controls/resize handles, zero blur, instant snap, unmistakable hover vs resting state.
- [ ] **Typography, Radius & Axis Scale** — `24/28dp` baseline parity, `4/6dp` `0.3` squircle radii, `tabular-nums` on scrubbers/rulers/logs/profilers, muted resting chrome.

---

## 1. Workbench Chrome, Docking & Navigation

- [ ] **`WorkbenchTitlebar`** — Clean title/document/action alignment, touch-safe targets, crisp light/dark/HC/RTL overflow handling.
- [ ] **`DockTabBar`** — Crisp tab strip without nested double-boxes, clean active tab top/bottom indicator, subtle close button reveal, overflow menu reachable.
- [ ] **`SplitPanel`** — Crisp 1px hairline divider at rest with clear hover/drag highlight, axis resize cursor, double-click reset.
- [ ] **`StatusBar`** — Quiet single-line bottom strip, tabular metrics, crisp separators.
- [ ] **`MenuBar`** — Tight desktop menu rhythm, clean active trigger pill, safe submenu navigation.
- [ ] **`ToolStrip`** — Crisp tool mode pills (Move/Rotate/Scale), readable shortcut hints in Dark/Light/HC, zero noisy chrome.
- [ ] **`IconButton` / `ToggleButton`** — Concentric `24/28dp` square targets, explicit `color:` inheritance across hover/selected/disabled/HC.
- [ ] **`Breadcrumb`** — Compact muted path ancestors, sharp current segment, LTR-isolated asset paths.
- [ ] **`StudioScrollArea`** — Overlay/thin scrollbars synchronized with single source of truth, zero layout shift.

---

## 2. Inspector, Numeric Scrubbers & Reference Fields

- [ ] **`WorkbenchInspector` / `PropertyInspector`** — Remove stray vertical hairline under Inspector header (observed in `studio-dark.png`); crisp `38%/62%` column alignment; zero overflow at narrow dock widths.
- [ ] **`InspectorSection`** — Quiet collapsible header with crisp chevron, clean bottom hairline, consistent inner padding.
- [ ] **`PropertyGroup` / `PropertyRow`** — Balanced label/control baseline, clear override bar + hover reset affordance, diamond keyframe icon, read-only lock + copy affordance.
- [ ] **`ScrubNumber`** — Clean subtle range fill bar without stray bottom underline artifact (check `Exposure` bar in `studio-dark.png`), crisp click-to-edit vs drag-to-scrub states, `Mixed` consensus badge, `tabular-nums`.
- [ ] **`Vec2Row` / `Vec3Row` / `Vec4Row`** — Crisp `2.5–3dp` X/Y/Z/W left color hairlines (no full-box neon tint), shared numeric baseline, proportional-link affordance.
- [ ] **`ColorField`** — Crisp swatch border, readable HDR/EV badge in Light/Dark/HC, clean alpha checkerboard contrast.
- [ ] **`ColorPickerPopover` / `WorkbenchColorPicker` / `ColorPickerPalette`** — Crisp SV square/hue/alpha handles, accurate RTL marker alignment, active mode never overridden by hover, unbounded HDR/EV numeric parity.
- [ ] **`AssetReferenceField` / `EntityReferenceField`** — Dashed outline when unassigned, selectable diagnostic path, clean picker/clear triggers.
- [ ] **`AssetPickerPopover` / `AssetPickerRow`** — Crisp search header, clear thumbnail + metadata hierarchy, explicit hover/selected contrast.
- [ ] **`PreviewInspector` / `PreviewAssetRow`** — Clean asset preview card, LTR-isolated raw paths, aligned metadata rows.

---

## 3. Outliner, Collections, Tables & Logs

- [ ] **`TreeOutliner` / `TreeOutlinerRow` / `OutlinerRow`** — Quiet resting rows, compact selection accent bar always visible, progressive reveal for eye/lock toggles, crisp drag-and-drop insertion line & spring-load highlight.
- [ ] **`WorkbenchOutliner` / `WorkbenchOutlinerRow`** — Unified outliner chrome matching `TreeOutliner` density and scrollbar sync.
- [ ] **`AssetGrid` / `AssetTile`** — Clean tile proportion, single-line ellipsis captions without mid-word breaks, crisp drag/drop capture feedback.
- [ ] **`DataTable`** — Aligned sticky headers, crisp column resize divider, hairline rows, clear multi-select/sort/filter badges (`gridloom-core v0.3.0`).
- [ ] **`ReorderableList`** — Crisp drag handle, clear drop indicator, smooth reorder feedback.
- [ ] **`LogConsole` / `LogRow`** — Zero bottom clipping at compact workbench heights (check `Diagnostics` in `studio-dark.png` at 860px height), selectable log body, crisp severity pills, compact single-row toolbar merge without overflow at `2×` text scale.

---

## 4. Command, Context Menus & Specialized Editors

- [ ] **`CommandPalette` (`CommandGroup` / `CommandOption` / `CommandSeparator`)** — Neutral graphite monochrome modal matching Plan 65 `cmdk++` polish (live bold match highlights, leading icons, `Kbd` pills, breadcrumbs).
- [ ] **`ContextMenu` / `Submenu`** — Compact desktop menu item height, clean icon/check alignment, trailing shortcuts, crisp border & shadow.
- [ ] **`DopesheetEditor`** — Upgraded to `dopesheet v0.5.0` (`LayerRevisions` playhead-only fast path, 1-2-5 `ValueAxis` ticks, variable row heights, Retime Cage, clean Dark/Light/HC themes, zero clipping at `2×` text scale).
- [ ] **`TimelineEditor` / `DopeSheet` / `CurveEditor`** — Clean ruler ticks, crisp keyframe diamonds, subtle grid hairlines, explicit drag/press feedback.
- [ ] **`CanvasEditors` / `BezierCurve` / `GradientRamp`** — Crisp control handles, clear selected handle ring, accurate color stops.
- [ ] **`NodeGraph`** *(Deferred — awaiting upcoming `jellyflow` refactor, Plan 64)* — Clean dark node cards, crisp pin alignment, smooth Bezier wires without clunky default arrows.
- [ ] **`FrameHistoryBarChart` / `ProfilerFlameGraph`** — High-contrast frame bars, readable non-hover baseline summary, clear selected span focus ring.
- [ ] **`DevTools` / `DevToolsElement`** — Clean split inspector/elements/style/perf chrome, selectable properties, reliable reset.

---

## 5. Studio Gallery Hygiene

- [ ] **`Gallery` (`registries/fret-ui-studio/src/gallery.fret`, `GalleryTint`, `GalleryDensityPicker`)** — Verify Dark, Light, High Contrast, RTL, and compact heights on RTX 4090 with zero stray lines, zero bottom clipping on `Diagnostics`, and pure neutral graphite palette discipline.
