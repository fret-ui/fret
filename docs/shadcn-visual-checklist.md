# `@fret_ui/app` shadcn/ui Visual Fidelity Checklist

This living checklist tracks every exported `@fret_ui/app` theme token group and component against
the **`shadcn/ui` New York (Zinc Light & Dark)** visual standard, plus Fret's own native-desktop
high-contrast, RTL, 2x DPI, and zero-allocation motion guarantees.

> **Sign-off rule (Anti-Goodhart):** A checkbox may ONLY be marked `[x]` after:
> 1. All token, border, spacing, radius, typography, and anatomy details match the New York Zinc
>    benchmark without weakening any WCAG contrast, focus-ring, or hit-target test.
> 2. Real-GPU screenshots (Light, Dark, High Contrast, and interactive states where relevant) have
>    been visually inspected with `read_file` and confirmed free of overlap, clipping, washed-out
>    linear-light borders, or double-box artifacts.

See also: [Component Craft Standards](./component-craft-standards.md) |
[Design System](./design-system.md) |
[Studio Visual Checklist](./studio-visual-checklist.md) |
[Game & HUD Visual Checklist](./game-hud-visual-checklist.md) |
[Plan 65 (cmdk++)](./plans/65-command-palette-cmdk-parity-and-beyond.md) |
[Plan 66 (Toast / Drawer / FLIP)](./plans/66-micro-interactions-toast-drawer-flip.md) |
[Plan 67 (Component Parity & App Shell)](./plans/67-shadcn-component-parity-and-app-shell.md) |
[Plan 71 (shadcn/ui v4 Source Parity & Motion)](./plans/71-shadcn-v4-source-parity-motion-and-studio-game-visual-audit.md)

---

## 0. Theme Foundation & Linear-Light Calibration

- [x] **Zinc Light tokens (`themes/light.fret`)** — Crisp `#FAFAFA` / `#FFFFFF` surface lift, `#F4F4F5` muted/tray fill, opaque or linear-light-calibrated Zinc borders (`#E4E4E7` subtle, `#D4D4D8` default/input, `#71717A` strong choice rings), `#18181B` primary ink/accent, crisp focus halo.
- [x] **Zinc Dark tokens (`themes/dark.fret`)** — Clear elevation ladder (`#09090B` base, `#111113` card raised, `#27272A` Zinc 800 muted/tray elevated, `#18181B` overlay, `#3F3F46` pressed), crisp linear-light-calibrated Zinc borders (`#27272A` subtle, `#323238` default, `#3F3F46` input, `#52525B` strong) — zero muddy invisible borders.
- [x] **High Contrast theme (`themes/high_contrast.fret`)** — Maintains >= 7:1 primary contrast, >= 3:1 UI borders/controls, zero blur, dashed disabled edges, instant motion snap.
- [x] **Typography & Radius scale** — Inter Variable + JetBrains Mono, calm `500` medium labels/buttons (avoid chunky bold), `rounded-md` / `rounded-xl` concentric radii with squircle `corner_smoothing`.

---

## 1. Actions & Triggers

- [x] **`Button`** (`Solid` / `Secondary` / `Outline` / `Ghost` / `Destructive` / `DestructiveSolid` across `Xs`..`Xl` & `Icon`) — Crisp `h-9` (`36dp`) default proportion, subtle shadow on Solid/Outline, calm muted disabled state (no opaque battleship-gray solid block), immediate `.pressed` feedback.
- [x] **`IconButton`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Concentric square hit target, clean hover/press/focus ring, consistent icon sizing, explicit disabled ink inheritance.
- [x] **`HoldButton`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Smooth hold-progress fill without jarring border flicker, accessible cancel/complete cue.
- [x] **`ButtonGroup`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Seamless joined radii, crisp internal `1px` dividers, focus-visible `z_index` lift.
- [x] **`Toggle`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Muted `bg-accent` / `bg-muted` pressed-on surface, clean icon+label spacing, invalid danger border.
- [x] **`ToggleGroup`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Joined or spaced toggle tray matching shadcn New York proportions.
- [x] **`ActionBar`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Clean floating/docked toolbar surface with subtle divider and balanced action spacing.
- [x] **`Toolbar`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Roving-focus horizontal/vertical strip with consistent button height and separator rhythm.

