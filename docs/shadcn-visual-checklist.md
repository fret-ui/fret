# `@fret_ui/app` `shadcn/ui` v4 Nova Polish & Wiring Ledger

This living checklist tracks every `@fret_ui/app` theme token group and component against
the **`shadcn/ui` v4 Nova** (`style-nova.css` + Base UI / Radix Neutral) benchmark, plus
Fret's Freeze B idiomatic exemplar standards (`.concentric`, `@item_group`, `@wire`, `inout?`,
3-tier motion, High Contrast, RTL, 2× text scale, and `0 B` steady-state allocations).

> **Sign-off rule (Anti-Goodhart):** A component may ONLY be marked `[x]` after a dedicated
> single-component 6-axis audit & polish pass verifies:
> 1. **Full Wiring**: all `@wire` roles match `wire_table.rs`, compound Roots use `inout?` (`T1`),
>    events/slots forward cleanly (`T2`/`T3`), and scroll shells partition `...root<Layout - pad>` (`T20`).
> 2. **Nova Visual & Geometry Parity**: exact `style-nova.css` proportions, `ring-1` elevation,
>    no legacy New York resting drop shadows, `.concentric` / `@item_group` where applicable,
>    plus High Contrast (`>= 7:1` text / `>= 3:1` non-text), RTL, 2× scale, and coarse targets.
> 3. **UX & 3-Tier Motion**: desktop cursor discipline, `SingleFocusOracle`, `PointerLease::claim_pressed`,
>    Frame-1 live redraw, tactile transitions/`@flip`/`Reveal`, `0ms` reduced-motion snap, `WakeDemand::Parked`.
> 4. **Real-GPU Visual Inspection**: rendered PNGs (Light, Dark, High Contrast, RTL, 2×, interactive states)
>    have been visually inspected via `read_file`, and `parity` / `craft_oracle` / `gpu_goldens` pass.

See also: [Component Craft Standards](./component-craft-standards.md) |
[Design System](./design-system.md) |
[Studio Visual Checklist](./studio-visual-checklist.md) |
[Game & HUD Visual Checklist](./game-hud-visual-checklist.md) |
[App Nova Polish Constitution](../.agents/skills/fret-component-craft/references/app-nova-polish.md)

---

## Phase 0 — Theme Foundation, Shared Chrome & Infrastructure

- [x] **Nova Neutral Light & Dark tokens (`themes/light.fret`, `themes/dark.fret`, `themes/pine_light.fret`)** — `border.ring` (`ring-foreground/10`), `surface.muted_subtle` (`muted/50` footer surface), Nova soft `Destructive` tint + hover tint, `radius.2xl` = `18dp`, linear-light calibrated edges.
- [x] **High Contrast, Density, Radius & Accent axes (`themes/high_contrast.fret`, `comfortable.fret`, `radius.fret`, `accent.fret`)** — Maintain `>= 7:1` primary text, `>= 3:1` UI borders/controls, `0ms` motion snap, zero blur, and brand-accent parity.
- [x] **Shared Chrome & Overlay Motion (`components/chrome.fret`, `overlay_motion.fret`, `popup_chrome.fret`)** — Decouple `FocusSkin`/`CloseButtonSkin`/`AppTextSkin` from `button.fret`; calibrate `ElevatedSurfaceSkin` to `ring-1` + calm shadows + Nova `DialogTitleSkin` (`size_lg`, `500`); verify `PopupMotionSkin` / `ModalMotionSkin` / `TactilePressMotionSkin`.
- [x] **Split monolithic `field.fret`** — Extract `input.fret`, `input_group.fret`, `number_field.fret` cleanly alongside `field.fret` while preserving `@fret_ui/app` public re-exports.

---

## Pilot Wave — Aesthetic & Exemplar Calibration (3 Components)

- [x] **`Button` / `IconButton` / `HoldButton` (`button.fret`)** — Nova variants (`Solid`, `Secondary`, `Outline`, `Ghost`, soft `Destructive`, `DestructiveSolid`, `Link` with native `text_decoration: .underline` + `3dp` offset), icon-tier sizes, zero resting Outline shadow, clean press detent, `rem` `pad_y` for 2× scale, loading focus retention (`focus_when_disabled = true`), verified 101/101 tests + real-GPU Light/Dark/HC/2× PNGs.
- [x] **`Card` / `CardRoot`..`CardFooter` / `Frame` / `FramePanel` (`card.fret`)** — Nova `16dp`/`12dp` spacing, `ring-1` border (zero resting drop shadow), `font_weight: 500` title, `@item_group` + automatic `.concentric` `corner_smoothing` flush `bg-muted/50` `border-t` `CardFooter`, `has_slot(footer)` collapsing empty footers to zero height/gap, verified real-GPU PNGs.
- [x] **`Dialog` / `DialogRoot`..`DialogClose` (`dialog.fret`)** — Fixed `T1` (`inout? open` + `default_open`), `T2` (`event open_change`), Nova `p-4 gap-4 ring-1` panel, `font_weight: 500` title, automatic `.concentric` flush `bg-muted/50` footer gated by `has_slot(footer)`, top-end ghost close button, `T20` scroll-shell padding partition + direct `scroll_view` body, verified 101/101 tests + real-GPU PNGs.

---

## Wave 1 — Core Leaf Primitives & Containers

