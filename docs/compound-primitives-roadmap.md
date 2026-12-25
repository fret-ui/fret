# Fret Compound Primitives, Core Infra Parity & Pre-v0.1.0 Collapse Roadmap

This living tracker is the canonical execution roadmap for:
1. Zero-boilerplate `@fret(1)` compound primitives across `@fret_ui/app`, `@fret_ui/studio`, and
   `@fret_ui/game`;
2. 1:1 flagship deep-component parity (`shadcn/ui` v4, Radix, Base UI, Vaul, Embla, cmdk, Sonner,
   TanStack Table);
3. Source-parity core UI infrastructure upgrades (`TanStack Virtual`, `Motion`,
   `Pragmatic drag and drop` / `@dnd-kit`, VS Code `KeybindingService` / `@use-gesture`,
   `Adobe Spectrum Color`, `CodeMirror 6` decoration concepts) and their exact component adoption
   matrix; and
4. The pre-`v0.1.0` fearless thin-facade collapse eliminating duplicate pre-release monolithic
   implementations before public API freeze.

> **Architecture rule:** Compound primitives are ordinary `@fret(1)` components built on the frozen
> `v1.0-final` language (`wraps headless::*`, controller-scoped `as export part` bubbling, typed
> `provide`/`consume`, and `fill x => slot x` delegation) — **no new DSL syntax or language-level
> abstraction**. Every track enforces `0 B` steady-state frame allocations, `WakeDemand::Parked`,
> zero `unsafe`, real RTX 4090 GPU proof, and fresh-context Codex adversarial audit.

See also: [Plan Index](./plans/README.md) |
[ADR-0027 (Compound Primitives)](./adr/0027-compound-primitives-over-frozen-v1.md) |
[shadcn/ui Visual Checklist](./shadcn-visual-checklist.md) |
[Component Craft Standards](./component-craft-standards.md) |
[Plan 73 (Spike)](./plans/73-compound-primitives-vertical-spike-select-and-combobox.md) |
[Plan 74 (Wave A)](./plans/74-compound-primitives-wave-a-modal-and-edge-overlays.md) |
[Plan 75 (Wave B)](./plans/75-compound-primitives-wave-b-popovers-and-tooltips.md) |
[Plan 76 (Carousel Embla)](./plans/76-carousel-embla-deepening-and-compound-primitives.md) |
[Plan 77 (Drawer Vaul)](./plans/77-drawer-vaul-deepening.md) |
[Plan 78 (Wave C Menus)](./plans/78-compound-primitives-wave-c-menus.md) |
[Plan 81 (Sortable)](./plans/81-general-sortable-and-cross-container-dnd.md)

---

## 1. Master Execution Sequence (Dependency-Ordered, Plans 73–90)