---

## 2. Forms & Text Entry

- [x] **`Field` / `FieldGroup` / `Fieldset`** — `14px` `font_weight: 500` label, calm secondary helper copy, crisp danger validation message & border tint.
- [x] **`Form`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Consistent section vertical rhythm, right-aligned footer actions, and `ButtonInkSkin` disabled text clarity.
- [x] **`Input` / `InputGroup`** — Crisp `#E4E4E7` (Light) / `#3F3F46` (Dark) border, `shadow-xs`, concentric prefix/suffix slots, clean focus ring.
- [x] **`NumberField`** — Clean centered or well-proportioned value between `-` / `+` steppers (no awkward left-glued digit with huge empty gap), tabular numerals.
- [x] **`SearchInput`** — Leading search glyph, clean clear (`×`) button (`5dp` concentric reveal radius), optional trailing `Kbd` hint.
- [x] **`PasswordInput`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Clean inline reveal toggle icon with concentric padding and focus ring. Check that revealing the value preserves `secret: true` editor redaction.
- [x] **`TextArea`** — Matching `Input` border/radius/padding, clean multiline scroll and resize ergonomics.
- [x] **`PinInput` / `SecretPinInput`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Crisp segmented OTP cells with active-cell focus ring and group dash separator. `SecretPinInput` shows one bullet per filled slot and no visible caret.
- [x] **`FileDropzone`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Calm dashed border, subtle hover/drag-over elevation, clear icon + hint hierarchy.

---

## 3. Choices, Toggles & Range Values

- [x] **`Checkbox` / `CheckboxGroup`** — Crisp `16dp` `rounded-[4px]` box with visible resting border (`border.strong`), solid primary checked fill + crisp centered check/minus icon.
- [x] **`RadioGroup`** — Authentic shadcn New York `16dp` circle: crisp `1px` primary ring on `surface.input` + centered `8dp` solid primary dot (NOT an inverted thick donut!).
- [x] **`Switch`** — `36dp × 20dp` pill track, `16dp` centered smooth-gliding thumb with subtle shadow, crisp Light/Dark checked contrast.
- [x] **`Slider` / `RangeSlider`** — `6dp` (`h-1.5`) rounded track, solid primary fill, `16dp` circular thumb with crisp `1.5px` primary border & shadow that pops cleanly in both Light and Dark modes.
- [x] **`Select`** — Trigger matches `Input` height/border/chevron; popover matches `Menu` elevation, checked checkmark alignment, smooth scroll.
- [x] **`Combobox` / `Autocomplete` / `TagInput`** *(Plan 67 W1A completed & RTX 4090 verified across Light/Dark/HC + 2x RTL)* — Live bold matched-character `RichText` highlights, zero-alloc auto-hiding `ChoiceGroupSection`s with first-group separator suppression, leading icon + muted description `ChoiceRow` slots, keyboard-highlightable & localized `Create "{query}"` option row respecting IME & remote staleness.
- [x] **`Rating`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Crisp monochrome/amber stars with hover preview and keyboard accessibility.

---

## 4. Navigation & Wayfinding

- [x] **`SegmentedControl`** *(Plan 66 W1C FLIP pill + Zinc Dark tray calibration verified on RTX 4090)* — Removed legacy inner `SelectionMark` double-box; active pill glides smoothly via `@flip` spring; crisp Dark `#27272A` tray vs `#111113` pill contrast verified across Light/Dark/HC/RTL/mid-flight goldens.
- [x] **`Tabs`** *(Plan 66 W1C FLIP pill + Zinc Dark tray calibration verified on RTX 4090)* — `.Segmented` glides smoothly via `@flip` spring; `.Underline` indicator intact; crisp Dark `#27272A` tray vs `#111113` pill contrast verified.
- [x] **`Breadcrumb`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Calm muted ancestors, primary current page, crisp `/` or chevron separator, clean ellipsis/wrapping.
- [x] **`Pagination`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Ghost page buttons + Outline active page pill + Prev/Next chevrons.
- [x] **`Stepper`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Crisp numbered/checked circles, subtle connecting tracks, clear active/completed/upcoming contrast.
- [x] **`PageHeader`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Clean title/subtitle/actions horizontal rhythm and bottom divider.
- [x] **`SettingsRow`** — Balanced label/description on start and control aligned on end.
- [x] **`AppSidebar`** *(Plan 67 W1C completed & RTX 4090 verified across Light/Dark/HC/RTL expanded & icon-rail modes)* — Collapsible `204dp` expanded / icon-rail navigation sidebar with focus/hover tooltips when collapsed, grouped sections, pixel-unit `SplitPane` resizing, and responsive mobile drawer fallback.
- [x] **`ResizablePanelGroup`** *(Plan 67 W1C completed & RTX 4090 verified across Light/Dark/HC/RTL)* — N-pane draggable dividers built on extracted `SplitPane` controller with subtle pill grip handles, keyboard arrow resize, and collapsible min-size snap.

