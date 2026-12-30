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

- [x] **`Separator` (`separator.fret`)** — Single-node flattened unlabeled hairline (`border.default` `#E5E5E5`/`#2E2E2E`, HC `border.strong`), flex cross-axis `.fill` stretch matching Nova `self-stretch` + `shrink-0`, `...root` `Props<Surface, A11y>` ordering fix preserving caller `a11y_label` & semantic colors, verified real-GPU Light/Dark/HC/RTL/2× PNGs.
- [x] **`Kbd` / `KbdSequence` (`kbd.fret`)** — Nova `20×20dp` (`1.25rem`) square-minimum keycap (`font_weight: 500`), `KbdGroup` + custom icon/text `slot` via `has_slot()`, inverted Tooltip keycap styling with softened active chord prefix & HC 21:1 swap, physical LTR island in RTL, verified real-GPU Light/Dark/HC/RTL/2× PNGs.
- [x] **`Badge` / `StatusIcon` (`badge.fret`)** — Nova `BadgeVariant` (`Default`, `Secondary`, soft `Destructive`, `Outline`, `Ghost`) & `BadgeSize` (`Sm`, `Default` `20dp`/`1.25rem`, `Lg`), `pill: true` true semicircular ends (`corner_smoothing: 0.0`) degrading cleanly to `0dp` under `radius_sharp`, `slot prefix`/`slot`/`slot suffix` with `has_slot()` ornament edge tightening, `font_numeric: .tabular`, `StatusIcon` optical stroke scaling & `a11y_label` forwarding fix, verified real-GPU Light/Dark/HC/RTL/2×/Pine/Brand/Sharp PNGs.
- [x] **`Skeleton` (`skeleton.fret`)** — Nova `SkeletonShape` (`Default`, `Text`, `Circle`, `Card`) + `round` pill override (`corner_smoothing: 0.0`), `#EDEDED`/`#2A2A2A` adaptive contrast legible over Card & CardFooter, HC `1px #FFFFFF` border, opt-in `label` (`role: .status`, `aria_busy: true`) & `animated: false` `WakeDemand::Parked`, Tier-1 opacity pulse paused under `.reduced_motion`/`.high_contrast`, verified real-GPU PNGs.
- [x] **`ButtonGroup` (`button_group.fret`)** — Migrated to pure `@item_group` (zero `-1px` margins, zero outer clip/border/shadow), added Nova `ButtonGroupText` & auto-perpendicular `ButtonGroupSeparator`, removed `Button`'s wrapper `frame` via branched single-root `...root` forwarding (`DSL-04`), unified HC focus ring offset to `button_offset` (`1px`), verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs + `p87_button_group` GPU goldens.
- [x] **`ScrollArea` (`scroll_area.fret`)** — Nova `10dp` track + `6dp` `rounded-full` neutral thumb (`track_size` / `thumb_size` configurable), `T20` `Layout - pad` viewport partition, `slot viewport` / `slot empty`, dual-axis `corner`, `export skin` (`ScrollViewportSkin`/`ScrollTrackSkin`/`ScrollThumbSkin`) + `Skin<Paint, Motion>` on tracks/thumbs, viewport focus ring painted above opaque scrolled content via CSS-compliant post-child inset outline (`CORE-02`), verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs + `scroll_feedback` GPU goldens.
- [x] **`Avatar` suite (`avatar.fret`)** — True circular geometry (`corner_smoothing: 0.0`) across `Avatar`, `AvatarRoot`, `AvatarImage`, `AvatarFallback`, `AvatarBadge`, and new `AvatarGroupCount` (circular-to-pill count expansion + `context` group size inheritance), pure `@item_group` overlap eliminating fake `pad_start` hack, Nova `border.ring` subtle hairline + `surface.base` 2px cutout rings, `Avatar` deduplicated onto compound primitives, `Sm` badge hides inner icon, verified real-GPU Light/Dark/HC/RTL/2× PNGs.
- [x] **`Progress` / `ProgressBar` / `Spinner` / `Meter` / `SparkBar` / `CapacityMeter` (`progress.fret`)** — True pill caps (`corner_smoothing: 0.0`), added Base UI/Nova compound primitives (`ProgressRoot`, `ProgressLabel`, `ProgressValue`, `ProgressTrack`, `ProgressIndicator`) + `ProgressSize` (`Sm` 4dp Nova / `Default` 8dp / `Lg` 12dp), upgraded indeterminate progress to smooth RTL-aware horizontal shuttle sweep, added Lucide `Loader2Icon` (`$Icons.loader` in `@fret_ui/icons`) for `Spinner` (inheriting `currentColor` + `1rem` scaling) & `Button(loading: true)`, wired `headless::Meter` `change` event & `invalid` danger ink, refined `SparkBar` & `CapacityMeter` HC inset ticks, verified real-GPU Light/Dark/HC/RTL/2× PNGs.
- [x] **`Alert` / `AlertRoot`..`AlertAction` (`alert.fret`)** — Rebuilt `Alert` facade delegating 100% onto `AlertRoot` + `AlertTitle` + `AlertDescription` + `AlertAction`, collapsed empty icon/action wrappers via `has_slot(...)`, exported `AlertSurfaceSkin` with Nova `12dp×10dp` padding & 6 `StatusTone` contrasts, `1rem` icon optical line-1 alignment (`0.125rem`), responsive wrapping preventing narrow/2× text crushing, verified real-GPU Light/Dark/HC/RTL/2× PNGs.
- [x] **`Tag` / `TagDismiss` (`tag.fret`)** — True circular pill (`corner_smoothing: 0.0`) & optional `pill: false` chip, `TagVariant`/`TagSize`/`TagSkin`, built-in `rem`-scaled `icon` & `dismissible` / `TagDismiss` (matching shadcn `ComboboxChip` optical weight at 1× and 2×), `has_slot` optical edge tightening, fixed Dark-mode border visibility (`border.outline`), HC dashed disabled state, narrow-container truncation preserving prefix/dismiss, verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs.
- [x] **`Empty` / `EmptyState` / `EmptyRoot`..`EmptyContent` (`empty_state.fret`)** — Deduplicated `Empty`/`EmptyState` onto `EmptyRoot`..`EmptyContent`, collapsed empty action containers via `has_slot(...)`, eliminated `#00000000` via `.transparent`, exported 6 public skins, aligned Nova `radius_xl()` dashed border, `EmptyMedia(.Icon)` (`text.primary` on `surface.elevated`), refined title/description hierarchy, verified real-GPU Light/Dark/HC/RTL/2× PNGs.