| Plan | Track Type | Component / Subsystem Scope | Primary Source Benchmark | Status | Key Deliverables & Leverage |
| --- | --- | --- | --- | --- | --- |
| **Plan 73** | **Spike** | `@fret_ui/app` `Select*` (9) / `Combobox*` (13) | Base UI / Ariakit / `shadcn/ui` v4 | **[x] Completed** | 22 primitives, `ANCHOR`/`CLEAR`/inline-input seams, `0 B` steady-state, 12/12 Codex audit fixes, RTX 4090 verified |
| **Plan 74** | **Wave A** | `@fret_ui/app` `Dialog*` (8) / `AlertDialog*` (10) / `Sheet*` (8) / `Drawer*` (9) | Radix Dialog / Vaul / `shadcn/ui` v4 | **[x] Completed** | 35 primitives, `overlay_title`/`overlay_description` & `Display::Contents` trigger/close seams, 19/19 Codex audit fixes, RTX 4090 + `shadcn/ui` v4 diff |
| **Plan 75** | **Wave B** | `@fret_ui/app` `Popover*` (10) / `Tooltip*` (4) / `HoverCard*` (7) | Floating UI / Radix / `shadcn/ui` v4 | **[x] Completed** | 21 primitives, scoped `popover_anchor`, `suppress_default_click`, `HoldButton` wrapped trigger, inverted translucent `Kbd` + borderless `TooltipContent`, 15/16 Codex audit fixes + `P2-6` doc contract, RTX 4090 + `shadcn/ui` v4 diff |
| **Plan 76** | **Flagship Deep** | `fret-base::Carousel` + `@fret_ui/app` `Carousel*` (10) | **Embla Carousel** / `shadcn/ui` v4 | **[x] Completed** | Continuous `carousel_track` `DragSpring` + `rubber_band`, `snap_align`, `drag_free`/`skip_snaps`, seamless dual-looper `loop`, `SlidesInView`, `page_count`/`can_prev`/`can_next`, two-carousel `CarouselThumb` sync, 23/23 Codex audit fixes, RTX 4090 verified |
| **Plan 77** | **Flagship Deep** | `fret-base::Layers` + `fret-core` backdrop + `Drawer*`/`Sheet*` | **Vaul** / Base UI Drawer | **[x] Completed** | Controlled `inout active_snap_point` + half-height `drawer_viewport` clip sync (all 4 edges + RTL), non-modal `modal: false`, `handle_only`, `Layer` `should_scale_background` + `PortalModal::Local` clipping, 0 B continuous drag & 5-deep nested drawer retreat, Apple Sheet curve, 20/20 Codex audit + visual fixes, RTX 4090 6-frame filmstrip verified |
| **Plan 78** | **Wave C** | `@fret_ui/app` `DropdownMenu*` (15) / `ContextMenu*` (14) | Radix Menu / `shadcn/ui` v4 | **[x] Completed** | 29 primitives (`DropdownMenu*` + `ContextMenu*`) completing overlay/popup Waves A+B+C, zero-alloc `CONTENT`-scoped child-control discovery, generic `<K>` typed radio groups with controlled `ValuePort`, safe-corridor hover triangles, variant-aware Solid/Destructive open triggers, 0 B mid-hold & 5-deep submenu steady-state, 20/20 Codex audit fixes, RTX 4090 verified |
| **Plan 79** | **Infra Track 1** | Dynamic Variable-Height Virtualization (`@virtual`, `fret-a11y`) | **TanStack Virtual** | **[x] Completed** | `ExtentIndex` Fenwick slab + estimate -> post-mount measurement backfill -> `0.0px` upward `ReadingAnchor` compensation + `0 B` sliding window + `VirtualViewport` A11y auto-sync + `@fret_ui/app` `VirtualList<T>` & rich pickers + Studio `LogConsole`/`TreeOutliner`/`DataTable`, 33/33 Codex audit fixes, RTX 4090 verified |
| **Plan 80** | **Infra Track 2** | `popLayout` Exit Reflow, Interruptible Velocity & Tactile Motion Tokens | **Motion** / **Sonner** / **Base UI** / **Flutter physics** | **[x] Completed** | Flow-detaching `IS_EXITING_SNAPSHOT` same-frame sibling `@flip` reflow, optical typography & ancestor/descendant FLIP freeze across exit, lossless $C^1$ velocity handoff (`DragSpring::from_motion`) & monotone Bezier carry, 32 three-tier tactile motion tokens (`snappy`/`smooth`/`bouncy`, Apple Sheet `cubic_bezier(0.32, 0.72, 0, 1)`), paint-only side-aware popup micro-slide, pixel-space `Disclosure` spring, controlled Tooltip warm handoff, 21/21 Codex audit fixes, RTX 4090 6-frame filmstrips verified |
| **Plan 81** | **Infra Track 3** | General `headless::Sortable` & Cross-Container DnD | **Pragmatic drag and drop** / **`@dnd-kit`** | **[x] Completed** | `fret-core` hover-target `CaptureEdgeScrollOverride` + per-surface wake isolation, `fret-base::Sortable` (`CONTROL_TAGS` = 50), 3 collision detectors (`closest_center`/`closest_corners`/`pointer_within`), C¹ `DragSpring2D` displacement, floating `SortableOverlay` & `SortableDropIndicator`, `Display::Contents` handle delegation, `0 B` steady-state & T14 `ScopedWakeLease`, keyboard/gamepad DnD + `SortableCopy`, `@fret_ui/app` `Sortable*` (6 primitives + enums), 53/53 Codex audit fixes, RTX 4090 10-view verified |
| **Plan 82** | **Wave D** | `@fret_ui/app` `Tabs*` (7) / `Accordion*` (4) / `Collapsible*` (3) / `ToggleGroup*` (3) / `RadioGroup*` (4) | Radix Disclosure & Nav / `shadcn/ui` v4 | **[x] Completed** | 21 primitives + `ToggleVariant`, `Tabs` `Keep`/`Release`/`Destroy` nested-panel isolation, `Disclosure`/`ToggleGroup` `Display::Contents` wrapper delegation + gesture stamps, `RadioGroup` `radio_indicator`/`radio_dot` projections, 18/18 Codex audit fixes, RTX 4090 verified |
| **Plan 83** | **Infra Track 4** | Two-Key Chord Router & Precision Trackpad Gesture Physics | **VS Code `KeybindingService`** / **`tinykeys`** / **`@use-gesture`** | **[x] Completed** | Stateful multi-key chord router (`ChordMissPolicy`, `0 B` 3/16-candidate dispatch, SAT prefix/layout conflict diagnostics, `InputCapture` two-key recording), cursor-anchored pinch-zoom & inertial wheel normalization (`fret-canvas`/`driver`/`host`/`graph`/`timeline`/`dopesheet`), `@fret_ui/app` `KbdSequence`/`active_chord_prefix`, Studio `StatusBar` chord pills, 26/26 Codex audit fixes, RTX 4090 Light/Dark/HC verified |
| **Plan 84** | **Wave E** | **E1**: `Card*` / `Command*` / `Table*` \|\| **E2**: `AppSidebar*` / `Field*` / `InputGroup*` / `Breadcrumb*` / `Pagination*` / `CheckboxGroup*` / `SegmentedControl*` / `Alert*` / `Empty*` / `Stepper*` / `Avatar*` | `cmdk` / TanStack Table / `shadcn/ui` v4 | **[~] E2 Completed / E1 Planned** | **E2 shipped**: 64 compound primitives + 5 enums across 10 families, 18/18 Codex audit fixes, RTX 4090 8/8 GPU verified; **E1** completes remaining `Card*`/`Command*`/`Table*` integrating Plan 79 dynamic `@virtual` and Plan 83 chord shortcuts; `DatePicker`/`DateTimePicker` collapse cleanly onto `PopoverRoot` + `Calendar` in Plan 87 |
| **Plan 85** | **Infra Track 5** | Perceptual Wide-Gamut Color Engine & `fret-editor` Decorations | **Adobe Spectrum Color** / **CodeMirror 6** (`RangeSet` / `Decoration`) | **[x] Completed** | Wide-gamut D65 sRGB/P3/Rec.2020 + multi-root OKLCH gamut mapping, WCAG 2.1/APCA `0.0.98G-4g` contrast SSOT, zero-ABI-growth inline OKLCH gradients & procedural wavy/dotted/dashed underlines, sparse `0 B/node` `TextDecorationOverlay` & `OverlayGlyphMap` + 5-layer editable text paint order, CodeMirror 6-grade `ChangeDesc`/`ChangeSet`/`RangeSet<Decoration>`/`ViewportProjection` in `kits/fret-editor`, 24/24 Codex audit fixes, RTX 4090 CPU/GPU parity verified |
| **Plan 86** | **Cross-Registry** | `@fret_ui/studio` (Waves S1–S2) & `@fret_ui/game` (Waves G1–G2) | Blender 4.x / Figma / Zed / AAA 120 Hz HUD | **[ ] Planned** | Full DCC workbench & 120 Hz HUD compound primitive rollout inheriting Plans 79–85 out of the box |
| **Plan 87** | **Pre-v0.1.0 Collapse** | **Fearless Thin-Facade Collapse & Legacy Cut** | First-principles pre-release hygiene | **[ ] Planned** | Delete duplicate monolithic internals (`ModalDialog`, `DialogPanel`, `DialogActions`, `SelectControl`, `EdgePanel`, `TooltipPopup`, legacy discrete `Carousel`), rebuild every ergonomic facade as a 10–30 line thin wrapper over compound primitives, unify defaults & authoritative `v0.1.0` GPU goldens |
| **Plan 88** | **v0.1.0 Flagship Showcase** | **Flagship Gallery Redesign, Playground Preset Overhaul & README Refresh** | `shadcn/ui` v4 (`/examples`, `/create`, `/themes`) + Linear / Zed / `cpui` README | **[ ] Planned** | 100% dogfooded `@fret(1)` Gallery shared across `fret-host --example gallery` and GitHub Pages (`site/demos/playground` live WASM): Bento application-wall Overview, collapsible `AppSidebar*` + `⌘K` navigation across Overview / App / Studio / Game, live zero-remount Theme/Radius/Density/RTL/Scale Customizer popover, per-component Preview / syntax-highlighted `@fret(1)` Code / live Perf HUD (`DrawCalls`, `0 B` alloc, `WakeDemand::Parked`), complete visual overhaul of all 5 Playground presets (`game-hud`, `focus-draft`, `backdrop-blur`, `dual-skin`, `virtual-list`) and Gallery stories using modern compound primitives, OKLCH palettes, multi-shadows & tactile motion, followed by centered Hero `README.md` + `README.zh-CN.md` with Light/Dark 49% dual-theme Gallery covers and scannable Component Matrix |
| **Plan 89** | **Editor Kit Core** | `kits/fret-editor` Core Engine (Rope + Multi-Cursor `SelectionSet` + Virtualized Line Viewport) & `fret-core` UI Input Craft | **CodeMirror 6** (MIT) / **VS Code editor core** (MIT) / **`ropey`/`crop`** (MIT) / **`parley`/`cosmic-text`** (MIT/Apache-2.0) | **[ ] Planned** | Replace flat `String` in `kits/fret-editor` with LF/CR/CRLF-strict Rope wired to Plan 85 `ChangeDesc`/`ChangeSet` + grouped selection-restoring Undo/Redo, multi-cursor `SelectionSet` (`goal_x`, overlap merge, `Ctrl/Cmd+D`, `Alt+Click`, multi-line clipboard distribution), visible-line virtualized shaping/painting reusing Plan 79 + Plan 85 (`0 B` steady-state 100k–1M line scroll), plus lean `fret-core` UI input polish (TSF/macOS IME alignment, smooth optional caret, `before_input` filter) |
| **Plan 90** | **Editor Kit Ergonomics** | `kits/fret-editor` Lean 3-Stage DisplayMap (`Fold` / `Inlay` / `SoftWrap`) + Find/Replace/Snippets + `@fret_ui/studio` `CodeEditor*` | **CodeMirror 6** (MIT) / **Lapce & Floem** (Apache-2.0) / **VS Code editor core** (MIT) / **`xi-rope`** (Apache-2.0) | **[ ] Planned** | 3-stage `FoldMap` + `InlayMap` (seamless caret/click skipping over Plan 85 inlay chips) + incremental per-line `SoftWrapMap`, auto-closing brackets + bracket match, smart indent/comment, `RangeSet`-backed Find & Replace + basic tab-stop snippets, host-pluggable `SyntaxProvider`/completion/hover/diagnostic ports composing `@fret_ui/app` `Popover*`/`Tooltip*`/`Command*` primitives, and `@fret_ui/studio` `CodeEditor*` compound suite (strictly excluding IDE-specific Git/PTY/SSH/LSP daemons) |