---

## 5. Overlays, Command & Feedback

- [x] **`CommandPalette` (`CommandGroup` / `CommandOption` / `CommandSeparator`)** *(Plan 65 shipped `5575ae5dad`)* — Monochrome Zinc modal, `cmdk++` fuzzy search with bold matched-character highlights, auto-hiding groups, leading icons, `Kbd` shortcut badges, nested sub-page breadcrumbs & back chevron, RTX 4090 visually verified.
- [x] **`Drawer` / `Sheet`** *(Plan 66 W0+W1B shipped `b956b63349`)* — Vaul-grade drag handle, `DragSpring` velocity continuity, rubber-band over-drag, multi-stop `snap_points`, RTX 4090 Dark/Light/HC/RTL visually verified.
- [x] **`ToastViewport` / `Toast` / `UndoToast`** *(Plan 66 W1A completed & verified on RTX 4090)* — Monochrome Zinc `.Neutral` default surface (reserving color for `.Success`/`.Warning`/`.Danger`/`.Info`), true Sonner depth-tucked collapsed stack (zero exposed unclickable back `×` buttons!), smooth hover/focus-within fan-out with all visible cards immediately dismissible, velocity-continuous swipe dismiss/rebound, in-place `ToastId` promise settlement.
- [x] **`Dialog` / `ConfirmDialog` / `AlertDialog`** — Crisp `rounded-xl` overlay card, balanced title/description/footer hierarchy, subtle top-right close button (`CloseButtonSkin`), coordinated scrim + blur (RTX 4090 `dual-dark`/`dual-light` verified).
- [x] **`Popover`** *(Plan 67 W2 completed & RTX 4090 verified across Light/Dark/HC/RTL)* — Shared `PopupSurfaceSkin` + `PopupArrow` seamless rotated border join on all 4 edges, tight body padding when footer is omitted, clean enter/exit scale+fade.
- [x] **`Tooltip` / `HoverCard`** *(Plan 67 W2 completed & RTX 4090 verified across Light/Dark/HC/RTL)* — Instant skip-delay warm-group switching via `TooltipProvider`, compact single-line pill with `3dp` trigger clearance and seamless `PopupArrow`, peer close veto & parked wake hygiene, clean `HoverCard` layout.
- [x] **`Menu` / `Submenu` / `ContextMenu`** *(Plan 67 W2 completed & RTX 4090 verified across Light/Dark/HC/RTL)* — Consistent item padding, leading check/radio slot alignment, trailing `Kbd` shortcut, submenu chevron, wired `safe-corridor` hover triangle (disableable via `safe_corridor: false`, stall-timeout parked), optional `PopupArrow` positioned outside scroll clip.
- [x] **`Alert`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Crisp icon + title + description alignment; neutral default vs subtle semantic `.Info`/`.Success`/`.Warning`/`.Danger` variants.

---

## 6. Containers, Disclosure & Data Display