---

## Wave 2 — Form Inputs & Choice Controls

- [x] **`Field` / `FieldRoot`..`FieldSeparator` (`field.fret`)** — Unified `FieldSkin` SSOT (`corner_smoothing`, elastic `0.25rem` `pad_y`, resting subtle danger halo + WCAG-compliant focused danger ring on Light/Dark/HC), added `Field(invalid: Bool)` + `change(String)` event, aligned `Field` description to stay muted when invalid (matching `FieldRoot`+`FieldDescription` & Nova `.cn-field-description`), horizontal `FieldLabel` optical baseline centering, composite loop keys in `FieldError`, `has_slot()` single-hairline `FieldSeparator`, exported 6 public skins, verified real-GPU Light/Dark/HC/RTL/2×/Narrow/Invalid PNGs.
- [x] **`FieldGroup` (`field_group.fret`)** — Optional `title` enabling pure-stack `<FieldGroup>` usage with full empty-header collapse (`title != "" || description != "" || has_slot(header_action)`), Nova `16dp`/`500` heading + muted description + `20dp` field rhythm, `flex_fit(1)` logical-end wrapping for `header_action` at 2×/RTL, HC `1px` danger error banner with `corner_smoothing`, exported `FieldGroupSkin` & `FieldGroupErrorSkin`, verified real-GPU PNGs.
- [x] **`Fieldset` (`fieldset.fret`)** — Added Nova `FieldLegendVariant` (`Legend` `size_lg` / `Label` `size_md`), optional `description` & `bordered` container, `slot legend` / `slot description`, exported `FieldsetSkin` & `FieldsetLegendSkin`, verified real-GPU Light/Dark/HC/RTL/2×/Narrow PNGs.
- [x] **`Form` (`form.fret`)** — Full `headless::Form` (`Label`, `Reset`, `Trigger`, `submit`/`reset` events, `provide form_message_mode`), `has_slot()` collapse eliminating `display: .contents` hacks on empty labels/actions, `FormActionSkin` with tactile `1px` press detent & wrapping action row, exported `FormSkin` & `FormActionsSkin`, verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs.
- [x] **`Input` (`input.fret`)** — Added `invalid: Bool` forwarded to `Field` (red label + border without blank error gap), forwarded `export part { root, label, description, error }`, per-side `has_slot(prefix)` / `has_slot(suffix)` optical padding tightening fitting `24dp` inline actions inside `32dp` Nova height, RTL-safe `numeric` (`direction: .ltr` + `.tabular`), unified onto `FieldSkin` SSOT, verified real-GPU Light/Dark/HC/RTL/2×/Focus/Parts PNGs.
- [x] **`InputGroup` suite (`input_group.fret`)** — Added `InputGroupTextarea` (vertical borderless multiline editor with three-state `inout?` + `default_value`), `InputGroupSkin` / `InputGroupAddonSkin` / `InputGroupTextSkin` unified onto `FieldSkin` SSOT, named `prefix`/`suffix` slots eliminating double focus rings on inline `InputGroupButton`, `rem`-scaled `InputGroupButton` icons, removed outer `group_content` halo clipping, verified real-GPU Light/Dark/HC/RTL/2×/Focus-Input/Focus-Btn PNGs.
- [x] **`NumberField` (`number_field.fret`)** — Unified onto `FieldSkin(invalid:)` SSOT + `Field(invalid:)`, `export on { change }`, `export part { root, label, description, error }`, `Icon(0.875rem)` inheriting `NumberStepSkin` ink (zero duplicate `@visual_from`), `.transparent`, `cursor: .default`, 2×-DPI-symmetric `$AppTokens.space.xs - 1px` inset, exported `NumberStepSkin`, verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs.
- [x] **`TextArea` (`text_area.fret`)** — Deduplicated 3 copy-pasted `text_area` branches into single `TextAreaFrame` via `inout?` commit-policy inheritance + `export on`, added `event change(String)`, `message_mode`, `fill error => slot error`, `export part { root, label, description, error }`, elastic `max(height * 1dp, 4.5rem)` + `0.5rem` `pad_y` + `1.5x` line height, forwarded `invalid` to `Field` & unified `TextAreaFrameSkin` onto `FieldSkin` SSOT, verified real-GPU Light/Dark/HC/RTL/2×/Focus/Invalid-Focus PNGs.
- [x] **`SearchInput` (`search_input.fret`)** — Added `event change(String)`, `invalid: Bool`, `.transparent`, `1rem`/`0.875rem` icons, stable `clear_size` eliminating 8dp 2× height jumps, exported `SearchClearSkin`, verified single focus ring on input & clear button across real-GPU Light/Dark/HC/RTL/2×/Focus PNGs.
- [x] **`PasswordInput` (`password_input.fret`)** — Removed `320dp` outer wrapper `col` (direct full-width `Field`), added `invalid`, `message_mode`, `fill error => slot error`, `export part { label, description, error }`, unified onto `FieldSkin(invalid:)` SSOT + 2×-DPI-symmetric `$AppTokens.space.xs - 1px` inset, exported `PasswordRevealSkin`, `1rem` lock/eye icons, preserved `secret: true` zero-plaintext redaction & reveal reset, verified 12/12 real-GPU PNGs.
- [x] **`PinInput` / `SecretPinInput` (`pin_input.fret`)** — Deduplicated onto shared `PinGroup`, exported `PinSlotSkin`, added `invalid`, `message_mode`, `fill error => slot error`, `export part { label, description, error }`, `radius_lg()` + `corner_smoothing`, flush `SecretPinControl` alignment, removed `opacity: 0.98` hack; Nova single-caret active-slot focus ring (`z_index: 10`, zero jitter), single group focus ring on range selection (`CTRL-02`) and `SecretPinInput`, zero-disclosure privacy & proxy-input focus oracle (`TOOL-07`), verified real-GPU PNGs.
- [x] **`FileDropzone` (`file_dropzone.fret`)** — Collapsed empty `files` container via `has_slot(files)`, exported `FileDropzoneSkin(invalid:)`, `FileDropzoneIconSkin` (`2.5rem` tile), `FileDropzoneBrowseSkin` (crisp non-focusable pill chip), replaced `opacity: 0.55` fade with calibrated disabled surface + `$AppTokens.text.disabled`, unified hint/keyboard-hint into single description node, verified narrow 300dp 2× wrapping & focus on real-GPU PNGs.
- [x] **`Checkbox` (`checkbox.fret`)** — Nova `16dp` square (`radius_xs` + `corner_smoothing`, zero resting shadow) with `14dp` check/minus glyphs, desktop `.default` cursor, explicit `disabled`/`invalid` merged with `aria_invalid`, `DSL-11`-powered disabled checked/indeterminate glyph legibility (4.56:1 Light / 4.50:1 Dark / 9.57:1 HC + dashed HC border, including inherited `Fieldset(disabled: true)`), first-line optical alignment at 2× text scale, verified real-GPU Light/Dark/HC/RTL/2×/Focus/States PNGs.
- [x] **`CheckboxGroup` (`checkbox_group.fret`)** — Deduplicated onto `CheckboxGroupRoot` + `CheckboxGroupSelectAll` + `CheckboxGroupItem`, switched resting rows to transparent (Nova style), removed obsolete pre-`DSL-11` 2px disabled row box & ambient shadow theme patches so disabled items match standalone `Checkbox` 100% (including HC dashed borders), added `invalid: Bool`, exported `GroupCheckboxSkin`, verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs.
- [x] **`RadioGroup` (`radio_group.fret`)** — True circular geometry (`corner_smoothing: 0.0`) on `RadioIndicatorSkin` (`16dp`) & `RadioDotSkin` (`8dp`), Nova filled-primary checked circle + inverted center dot, zero resting shadow, collapsed empty group label, added `invalid: Bool`, exported `RadioIndicatorSkin` & `RadioDotSkin`, sharp-radius square fallback, verified real-GPU Light/Dark/HC/RTL/2×/Focus/States PNGs.
- [x] **`Switch` (`switch.fret`)** — True pill track & circle thumb (`corner_smoothing: 0.0`, `SwitchSize { Sm, Default }`: `24×14dp` / `32×18.4dp`), `DSL-11` LTR/RTL disabled+checked thumb travel, calibrated Light/Dark disabled off/on polarity matching `disabled:opacity-50` & HC >7.6:1 contrast, `pad_x` breathing room on labeled triggers while preserving 34dp unlabeled width, desktop `.default` cursor, added `invalid: Bool`, exported `SwitchTrackSkin` & `SwitchThumbSkin`, verified real-GPU Light/Dark/HC/RTL/2×/Focus/States PNGs.
- [x] **`Slider` / `RangeSlider` (`slider.fret`)** — True pill track/fill & circular thumb (`corner_smoothing: 0.0`, degrading cleanly to `0dp` under sharp radius), collapsed empty header row, added `invalid: Bool`, exported `SliderThumbSkin` / `SliderTrackSkin` / `SliderFillSkin`, preserved `6dp` track / `16dp` thumb / 4px focus ring contracts, verified real-GPU Light/Dark/HC/RTL/2×/Focus/States PNGs.
- [x] **`Toggle` / `ToggleGroup` (`toggle.fret`)** — Migrated `ToggleGroup` & `ToggleGroupRoot` onto pure `@item_group` (zero outer clip or negative margins, full unclipped focus halos), added Nova `Default`/`Outline` variants, distinct rest/hover/pressed feedback for checked toggles across Light/Dark/HC (>=7:1 HC contrast), yellow HC focus border preserving cyan 2px inset checked bar, `invalid || aria_invalid`, `ToggleGroupRoot` `change(T?)`, exported `ToggleSkin` / `ToggleSizeSkin` / `ToggleGroupItemSkin`, verified real-GPU Light/Dark/HC/RTL/2×/Focus/States PNGs.
- [x] **`Rating` (`rating.fret`)** — Removed all 4 pre-`DSL-11` `when .disabled && .checked/.indeterminate` duplications, switched half-star clip from `overflow: .clip` to `clip_path` (0 `clipped_child` findings), added `invalid: Bool`, exported `RatingSkin` & `RatingItemSkin`, verified 36 CPU+GPU matrix combinations & real-GPU Light/Dark/HC/RTL/2×/Focus/States PNGs.