---

## 2. Flagship Deep-Component Tracks (1:1 Dedicated Library Parity)

Complex interactive components that correspond to standalone libraries in the web ecosystem track
their deep interaction parity explicitly:

- [x] **`Select` / `Combobox`** *(Base UI / Ariakit)* — inline typing, multi-select chips, async/remote filtering, IME safety, `@virtual` windowing, `0 B` steady-state (`Plan 67`, `Plan 73`).
- [x] **`Toast` / `ToastViewport`** *(Sonner)* — depth-tucked stack, hover fan-out, velocity-continuous swipe dismiss/rebound, in-place `ToastId` settlement (`Plan 66`).
- [x] **`CommandPalette`** *(cmdk)* — fuzzy match highlights, auto-hiding groups, nested sub-page breadcrumbs (`Plan 65`; compound wrappers in `Plan 84`).
- [x] **`Calendar` / `DatePicker`** *(React DayPicker / React Aria)* — 2-month range band, quick presets sidebar, civil date engine `fret-datetime` (`Plan 67`).
- [x] **`ResizablePanelGroup`** *(react-resizable-panels)* — N-pane `SplitPane`, keyboard resize, collapsible min-size snap (`Plan 67`).
- [x] **`Carousel` Deepening** *(Embla Carousel parity — `Plan 76`)* — continuous `carousel_track`, `DragSpring` + `rubber_band`, `drag_free`/`skip_snaps`, `snap_align`, seamless dual-looper `loop`, `SlidesInView`, two-carousel `CarouselThumb` sync.
- [x] **`Drawer` Deepening** *(Vaul full parity — `Plan 77`)* — controlled `inout active_snap_point` + half-height `drawer_viewport` clip sync, non-modal `modal: false`, `handle_only`, `Layer` `should_scale_background`, and drag-linked nested drawer retreat.