- [x] **`Card` / `CardFrame` / `Frame` / `FramePanel`** — Crisp `1px` Zinc border (`#E4E4E7` Light / `#27272A` Dark), `rounded-lg`/`xl`, subtle `shadow-sm`, consistent internal header/body/footer padding.
- [x] **`Badge` / `StatusIcon`** — Compact `font_weight: 600` `12px` chip, clean `rounded-md` or `pill`, calm neutral secondary fill without harsh box border.
- [x] **`Tag`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Matching pill/chip geometry with crisp inline dismiss `×`.
- [x] **`Avatar`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Crisp circular fallback with centered initials, subtle ring, optional status dot.
- [x] **`Accordion` / `Collapsible`** *(Plan 71 RTX 4090 Contact Sheet + Motion Filmstrip verified)* — Hairline bottom dividers, smooth 200ms chevron rotation, clean focus ring and content reveal.
- [x] **`Separator`** — Crisp `1px` `#E4E4E7` (Light) / `#27272A` (Dark) hairline without linear-light disappearance.
- [x] **`Progress` / `ProgressBar` / `Meter` / `SparkBar` / `CapacityMeter` / `Spinner`** *(Plan 71 RTX 4090 Contact Sheet + Motion Filmstrip verified)* — Smooth `rounded-full` tracks (`#E4E4E7` / `#27272A`) with crisp primary/semantic fills, 150ms fill scale transition, 1000ms spinner, and tabular readouts.
- [x] **`Skeleton`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Calm borderless `r8` Zinc pulse fill matching surface hierarchy without harsh flashing.
- [x] **`Empty` / `EmptyState`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Centered icon badge, crisp title/description, balanced primary CTA.
- [x] **`Kbd`** *(Plan 67 W1C completed & RTX 4090 verified `Ctrl+K` / `⌘K` auto-platform formatting)* — Crisp micro keycap (`#F4F4F5` / `#27272A` with subtle bottom edge), automatic `⌘` / `Ctrl` chord formatting via `$env.shortcut_uses_command` + `format_key_chord` / `provide`/`consume`.
- [x] **`ListRow` / `MetricTile` / `ComparisonRow`** — Clean typographic hierarchy, tabular numerals, consistent row hover and padding.
- [x] **`ScrollArea`** — Overlay scrollbars that appear cleanly on hover/scroll without layout shift; smooth edge fades.
- [x] **`Carousel`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Clean prev/next circular buttons and subtle pagination dots.
- [x] **`DataTable` / `DataGrid`** *(upgraded `kits/fret-table` to `gridloom-core v0.3.0`: `display_rows()`, `project_logical_headers_into()`, `ColumnLayoutPatch`, `set_measured_column_width()`, `RemotePassthrough`, `EffectOwner`; RTX 4090 Dark/Light/HC+RTL 10k `table_showcase` verified)* — Crisp sticky headers, row hover/selection highlights, column resize handle feedback, hairline dividers.

---

## 7. Date & Time (`kits/fret-datetime` + `@fret_ui/app`)

- [x] **`Calendar` / `CalendarBody`** *(Plan 67 W1B completed & RTX 4090 verified across Light/Dark/HC/RTL/2x)* — Single typed month-grid snapshot in `kits/fret-datetime`, 2-month side-by-side layout (stacking gracefully on narrow viewports), continuous subtle range band with solid primary start/end caps (16.96:1–21.00:1 measured contrast + `today` dot priority), Month/Year dropdown jump.
- [x] **`DatePicker` / `DateTimePicker`** *(Plan 67 W1B completed & RTX 4090 verified across Light/Dark/HC/RTL/2x)* — Leading quick-presets sidebar (`Today`, `Last 7 days`, `Last 30 days`, `This quarter`) with `1px` vertical divider anchored to host-injected `today`, RTL mirroring, graceful vertical stack at 2x text scale.
- [x] **`DateField` / `DateSegments` / `TimePicker` / `TimeSegments`** *(Plan 71 RTX 4090 Contact Sheet verified)* — Matching `Input` chrome, crisp active-segment focus highlight, tabular numerals.

---

## 8. Showcase & Gallery Hygiene

- [x] **`Gallery` (`registries/fret-ui-app/src/gallery.fret`)** — Fixed `Craft -> Overlay lab` wrapping `flow(w: 100%)` overlap with `Alert`; unified `Project settings` card header inside `FramePanel()` matching `Recent exports` & `Preview choices`; verified Dark, Light, High Contrast, RTL, Pine, and Craft screenshots on RTX 4090.