---

## Wave 3 — Navigation, Disclosure & Layout

- [x] **`Tabs` suite (`tabs.fret`)** — Verified all 6 `headless::Tabs` roles, `default_selected`/`disabled`/`indicator_space`, `export on { change, close }`, Nova `32dp` tray / `3dp` pad / `26dp` trigger, `.concentric`/`.parent_radius` (`7dp` Light/Dark, `6dp` HC with `1px` tray border) + `corner_smoothing`, removed artificial `72dp` min-width, vertical long-title wrapping, `DSL-11` disabled-selected & HC pressed `>= 7:1` polarity, exported `TabsListSkin`/`TabsTriggerSkin`, verified real-GPU Light/Dark/HC/RTL/2×/Overflow PNGs.
- [x] **`SegmentedControl` suite (`segmented_control.fret`)** — Added `default_selected`, `invalid || aria_invalid` (preserving danger border under keyboard focus), `.Sm`/`.Md`/`.Lg` tiers, fixed disabled-group indicator covering disabled tint, yellow HC focus border preserving 2px cyan inset bar, preserved 160ms spring `@flip` (`0ms` HC/reduced-motion), shared `SegmentPillSkin`, exported 3 public skins, verified real-GPU Light/Dark/HC/RTL/2×/Focus/States PNGs.
- [x] **`Accordion` / `Collapsible` (`accordion.fret`)** — `T1`/`T2` (`inout? open`, `open_change(Bool)`, `change(T?)`), native `text_decoration: .underline` + `3dp` offset (replacing fake `border_bottom` hack), `@item_group` `!.last_item` dividers, Nova `0.625rem` vertical padding (`px-0` body alignment), `1rem` 180° chevron, `clamp(0dp, .fit, 1fr)` narrow wrap alignment fix, exported 4 public skins, verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs.
- [x] **`Breadcrumb` suite (`breadcrumb.fret`)** — Deduplicated `Breadcrumb` facade onto compound primitives (`BreadcrumbRoot`..`BreadcrumbEllipsis`), Nova `0.375rem`/`0.25rem` rhythm, `0.875rem` RTL-mirrored chevron, `1.25rem`/`1rem` ellipsis, exported `BreadcrumbLinkSkin`/`BreadcrumbPageSkin`, verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs.
- [x] **`Pagination` suite (`pagination.fret`)** — Deduplicated `Pagination` onto all 7 WAI-ARIA compound primitives (`navigation -> list -> listitem -> button`), fixed broken double-slot forwarding in `PaginationLink` with clean `slot prefix`/`slot`/`slot suffix` + `has_slot(...)`, active `.Outline` (`border.choice`), optical `6dp` prev/next pad + `1rem` RTL-mirrored chevrons, exported `PaginationLinkSkin`/`PaginationEllipsisSkin`, verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs.
- [x] **`Stepper` suite (`stepper.fret`)** — Deduplicated onto all 7 compound primitives, explicit `corner_smoothing: 0.0` circular-to-pill badges (+ sharp-radius fallback), added `error_step: RowKey?` & `StepperItem(error: Bool)` while preserving 4-field `StepItem` compatibility, direct Frame-0 badge/title ink sync (`stepper_indicator_ink`/`stepper_title_ink`) for instant active & disabled-current HC contrast (`>= 7:1`), narrow title wrap fix, exported 5 public skins, verified real-GPU Light/Dark/HC/RTL/2×/Focus PNGs.
- [x] **`Toolbar` (`toolbar.fret`)** — Removed legacy `box_shadow`, Nova `surface.raised` + `1px border.ring` (`border.strong` in HC), `radius_xl()` + `corner_smoothing`, exported `ToolbarSkin(framed:)`, `clamp(0dp, .fit, 1fr)` narrow wrap, verified real-GPU Light/Dark/HC/RTL/2×/320px-Dark-RTL-2× PNGs.
- [x] **`ActionBar` (`action_bar.fret`)** — Collapsed empty `meta` & `actions` containers via `has_slot(...)`, anchored actions-only bar to logical `.end` (`has_slot(leading) ? .space_between : .end`), exported `ActionBarSkin(divider:)` (HC `border.strong`) and `ActionBarMotionSkin` (`0ms` HC/reduced-motion), verified 320dp + 2× wrapping & RTL on real-GPU PNGs.
- [x] **`PageHeader` (`page_header.fret`)** — Collapsed empty `leading`/`status`/`actions` via `has_slot(...)` (0px diff vs omitted), exported `PageHeaderSkin(divider:)` (HC `border.strong`), Nova `600` weight `1.25x` title + `text.secondary` description (`>= 7.6:1` Light/Dark, `19.09:1` HC), verified 320dp + 2× wrapping & RTL on real-GPU PNGs.
- [x] **`SettingsRow` (`settings_row.fret`)** — Collapsed empty trailing container via `has_slot(trailing) || has_slot()`, exported `SettingsRowSkin(divider:)` (HC `border.strong`), Nova `500` weight label, `1.5x` description, `.tabular` unit, verified stacked/horizontal/320dp + 2× wrapping & RTL on real-GPU PNGs.
- [x] **`ListRow` (`list_row.fret`)** — Fixed `fill leading => slot leading` bug in standalone mode, collapsed empty `trailing` via `has_slot(trailing)`, exported `ListRowSkin(selected:, disabled:)` (`.transparent`, `radius_md()`, `corner_smoothing`, `.default` cursor with `.pointer` only on enabled links), Nova `500` title, crisp HC selected+focused (`9.61:1`) & dashed disabled borders, verified standalone & listbox modes on real-GPU PNGs.
- [x] **`MetricTile` / `ComparisonRow` (`summary.fret`)** — Exported `MetricTileSkin` & `ComparisonRowSkin` (spreading Nova `ring-1` `PanelSkin`), Nova `size_sm / 500` eyebrow + `size_3xl / 600` `.tabular` KPI + optional `has_slot`-collapsed `action`/`footer` slots, responsive `< 18rem` 2-row `ComparisonRow` layout + RTL-safe `.ltr` currency/sign order, verified real-GPU PNGs.
- [x] **`ResizablePanelGroup` / `ResizablePanel` / `ResizableHandle` (`resizable.fret`)** — Explicit `corner_smoothing: 0.0` true semicircular Nova `4×24dp` pill grip (with `radius_sharp` square fallback), removed legacy resting `box_shadow`, `.transparent`, exported `ResizableDividerSkin`/`ResizableGripSkin`, `T1` `inout? sizes`, HC `15.05:1` clipped/unclipped focus, verified real-GPU Light/Dark/HC/RTL/2×/Focus + magnified grip crops.
- [x] **`AppSidebar` / `SidebarProvider` / `Sidebar*` (`app_sidebar.fret`)** — Fixed `wave_e2_sidebar` key & `Navigation` landmark forwarding via `w: .fit` outer nav container preserving native `Collapsible` width reveal, fixed `SidebarMenuButton` `fill trailing => slot trailing` on both tooltip/non-tooltip branches + `has_slot(trailing)`, collapsed `SidebarGroupLabel` out of collapsed icon rail (`display: collapsed ? .none : .auto`), removed legacy 3-layer & button shadows for Nova `ring-1` inset canvas + `corner_smoothing` + `1rem` icons + HC hover/selection polarity, exported 3 public skins, verified real-GPU Light/Dark/HC/RTL/2×/Collapsed/Inset PNGs + `compound_wave_e2` & `motion_craft` GPU suites.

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