- [ ] **`Separator` (`separator.fret`)**
- [ ] **`Kbd` / `KbdSequence` (`kbd.fret`)**
- [ ] **`Badge` / `StatusIcon` (`badge.fret`)**
- [ ] **`Skeleton` (`skeleton.fret`)**
- [ ] **`ButtonGroup` (`button_group.fret`)** — Migrate to pure `@item_group`.
- [ ] **`ScrollArea` (`scroll_area.fret`)**
- [ ] **`Avatar` suite (`avatar.fret`)**
- [ ] **`Progress` / `ProgressBar` / `Spinner` / `Meter` / `SparkBar` / `CapacityMeter` (`progress.fret`)**
- [ ] **`Alert` / `AlertRoot`..`AlertAction` (`alert.fret`)**
- [ ] **`Tag` (`tag.fret`)**
- [ ] **`Empty` / `EmptyState` / `EmptyRoot`..`EmptyContent` (`empty_state.fret`)**

---

## Wave 2 — Form Inputs & Choice Controls

- [ ] **`Field` / `FieldRoot`..`FieldSeparator` (`field.fret`)**
- [ ] **`FieldGroup` (`field_group.fret`)**
- [ ] **`Fieldset` (`fieldset.fret`)**
- [ ] **`Form` (`form.fret`)**
- [ ] **`Input` (`input.fret`)**
- [ ] **`InputGroup` suite (`input_group.fret`)**
- [ ] **`NumberField` (`number_field.fret`)**
- [ ] **`TextArea` (`text_area.fret`)**
- [ ] **`SearchInput` (`search_input.fret`)**
- [ ] **`PasswordInput` (`password_input.fret`)**
- [ ] **`PinInput` / `SecretPinInput` (`pin_input.fret`)**
- [ ] **`FileDropzone` (`file_dropzone.fret`)**
- [ ] **`Checkbox` (`checkbox.fret`)**
- [ ] **`CheckboxGroup` (`checkbox_group.fret`)**
- [ ] **`RadioGroup` (`radio_group.fret`)**
- [ ] **`Switch` (`switch.fret`)**
- [ ] **`Slider` / `RangeSlider` (`slider.fret`)**
- [ ] **`Toggle` / `ToggleGroup` (`toggle.fret`)** — Migrate to pure `@item_group`.
- [ ] **`Rating` (`rating.fret`)**

---

## Wave 3 — Navigation, Disclosure & Layout

- [ ] **`Tabs` suite (`tabs.fret`)**
- [ ] **`SegmentedControl` suite (`segmented_control.fret`)**
- [ ] **`Accordion` / `Collapsible` (`accordion.fret`)**
- [ ] **`Breadcrumb` suite (`breadcrumb.fret`)**
- [ ] **`Pagination` suite (`pagination.fret`)**
- [ ] **`Stepper` suite (`stepper.fret`)**
- [ ] **`Toolbar` (`toolbar.fret`)**
- [ ] **`ActionBar` (`action_bar.fret`)**
- [ ] **`PageHeader` (`page_header.fret`)**
- [ ] **`SettingsRow` (`settings_row.fret`)**
- [ ] **`ListRow` (`list_row.fret`)**
- [ ] **`MetricTile` / `ComparisonRow` (`summary.fret`)**
- [ ] **`ResizablePanelGroup` / `ResizablePanel` / `ResizableHandle` (`resizable.fret`)**
- [ ] **`AppSidebar` / `SidebarProvider` / `Sidebar*` (`app_sidebar.fret`)**

---

## Wave 4 — Overlays, Popovers, Menus & Command

- [ ] **`AlertDialog` / `ConfirmDialog` (`confirm_dialog.fret`)** — Fix `T1` (`inout? open`), Nova `AlertDialogMedia` & `bg-muted/50` footer.
- [ ] **`Sheet` / `Drawer` (`edge_overlays.fret`)** — Fix `T1` (`inout? open`), Nova + Vaul fidelity.
- [ ] **`Popover` suite (`popover.fret`)** — Fix `T1` (`inout? open`), Nova `p-2.5 gap-2.5 ring-1`.
- [ ] **`Tooltip` / `HoverCard` (`tooltip.fret`)** — Fix `T1` (`inout? open`).
- [ ] **`DropdownMenu` / `ContextMenu` / `MenuBar` / `Menu` / `Submenu` (`menu.fret`)**
- [ ] **`Select` suite (`select.fret`)**
- [ ] **`Combobox` / `Autocomplete` / `TagInput` (`combobox.fret`)**
- [ ] **`Command` / `CommandDialog` / `CommandPalette` (`command_palette.fret`)** — Fix `T1`, `.concentric`.
- [ ] **`ToastViewport` / `Toast` / `UndoToast` (`toast.fret`)**

---

## Wave 5 — Data, Virtualization, Media & DateTime

- [ ] **`Carousel` suite (`carousel.fret`)** — Fix `T1`.
- [ ] **`Sortable` suite (`sortable.fret`)**
- [ ] **`DataTable` / `Table*` (`data_table.fret`)**
- [ ] **`DataGrid` (`data_grid.fret`)**
- [ ] **`VirtualList` (`virtual_list.fret`)**
- [ ] **`VirtualGrid` (`virtual_grid.fret`)**
- [ ] **`Calendar` / `CalendarBody` (`calendar.fret`)**
- [ ] **`DateField` / `DateSegments` (`date_field.fret`)**
- [ ] **`TimePicker` / `TimeSegments` (`time_picker.fret`)**
- [ ] **`DatePicker` (`date_picker.fret`)**
- [ ] **`DateTimePicker` (`date_time_picker.fret`)**

---

## Final Integration & Showcase Sign-Off

- [ ] **Gallery & App Stories (`gallery.fret`, `registries/stories/src/app/*.fret`)**
- [ ] **Full 12-Scene Real-GPU Contact Sheet + Full CI Gate (`cargo test`, `kits`, `fuzz`, `parity`, `craft_oracle`, `completeness_matrix`, `gpu_goldens`, `universal_ux_sweep`, `check_boundaries.py`, `check_docs.py`)**
