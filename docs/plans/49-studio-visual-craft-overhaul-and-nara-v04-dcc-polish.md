# Plan 49: Data-First Studio Visual Craft Overhaul & v0.4 DCC Editor Component Polish

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Tier A (`P49-W1` || `P49-W4A` Host/Dock/Dopesheet/DevTools Core) -> Tier B (`P49-W2` || `P49-W3` + Profiler Charts) -> Adversarial Audit & Visual Verification -> Full CI-Parity Verification
- **Authoritative Specs**: [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [Architecture](../architecture.md), [`@fret(1)` Language Spec](../fret-language-spec.md), [AGENTS.md](../../AGENTS.md)

## Goal

Elevate `@fret_ui/studio` to a calm, high-density "Data-First Studio" visual hierarchy and deliver the remaining P1/P2 DCC editor components, profiling charts, and native pop-out chrome polish:

1. **Data-First Studio Visual Craft Overhaul**: Introduce dedicated quiet field tokens (`border.field_edge`, `border.quiet_edge`, `action.idle`), unify `ScrubField` into a recessed single-pill control with colored axis-letter scrub targets and right-aligned tabular numerals, enforce uniform column alignment across `PropertyRow`/`VectorRow` (with gold-filled keyed and blue-hollow animated keyframe diamonds, eliminating stacked `"Keyed"`/`"Animated"` status rows, plus clean narrow-pane `<= 300dp` horizontal XYZ sub-rows), quiet Outliner resting action columns across both inline and virtual row-pool paths, quiet resting `ToolStrip`/`IconButton` chrome with priority overflow menus, and add `Standard` as the default `Gallery` density alongside `Compact`/`Comfortable`/`Touch`.
2. **P1 Inspector, Outliner & Form Craft**: Add optional inline steppers and external `error`/`invalid` state to `ScrubNumber` and `Vec2/3/4Row`, `InspectorSection` icon/reset/actions slot, `PropertyRow` override marker slot and `Vec3Row` uniform-scale chain/lock glyph, `TreeOutliner` first-party `GuidePaint` indent guides with unified drop-line indicators, `TagInput` responsive error + Retry layout, and `Rating` half-star numeric preview.
3. **P1 Studio Workspace Controls**: Ship `ReorderableList`, `LogConsole` selected-row details split pane, `DataTable` filter-chip toolbar and column configurator, `ContextMenu` `disabled_reason` + aligned shortcut column + platform-aware shortcut formatter, mountable `BezierCurve` and `GradientRamp` kits, and an official Workbench frameless titlebar recipe.
4. **P2 Profiling, Dock Parity, Pop-Out Native Chrome & i18n A11y Hooks**: Ship `FrameHistoryBarChart` and interactive `ProfilerFlameGraph`, align Dock overflow menus with icons/dirty dots/close buttons, add pop-out custom client titlebars with macOS traffic-light safe bounds and Windows Snap Layout integration, expose dynamic `NamedIcon` props consistently across Studio components, and provide structured i18n-ready `DopesheetA11ySummary` event hooks.

## Wave Partition

### Tier A (Disjoint Parallel Waves)

- **`P49-W1` (Data-First Studio Visual Craft Overhaul Across Tokens, Inspector, Outliner, ToolStrip & Gallery)**:
  - Add dedicated quiet edge/action tokens (`border.field_edge`, `border.quiet_edge`, `action.idle`) across all 4 Studio themes (`dark`, `slate_dark`, `light`, `high_contrast`) without degrading global `border.control` or `high_contrast` visibility.
  - Redesign `ScrubField` and `VectorRow` / `InspectorChannelField` into unified recessed single-pill inputs with colored axis letters (`X`/`Y`/`Z`/`W`) serving as independent scrub zones and right-aligned tabular numerals; reserve a consistent trailing action column so `Position`, `Rotation`, and `Scale` numeric fields align cleanly across rows.
  - Replace redundant stacked `"Keyed"` / `"Animated"` caption rows with crisp filled-gold (keyed) and hollow-blue (animated) keyframe diamonds while preserving driven/error/read-only/mixed callouts; add responsive narrow-pane (`<= 300dp`, computed from label ratio + font scale + action budget rather than a brittle fixed width) horizontal XYZ sub-row layout beneath the label + actions row.
  - Quiet Outliner resting action columns in **both** inline (`WorkbenchOutlinerRow`) and virtual pooled (`OutlinerPoolActions`) implementations: show only Eye at rest, reveal Lock when locked, and show Lock + Layer on hover/selection while preserving reserved slots (keeping all actions visible in `touch` and `high_contrast`).
  - Quiet resting `ToolStrip` / icon buttons (transparent resting surface, filled active pill, reserved accent color for selection/focus/range), add `ToolStrip` priority overflow menu support, and promote `Standard` as the default `Gallery` density.
  - Lock geometric alignment (`y` equality across XYZ fields and `x` column alignment across `Position`/`Rotation`/`Scale` in wide and narrow `295dp` containers) into headless layout tests, inspect before/after PNGs via `read_file`, and deliberately update affected visual goldens.

- **`P49-W2` (P1 Inspector, Outliner & Form Extensions)**:
  - Add optional inline increment/decrement steppers and external `error`/`invalid` state + message hooks to `ScrubNumber` and `Vec2/3/4Row`.
  - Add `InspectorSection` icon, reset, and trailing actions slots; add `PropertyRow` override marker slot and `Vec3Row` uniform-scale chain/lock toggle glyph.
  - Wire first-party `GuidePaint` tree indent guides and unified insert-before/inside/after drop-line indicators into `TreeOutliner` (both inline and virtual pooled modes, LTR and RTL).
  - Upgrade `TagInput` with responsive error + Retry banner layout and add half-star numeric preview readout to `Rating`.

### Tier B (Disjoint Parallel Waves After Tier A Merges)

- **`P49-W3` (P1 Studio Workspaces: `ReorderableList`, `LogConsole` Split Details, `DataTable` Filters, `ContextMenu` Shortcuts & Curve/Gradient Kits)**:
  - Ship `ReorderableList` with drag handle, keyboard reorder (`Alt+Up`/`Alt+Down`), and live drop indicator in `@fret_ui/studio`.
  - Add selectable row + collapsible details split pane to `LogConsole` (compatible with both standard and compact single-row toolbar modes).
  - Add filter-chip toolbar and column visibility/order/width configuration menu to `DataTable`.
  - Extend `ContextMenu` with `disabled_reason` tooltips/subtitles, shared right-aligned shortcut column geometry, and cross-platform shortcut formatting (`⌘` on macOS vs `Ctrl+` on Windows/Linux).
  - Ship mountable `BezierCurve` and `GradientRamp` editor kits plus an official Workbench frameless titlebar recipe.

- **`P49-W4` (P2 Profiler Visuals, Dock Overflow Parity, Pop-Out Native Chrome, `NamedIcon` & `DopesheetA11ySummary`)**:
  - Ship `FrameHistoryBarChart` (frame-budget threshold lines + hover tooltip) and interactive zoomable/selectable `ProfilerFlameGraph` backed by `fret-devtools` profiler spans.
  - Bring Dock tab overflow menus to parity with tab strips (tab icons, dirty indicators, and direct close actions).
  - Add pop-out window custom client titlebar chrome with macOS traffic-light safe-area insets and Windows Snap Layout maximize-button hit-test support in `crates/fret-host`.
  - Standardize dynamic `NamedIcon` prop support across Studio components and expose structured i18n-friendly `DopesheetA11ySummary` event hooks in `kits/fret-dopesheet`.

## Acceptance Criteria

- Wide (`>= 1280dp`), narrow (`295dp`), light, dark, high-contrast, touch, and 2x RTL visual captures of the redesigned Inspector, Outliner, ToolStrip, Gallery, and new Studio controls are inspected via `read_file` with zero clipping, overlap, or misalignment.
- Headless geometric layout tests assert exact horizontal XYZ alignment and uniform cross-row column widths for both hand-authored `VectorRow` and reflected `InspectorChannelField`.
- All `registries/` additions and edits are mirrored byte-for-byte into `kits/fret-ui-assets/assets/`, passing canonical `fret fmt`, `parity`, `gpu_goldens`, adversarial Codex P0/P1/P2 audit, and full CI-parity verification (Gates 1–4).