---

## 3. Core UI Infrastructure Source-Parity & Component Adoption Matrix

Each infrastructure track (Plans 79, 80, 81, 83, 85) follows strict **Anti-Goodhart Source Parity**:
clone the reference repo read-only into `$REPO_REF_POOL` (outside Cargo), produce a line-by-line
gap matrix translating DOM idioms into Fret's SoA / `0 B` / `WakeDemand::Parked` / zero-`unsafe`
architecture, ship state-machine + GPU motion/pixel proof, and clear a fresh-context Codex audit.

| Infra Plan | Reference Source | Core Mechanism Added | `@fret_ui/app` Adoption / Refactor | `@fret_ui/studio` Adoption / Refactor | `@fret_ui/game` Adoption / Refactor |
| --- | --- | --- | --- | --- | --- |
| **Plan 79: Dynamic Virtualization** | `TanStack Virtual` | Estimate -> post-mount height measurement backfill + upward scroll anchor compensation (0px jump) + `VirtualViewport` A11y offset sync | `Select` / `Combobox` / `CommandPalette` (multi-line rich virtual items), `DataTable` / `DataGrid` (wrapping cells & expandable detail rows), new `VirtualList` compound primitive | `LogConsole` (expandable multi-line stack traces without scroll jump), `Outliner` / `TreeView` (variable-height preview rows) | `CombatLog` / chat feed & expandable quest trackers |
| **Plan 80: `popLayout` Exit, Interruptible Motion & Tactile Tokens** | `Motion` + `Sonner` + `Base UI` + Flutter physics | Flow-detaching `IS_EXITING_SNAPSHOT` same-frame sibling `@flip` reflow, `DragSpring::from_motion` velocity handoff, semantic `snappy`/`smooth`/`bouncy` motion tokens & side-aware popup origin micro-slide, plus 6-frame filmstrip + $C^1$ gates | `ToastViewport` / `Toast` (Sonner stack + close reflow), `TagInput` / `Tag` (chip deletion reflow), `Switch` / `Accordion` / `Collapsible` (interruptible springs), `Popover` / `Menu` / `Tooltip` (side-aware origin slide & warm skip-delay glide), `Tabs` / `SegmentedControl` (velocity continuity), dismissible `Alert` | `DockTabBar` (middle-tab close reflow), `InspectorSection` (dynamic item removal/collapse, zero overshoot), notification center | `AuraStrip` (120 Hz 0 B buff expiry queue slide), `ObjectiveBanner`, `TurnTimeline` (expressive `bouncy` presets) |
| **Plan 81: General Sortable & Cross-Container DnD** | `Pragmatic drag and drop` + `@dnd-kit` | `fret-base::Sortable` (`sortable_list` / `sortable_item` / `sortable_handle` / `sortable_overlay`), collision detectors, `DragOverlay`, edge auto-scroll, `@flip` reflow, keyboard Space+Arrow DnD + `LiveRegion` | New `SortableRoot`/`List`/`Item`/`Handle`/`Overlay` (single-list & Kanban); upgrade `Tabs` (reorderable tabs), `TagInput` (reorderable chips), `DataTable` (column drag reorder), sortable `ListRow` lists | `Outliner` / `TreeView` (unified drop indicator + auto-scroll + keyboard DnD), `DockTabBar` tab reorder, `Inspector` `List<T>` array reorder, `Timeline` / `Dopesheet` track reorder | `InventoryGrid` / `ItemSlot` / `Hotbar` (unified drag overlay & collision physics with `SlotTransfer` while preserving gamepad nav) |
| **Plan 83: Two-Key Chords & Trackpad Physics** | VS Code `KeybindingService` / `tinykeys` + `@use-gesture` | Multi-key chord state machine with timeout/cancel & conflict diagnostics + cursor-anchored pinch-to-zoom & inertial wheel normalization | `CommandPalette` (chord display `⌘K ⌘S`, chord execution, conflict badges), `Menu` / `ContextMenu` / `MenuBar` (chord triggers), `Kbd` (active pending-chord highlight) | `StatusBar` / `WorkbenchTitlebar` (pending chord readout), `NodeGraph` (`fret-graph`), `Timeline`, `Dopesheet`, `ViewportCanvas` (precision trackpad pinch-zoom & smooth inertial pan) | `InputCapture` (multi-key sequence binding & conflict warnings) |
| **Plan 85: Wide-Gamut Color & Editor Decorations** | `Adobe Spectrum Color` + `CodeMirror 6` | OKLCH/P3/HDR gamut-clipping curves, live APCA/WCAG contrast readouts, immutable edit transactions & viewport-scoped `RangeSet` decorations | `Input` / `TextArea` / `SearchInput` (optional inline match highlights, `@mention` chips, diagnostic underlines) | `ColorPicker` / `ColorPickerPopover*` (2D OKLCH/P3 boundary + HDR exposure + contrast badge), `GradientEditor` (perceptual OKLCH stops), `CodeEditor` / `ExpressionInput` / `ConsoleInput` (syntax, diagnostics, inlay hints) | Rich tactical dialogue / inline keyword highlights |

