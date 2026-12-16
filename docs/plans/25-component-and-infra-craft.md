# Plan 25: Component-by-Component & Core UI Infrastructure Craft Alignment

> **Status**: Completed (All 7 waves `C1`–`C7` audited, visually verified on GPU, and merged to `main`)
> **Scope**: Methodical, deep, component-by-component and core-infrastructure polishing across `fret-core`, `fret-base`, `fret-compiler`, vertical kits (`fret-datetime`, `fret-table`, `fret-grid`, `fret-graph`, `fret-timeline`, `fret-dockspace`, `fret-game`), and all official registries (`@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, `@fret_ui/hud`).
> **Benchmarks**: Direct alignment against Floating UI, Base UI, Zag.js, React Aria, Embla Carousel, WAI-ARIA APG 1.2, Blender 4.x, Figma, Zed, Godot Editor, `gpui-kit`, and [Component Craft Standards](../component-craft-standards.md).

---

## Operating Principles

1. **No Shortcuts, Shared Abstractions First.** Treat complex components (`Carousel`, `DatePicker`/`Calendar`, `TagInput`/`Combobox`, `PinInput`, `FileDropzone`, `DataTable`, `Dockspace`, `NodeGraph`, `TimelineEditor`, `ScrubNumber`/`ColorPicker`, `RadialWheel`/`SlotTransfer`) as full state-machine and interaction engineering problems. Extract shared abstractions into `fret-core` / `fret-base` / shared skins rather than layering per-component patches.
2. **Fix Once, Ratchet Forever.** Every systemic authoring, contrast, focus, motion, layout, or state-precedence defect is locked into a `fret-compiler` craft lint, `fret preview --check` oracle, `fret-base`/`fret-test` conformance matrix case, or GPU visual golden in the same wave.
3. **Byte-for-Byte Asset Parity & Real-GPU Visual Verification.** Mirror every `registries/` edit into `kits/fret-ui-assets/assets/`, pass `parity`, pass real-GPU goldens (`pixel_tests`, `vello_layer`, `gpu_goldens`), and visually inspect rendered PNGs across Light, Dark, High Contrast, RTL, and 2x text scale before merging each wave to `main`.

---

## Wave Roadmap (`C1` → `C7`)

| Wave | Focus Area | Primary Crates / Registries | Industry References | Status |
| --- | --- | --- | --- | --- |
| **C1** | Core UI Infra + Compiler Craft Ratchets | `fret-core`, `fret-base`, `fret-data`, `fret-compiler` | Floating UI (`flip`, `shift`, `arrow`, `safePolygon`), Base UI, WAI-ARIA APG | Completed (`761df0585d`) |
| **C2** | Deep `Carousel` + App Overlays, Display & Navigation | `fret-base`, `@fret_ui/app` | Zag.js `carousel`, Embla Carousel, Base UI, coss-ui, Linear | Completed (`34d3d3c92b`) |
| **C3** | Deep DateTime Suite (`Calendar`, `DateField`, `DatePicker`, `DateTimePicker`, `TimePicker`) | `kits/fret-datetime`, `@fret_ui/app` | React Aria (`calendar`, `datepicker`), Zag.js (`date-picker`, `date-input`) | Completed (`761df0585d`) |
| **C4** | Specialized Forms (`PinInput`/`SecretPinInput`, `TagInput`/`Tag`, `SearchInput`, `FileDropzone`, `Form`/`Fieldset`/`InputGroup`) | `fret-core`, `fret-base`, `@fret_ui/app` | Zag.js (`pin-input`, `tags-input`, `file-upload`), Base UI, React Aria | Completed (`60ca608fe3`) |
| **C5** | Studio Workbench Core (`ScrubNumber`, `InspectorCheckbox`, `OutlinerRow`, `ColorPicker`, `ContextMenu`, `PropertyRow`, `LogConsole`, `Density`) | `fret-inspector`, `@fret_ui/studio`, `examples/editor` | Blender 4.x, Figma, Zed, `gpui-kit`, Zag.js `color-picker` | Completed (`74568f2262`) |
| **C6** | Studio Domain Kits (`NodeGraph`, `Dockspace`, `TimelineEditor`, `DataTable`, `AssetGrid`) | `kits/fret-{graph,dockspace,timeline,table,grid}`, `@fret_ui/studio` | Blender 4.x, Godot Editor, Figma, Zed, `gpui-kit` | Completed (`3213a579b5`) |
| **C7** | Game UI & HUD Suite (`WorldMarkerPool`, `SlotTransfer`, `NameplatePool`, `CastBar`, `TransitionCurtain`, `ResourceBar`, `RadialWheel`, `HoldAction`, `Inventory`, `TouchControls`) | `kits/fret-game`, `fret-base`, `@fret_ui/game`, `@fret_ui/hud` | AAA PC / Console / Handheld / TV HUD & multi-seat accessibility | Completed (`8fb2dcb1c4`) |

---

## Wave Acceptance Details

### Wave C1 — Core UI Infra & Compiler Craft Ratchets
- **Floating & Positioning (`fret-core`, `fret-data`)**:
  - Enable cross-axis alignment flip by default in `CollisionPolicy::Flip` and `FlipShift`.
  - Default `Shift` / `FlipShift` to `Stage::ALONG_EDGE` only (opt-in main-axis shift over anchor) so tooltips/hovercards do not occlude their trigger or abort `SafeCorridor`.
  - Wire `PlacedLayer.arrow` to `as part arrow` with `largestPossiblePadding` clamping and single-pass `alignmentOffset` reset (matching Floating UI `arrow`).
- **`SafeCorridor` (`fret-core/src/input/submenu.rs`)**:
  - Add behind-cursor & cross-axis `APEX_BUFFER` so quantized first diagonal steps and micro-tremor do not collapse the safe cone and prematurely close submenus.
- **Outside Secondary/Middle-Click Overlay Dismissal (`fret-core/src/input/pointer.rs`, `fret-base`)**:
  - Gate secondary/middle outside dismissal on `layer.kind != LayerKind::Modal` rather than `!layer.needs_dismiss_receipt()`, enabling one-click right-click switch from dropdown `Menu`/`Select`/`Combobox`/`Popover` into `ContextMenu`.
- **Controller-Silenced Live Regions (`fret-core/src/semantics.rs`)**:
  - Allow controllers to emit explicit `Some(LiveRegion::Off)` to override authored `aria_live: .polite`.
- **Scroll-Into-View (`fret-core/src/behaviors/focus.rs`, `layout/scroll.rs`)**:
  - Resolve horizontal `RevealAlignment::Start | End` via container `Direction` and deduct active non-virtual `Position::Sticky` header/footer bands in `reveal_rect_aligned`.
- **Shared `fret-base` Controller Foundations**:
  - `Toolbar`: auto-discover focusable child controls / descend to composite `focus_owner` when explicit `ITEM` parts are absent or wrap `Button`.
  - `role: .link`: skip `Space` activation on `ControlKind::Button` when resolved semantic role is `SemanticsRole::Link`.
  - `Form`: make single-line `Enter` submit await `CommitPolicy::Enter`/`Session` `EditReceiptDependency` identically to multiline `Ctrl/Cmd+Enter`.
  - `Meter`: prefer `value_text` for visual `reading_node` text and validate `value.is_finite()`.
- **Compiler Craft Lint Ratchets (`crates/fret-compiler/src/typecheck/lints/`)**:
  - Extend `string_semantic_prop` to `"side"`, `"presentation"`, `"pattern"`, `"appearance"` and exported `struct` fields.
  - Extend `unbounded_popup_width` to `fill popup`/`fill content` children, `role: .listbox | .menu`, and non-zero `clamp` minimums.
  - Generalize `pressed_shadowed_by_selection` to flag any later `when` rule writing `bg` over an earlier `.pressed` rule without excluding `.pressed`.
  - Add `border_color_without_border_width`, `dead_press_on_primitive`, `live_region_label_masks_body`, state-change `border_width` layout shift, and ancestor `hit: .none` propagation in `unprojected_control_pseudo` (starting opt-in/`allow` where existing registries need cleanup, then promoted to `"deny"` in each wave).

### Wave C2 — Deep `Carousel` + App Overlays, Display & Navigation
- **Deep `Carousel` Alignment**: Explicit `Idle`/`Focused`/`Dragging`/`Settling`/`Autoplay` state machine in `fret-base/src/controls/carousel.rs` aligned with Zag.js `carousel` and Embla Carousel (pointer drag via `SlopDragLease`, axis-locking, velocity/viewport-fraction snap threshold, skipping interactive slide children, `slides_per_page`/`slides_per_move`/`loop`/orientation/RTL, hover/focus pause with countdown resume, explicit `LiveRegion::Off` during autoplay, wrapping controls bar, tabular status, RTL-mirrored chevron triggers, and fixed `.pressed`/`autoplay_toggle` states).
- **App Overlay Recovery**: Restore tiered elevation `box_shadow` on `OverlaySurfaceSkin`, restore exposed-corner `0dp` flush radii + `OverlayEdge` on `Sheet`/`Drawer`, clamp `Select` popup width + `OptionSkin` `1px transparent` base border, fix `Combobox` concentric search radius, introduce `MenuItemKind`/`MenuItemVariant` enums + compact `2dp` item gap + `.pressed` guards, restore `CommandPalette` narrow-width responsive shortcut hiding + `DialogPresentation` + `100vh` clamp, hoist titles & add body `gap` in `Popover`/`HoverCard`/`ConfirmDialog`, fix 6-corner `ToastPlacement` + `labelled_by`/`described_by` in `Toast`/`UndoToast`.
- **App Display & Navigation**: Shared >= 3:1 `surface.track` token, `Meter` quality bands & width-fraction fill, `ProgressBar`/`SparkBar`/`CapacityMeter` ARIA bounds & contrast, `Separator` `aria_orientation` + vertical centering + `decorative`, `Breadcrumb` `list`/`listitem`, eliminate phantom empty-slot gaps (`Alert`/`EmptyState`/`Card`), `Pagination` wrapping, `Avatar` loaded/error fallback state machine, `Badge`/`Kbd`/`ButtonGroup`/`Skeleton` craft polish.

### Wave C3 — Deep DateTime Suite (`kits/fret-datetime`, `@fret_ui/app`)
- Synchronize real `UiTree` focus (`&mut UiTree`) on segment arrow nav and digit auto-advance (`DT-01`).
- Enforce `min_date`/`max_date` across `Calendar` page navigation, initial focus, and bounded arrow scans (`DT-02`).
- Differentiate range endpoints vs interior days with `.disabled` and `.pressed` guards (`DT-03`).
- Align RTL visual segment order with arrow navigation in `DateField` and `TimePicker` (`DT-04`).
- Full segmented typing UX: `TimePicker` auto-advance + `Backspace`/`Delete` + localized meridiem prefix match; `DateField` `Delete` + digit-pop `Backspace` + deferred-while-typing range validation (`DT-05`).
- `DatePicker` dialog focus transfer/restoration, non-reverting `close_popup()` on trigger toggle/collapse, conditional `aria_errormessage`, `4dp` gap & `100vh` clamp (`DT-06`).
- `DateTimePicker` Date-to-Time segment traversal, stale validation cleanup on segment clear, accurate incomplete-date error, `Escape` pending-digit cancel, invalid `TimeSegments` frame (`DT-07`).
- Remove permanent fake resting focus cues (`@visual_from(&grid, .focus_visible)` / `.focus_within`), restore outer `FieldSkin` focus halo, align segment height to `32dp` control baseline, skin `TimeSlotList` (`DT-08`).
- `Calendar` `Escape` in Month/Year drilldown, `role: .columnheader` inside grid, descriptive `drill_up` label with active month/year, non-shifting `1px` disabled nav border, localizable decade labels, remove phantom `presets`/`footer` gaps (`DT-09`, `DT-10`).

### Wave C4 — Specialized Forms (`PinInput`, `TagInput`/`Tag`, `SearchInput`, `FileDropzone`, `Form`/`Fieldset`/`InputGroup`)
- `PinInput` + `SecretPinInput(inout! value: Secret<String>)`, overwrite-on-occupied-slot & full-OTP paste replacement, slot-bounds pointer hit-mapping, visible caret + `invalid`/`active` focus halo precedence, CJK full-width digit normalization, typed `PinPattern` enum.
- `TagInput` & `Tag`: single Tab stop on `&input` + roving chip navigation (`ArrowLeft`/`ArrowRight`/`Backspace`/`Delete`) + focus restoration on chip unmount, clear query on multi-select accept, part-based `authored_chips` guard (closing filtered tag removal for both wrapped and raw `combobox(multiple: true)`), frame click forwarding + `4dp` gap + `Field` wrapper + HC >= 3:1 chip border + expose `on create`/`loading`/`local_filter`/`required`.
- `SearchInput`: live editor `.filled`/`.readonly` clear button visibility, `pad_y` 2x descender clearance, HC hover/pressed/focus parity, inherited `.disabled`, `SearchBox` role.
- `FileDropzone` & `fret-core/src/input/files.rs`: keyboard-accessible default, declarative `on drop` relay, `accept`/`multiple`/`max_files`/`max_file_size` validation & rejected drag-hover state + polite live announcements, `.disabled` styling & ARIA relations.
- `Form`/`Fieldset`/`Field`/`InputGroup`: fix `Form` `labelled_by` handle & empty `part label` + `reset` route, remove dead `Fieldset.appearance` + disabled/invalid legend ink, complete `InputGroup` `@visual_from(.focused, .invalid, .readonly, .disabled)` + truncation.

### Wave C5 — Studio Workbench Core (`@fret_ui/studio`, `crates/fret-inspector`, `examples/editor`)
- Fix `ScrubField` `part fill` z-order so Blender soft-range fill paints visibly above resting input background (`hit: .none`).
- Fix `InspectorCheckbox` checked/indeterminate checkmark contrast (`$StudioTokens.text.on_accent`, >= 7:1 HC).
- Fix `OutlinerRow`/inline `TreeOutliner` dead `on press` chevron (`button` with `on click` + `aria_expanded`).
- Fix `workbench_color_picker.fret` OKHSL `H`/`S`/`L` third-channel label and raise Curve editor stroke contrast on dark canvas.
- Raise `StudioDensityTokens` `touch` density to >= 44dp; harden `ColorPickerPopover` (`-4px` focus stroke, `aria_valuetext` degrees, alpha checkerboard, clamped width, motion), `InspectorChoiceField`, `PropertyInspector`, `PreviewInspector`, `PropertyRow`, `ContextMenu`/`MenuBar` (`MenuCaption` disabled ink + keyboard `select` parity), `Vec2Row`/`Vec4Row`, `LogConsole`, `ToggleButton`, `ToolStrip`, `Breadcrumb`, and `DevTools`.

### Wave C6 — Studio Domain Kits (`fret-graph`, `fret-dockspace`, `fret-timeline`, `fret-table`, `fret-grid`)
- `fret-graph`: fix WCAG 2.1.2 `Tab` keyboard trap; add `Ctrl/Cmd+A`, `+`/`-`/`0` zoom/fit, idle `Escape` deselect, arrow canvas pan, intersecting/directional marquee selection.
- `fret-dockspace` & `DockTabBar`: press-then-release close cancel, splitter double-click `0.5` reset, `UiTree::gesture_slop`, keyboard `Escape` cancel + overflow popup nav, `PointerRoute::Dock` for strip scroll buttons, touch-accessible dirty tab close, clean `240dp` label eliding.
- `fret-timeline` & `TimelineEditor`: `Space` play/pause, `Ctrl+A`/`Ctrl+X`/keyframe-step/`+`/`-` zoom, fix multi-seat `delete_selected_keys(input.seat)`, interactive mute/lock/group/loop/snap controls, render projected `loop_region`/`markers`/`range_bar`, share single `TimelineRuler` over `SplitPanel` in Split mode.
- `fret-table` & `DataTable`: cell `Home`/`End`/`Ctrl+A`/`Ctrl+Space`, group `ArrowRight`/`ArrowLeft`, leaf-text header `paint_drop_slot` fallback, `sort_direction` + `aria-sort` + right-aligned numeric sortable headers.
- `fret-grid` & `AssetGrid`: desktop explorer replace-on-click default, remove double Tab stop (`focusable: false` on non-virtualized `scroll_view`), empty state when `assets: []`, `AssetThumbnail` disabled ink.

### Wave C7 — Game UI & HUD Suite (`@fret_ui/game`, `@fret_ui/hud`, `kits/fret-game`, `fret-base`)
- `WorldMarkerPool` & `GameHudMount::project_world_markers`: center-relative `atan2`, centered rotation pivot, controller-projected onscreen `"◆"` vs offscreen `"→"`, HC occlusion, sharp-radius compliance, semantic hiding for inactive pool slots.
- `SlotTransfer` & `InventoryTransfer`: 2D row-stride `Up`/`Down` D-Pad/arrow nav, pointer `gesture_slop` + tap-pick/tap-drop, ARIA `grid`/`row`/`gridcell` + live drop-rejection announcements.
- `NameplatePool`: `direction: .ltr` on `&pool` + `backing: false` on embedded `VitalBar`; `CastBar`: negative `offset_x` under `when .rtl`; `TransitionCurtain`: `hit: .opaque` + modal focus trap; `ResourceBar`: remove hardcoded `direction: .ltr` on `&track` + `scale_x: 0.0` initial overlays.
- `RadialMenu`/`RadialWheel` `"cancel"` port + TV/handheld scaling + dense icon/short-label slot; systemic sharp-radius & HC-only `.disabled` dashed borders; `TouchControls` `direction: .ltr`; `fret-game/src/inventory.rs` `GamepadButton` + rotate + wall-kick + per-seat cursors + RTL; `HoldAction` controller-projected progress sync + live confirmation; `InventorySlotCard` `.pressed` precedence; `PauseMenuShell`/`SeatModalHost` `Escape` dismiss + `reduced_transparency`; `Hotbar` TV+2x scaling; systemic `aria_live` & empty-pool semantic hiding; `PromptLegend`/`CrossHotbar` 6-family glyphs; `StatDiffCard` formatted deltas + `▲`/`▼` cues; `TypewriterDialog` `GamepadSouth` + live state.