---

## 4. Cross-Registry Compound Primitives Expansion (`@fret_ui/studio` & `@fret_ui/game`)

Executed in **Plan 86** after `@fret_ui/app` Waves A–E and Core Infra Tracks (Plans 79–85) land, so
every Studio and Game family inherits dynamic virtualization, `popLayout` FLIP, Sortable DnD, chord
shortcuts, and wide-gamut color immediately:

| Track | Target Registry | Priority Families | Key Composition Unlock | Status |
| --- | --- | --- | --- | --- |
| **Studio Wave S1** | `@fret_ui/studio` | `InspectorSection*`, `PropertyRow*`, `ToolStrip*`, `MenuBar*`, `ContextMenu*`, `DockTabBar*`, `TreeOutliner*` | Custom property accessories (keyframe diamonds, lock/reset icons, live previews) and custom outliner columns without prop explosion | **[ ] Planned** |
| **Studio Wave S2** | `@fret_ui/studio` | `ColorPickerPopover*`, `AssetPickerPopover*`, `AssetGrid*`/`AssetTile*`, `CommandPalette*`, `LogConsole*`, `StatusBar*`, `WorkbenchTitlebar*` | Composable DCC popover editors, OKLCH/P3 swatch grids, custom log filter bars/rows, asset badges, chord status bar, and toolbar slots | **[ ] Planned** |
| **Game Wave G1** | `@fret_ui/game` | `CombatVitals*`, `CastBar*`, `AuraStrip*`, `InventoryGrid*` / `ItemSlot*`, `PartyFrame*` | Custom rarity frames, cooldown sweeps, stack badges, keycap prompts, and `Sortable`/`SlotTransfer` targets with 0 B 120 Hz HUD motion | **[ ] Planned** |
| **Game Wave G2** | `@fret_ui/game` | `PauseMenuShell*`, `ObjectiveBanner*`, `Scoreboard*`, `DeathRecap*`, `StatDiffCard*`, `TurnTimeline*`, `PromptLegend*`, `WorldMarkerPin*` | Art-directed RPG/tactical HUD chrome, custom scoreboard/recap columns decoupling visual styling from gamepad navigation and headless controllers | **[ ] Planned** |

---

## 5. Pre-`v0.1.0` Fearless Thin-Facade Collapse & Legacy Cut (`Plan 87`)

Because Fret is **pre-`v0.1.0` and unreleased** (zero external production consumers), keeping
parallel monolithic implementations alongside compound primitives is strictly a **temporary
scaffolding measure** during Plans 73–86 to preserve zero-noise regression signal on existing GPU
goldens and tests.

Once Plans 73–86 complete and before locking the `v0.1.0` public API, **Plan 87** executes a clean,
fearless pre-release collapse:
1. **Keep ergonomic shortcuts as thin wrappers, delete duplicate internals**:
   - Preserve high-value batteries-included facades (`Select`, `Combobox`, `Dialog`, `ConfirmDialog`,
     `AlertDialog`, `Sheet`, `Drawer`, `Popover`, `HoverCard`, `Tooltip`, `Menu`, `Tabs`,
     `Accordion`, `Carousel`, `Card`, `CommandPalette`, `DataTable`) for standard forms and
     one-line call sites, **but rewrite every facade as a thin 10–30 line composition over its
     canonical compound primitives**.
   - Delete redundant pre-compound internal shells (`ModalDialog`, `DialogPanel`, `DialogActions`,
     `SelectControl` duplicate chrome, `EdgePanel`, `TooltipPopup` duplicate skin, legacy discrete
     `Carousel` dual-path duplication) and retire temporary pre-compound waivers.
2. **Unify visual defaults & lock authoritative `v0.1.0` goldens**:
   - Align any remaining facade-vs-primitive cosmetic splits (spacing, shadows, borderless inverted
     tooltips, continuous physics tracks, `popLayout` exit reflow) onto a single visual truth.
   - Re-verify all `shadcn/ui` v4 / Studio / Game visual checklists on RTX 4090, refresh
     authoritative `v0.1.0` goldens once, and freeze the unified Mod `export part` ABI.

---

## 6. Text Input & Composable Code Editor Kit Strategy (`Plans 89–90`)

Fret preserves a strict boundary between **built-in UI text inputs** (`crates/fret-core/src/text/`)
and the **hostless code/script/log editor kit** (`kits/fret-editor`):

1. **Keep `crates/fret-core/src/text/` lean and zeroize-safe**: Preserve `EditBuffer` (`Inline` +
   `Arc<ScrubbedHeap>`), `Secret<String>` scrubbing, and small WASM footprint. Never move Rope,
   multi-cursor, folding, or syntax highlighting into `fret-core`; limit core investment to native
   IME/CJK precision, smooth optional caret motion, and `before_input` filters.
2. **Build composable high-ROI editor foundations in `kits/fret-editor` (Plans 89–90)**: Compose
   Plan 79 virtualization + Plan 85 `ChangeDesc`/`RangeSet<Decoration>`/GPU squiggles/inlays with
   LF/CR/CRLF-strict Rope storage, multi-cursor `SelectionSet`, a lean 3-stage `DisplayMap`
   (`FoldMap` -> `InlayMap` -> `SoftWrapMap`), Find & Replace, basic snippets, and zero-opinion host
   provider seams (`SyntaxProvider`, completion/hover/diagnostic overlays rendered via `@fret_ui/app`
   compound `Popover*`/`Tooltip*`/`Command*`).
3. **Explicit IDE non-goals & permissive-only benchmarks**: Never bundle Git engines, PTY
   terminals, SSH remotes, LSP process managers, or CRDT multiplayer trees into Fret crates/kits —
   hosts compose those externally. Source-parity references for Plans 89–90 are strictly
   permissive MIT / Apache-2.0 repositories (`codemirror/state` & `view`, `microsoft/vscode`
   editor core, `lapce`/`floem`, `ropey`/`crop`, `xi-rope`, `parley`/`cosmic-text`, and external
   host-pluggable `tree-sitter`).
