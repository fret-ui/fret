# `@fret_ui/app` Compound Primitives & Flagship Depth Tracker

This living tracker records the wave-by-wave rollout of zero-boilerplate `@fret(1)` compound
primitives across `@fret_ui/app` and 1:1 depth parity against best-in-class headless/UI libraries
(e.g. `shadcn/ui` v4, Radix, Base UI, Vaul, Embla, cmdk, Sonner, TanStack Table).

> **Architecture rule:** Compound primitives are ordinary `@fret(1)` components built on the frozen
> `v1.0-final` language (`wraps headless::*`, `as export part` bubbling, typed `provide`/`consume`,
> and `fill x => slot x` delegation) — **no new DSL syntax or language-level abstraction**. Every
> family preserves 100% backwards-compatible config facades, Mod `export part` ABI surfaces, and
> `0 B` steady-state frame allocations.

See also: [Plan Index](./plans/README.md) |
[ADR-0027 (Compound Primitives)](./adr/0027-compound-primitives-over-frozen-v1.md) |
[shadcn/ui Visual Checklist](./shadcn-visual-checklist.md) |
[Component Craft Standards](./component-craft-standards.md) |
[Plan 73 (Spike)](./plans/73-compound-primitives-vertical-spike-select-and-combobox.md) |
[Plan 74 (Wave A)](./plans/74-compound-primitives-wave-a-modal-and-edge-overlays.md)

---

## 1. Wave-by-Wave Compound Primitives Rollout

| Wave / Plan | Component Family | Reference Benchmark | Exported Primitives | Status | Notes |
| --- | --- | --- | --- | --- | --- |
| **Spike (Plan 73)** | `Select` / `Combobox` | Base UI / Ariakit / `shadcn/ui` v4 | 22 (`Select*` 9, `Combobox*` 13) | **[x] Completed** | `ANCHOR`/`CLEAR`/inline-input seams, `0 B` steady-state, 12/12 Codex audit fixes, RTX 4090 verified |
| **Wave A (Plan 74)** | `Dialog` / `AlertDialog` / `Sheet` / `Drawer` | Radix Dialog / Vaul / `shadcn/ui` v4 | 35 (`Dialog*` 8, `AlertDialog*` 10, `Sheet*` 8, `Drawer*` 9) | **[x] Completed** | `overlay_title`/`overlay_description` & `Display::Contents` trigger/close seams, `HoldButton` wrapped close, 19/19 Codex audit fixes, RTX 4090 + side-by-side `shadcn/ui` v4 diff verified |
| **Wave B (Plan 75)** | `Popover` / `HoverCard` / `Tooltip` | Floating UI / Radix / `shadcn/ui` v4 | Planned (`PopoverRoot`/`Trigger`/`Anchor`/`Content`/`Header`/`Footer`/`Arrow`, `HoverCard*`, `Tooltip*`) | **[ ] Pending** | Add optional `ANCHOR` part to `fret-base` `POPOVER_PARTS` for `PopoverAnchor` |
| **Wave C (Plan 76)** | `Menu` / `DropdownMenu` / `ContextMenu` | Radix Menu / `shadcn/ui` v4 | Planned (`MenuRoot`/`Trigger`/`Content`/`Group`/`Label`/`Item`/`CheckboxItem`/`RadioGroup`/`RadioItem`/`Sub`/`SubTrigger`/`SubContent`/`Separator`/`Shortcut`, `ContextMenu*`) | **[ ] Pending** | Preserve safe-corridor hover triangle and arrow placement |
| **Wave D (Plan 77)** | `Tabs` / `Accordion` / `Collapsible` / `ToggleGroup` / `RadioGroup` | Radix Disclosure & Nav / `shadcn/ui` v4 | Planned (`TabsRoot`/`List`/`Trigger`/`Content`, `AccordionRoot`/`Item`/`Trigger`/`Content`, `Collapsible*`, `ToggleGroup*`, `RadioGroup*`) | **[ ] Pending** | Preserve `@flip` spring pill indicator and roving tabindex |
| **Wave E (Plan 78)** | `Card` / `CommandPalette` / `Table` | `cmdk` / TanStack Table / `shadcn/ui` v4 | Planned (`Card*` 7, `CommandDialog`/`Input`/`List`/`Empty`/`Group`/`Item`/`Separator`/`Shortcut`, `Table*` wrappers) | **[ ] Pending** | Preserve `cmdk++` fuzzy search, sub-pages, and `gridloom-core` virtualization |

---

## 2. Flagship Deep-Component Tracks (1:1 Dedicated Library Parity)

Complex interactive components that correspond to standalone libraries in the web ecosystem track
their deep interaction parity explicitly:

- [x] **`Select` / `Combobox`** *(Base UI / Ariakit)* — inline typing, multi-select chips, async/remote filtering, IME safety, `@virtual` windowing, `0 B` steady-state (`Plan 67`, `Plan 73`).
- [x] **`Toast` / `ToastViewport`** *(Sonner)* — depth-tucked stack, hover fan-out, velocity-continuous swipe dismiss/rebound, in-place `ToastId` settlement (`Plan 66`).
- [x] **`CommandPalette`** *(cmdk)* — fuzzy match highlights, auto-hiding groups, nested sub-page breadcrumbs (`Plan 65`; compound wrappers scheduled in Wave E).
- [x] **`Calendar` / `DatePicker`** *(React DayPicker / React Aria)* — 2-month range band, quick presets sidebar, civil date engine `fret-datetime` (`Plan 67`).
- [x] **`ResizablePanelGroup`** *(react-resizable-panels)* — N-pane `SplitPane`, keyboard resize, collapsible min-size snap (`Plan 67`).
- [ ] **`Drawer` Deepening** *(Vaul full parity)* — build on Plan 66/74 (`DragSpring`, rubber-band, `snap_points`, scroll handoff, `.fit` up to `80vh`) with controlled `inout active_snap_point` + half-height viewport clip sync, non-modal `modal: false` background interaction, `handle_only`, optional background scale (`should_scale_background`), and nested drawer retreat.
- [ ] **`Carousel` Deepening** *(Embla Carousel parity)* — seamless infinite `loop`, momentum `drag_free`, `start`/`center`/`end` alignment, multi-slide per view, thumbnail sync, and interaction-aware autoplay pause.

---

## 3. Cross-Registry Expansion (`@fret_ui/studio` & `@fret_ui/game`)

Once `@fret_ui/app` Waves A–E validate every shared `fret-base` seam, apply the same zero-boilerplate
compound primitives pattern to DCC workbench and 120 Hz game HUD packages (preserving 100% of
existing config facades and Mod `export part` surfaces):

| Track | Target Registry | Priority Families | Key Composition Unlock | Status |
| --- | --- | --- | --- | --- |
| **Studio Wave S1** | `@fret_ui/studio` | `InspectorSection*`, `PropertyRow*`, `ToolStrip*`, `MenuBar*`, `ContextMenu*`, `DockTabBar*` | Custom property accessories (keyframe diamonds, lock/reset icons, live previews) without prop explosion | **[ ] Planned** |
| **Studio Wave S2** | `@fret_ui/studio` | `ColorPickerPopover*`, `AssetPickerPopover*`, `CommandPalette*`, `StatusBar*`, `WorkbenchTitlebar*` | Composable DCC popover editors, custom swatch/asset grids, and toolbar slots | **[ ] Planned** |
| **Game Wave G1** | `@fret_ui/game` | `CombatVitals*`, `CastBar*`, `AuraStrip*`, `InventoryGrid*` / `ItemSlot*`, `PartyFrame*` | Custom rarity frames, cooldown sweeps, stack badges, keycap prompts, and `SlotTransfer` drag targets with 0 B 120 Hz HUD motion | **[ ] Planned** |
| **Game Wave G2** | `@fret_ui/game` | `PauseMenuShell*`, `ObjectiveBanner*`, `StatDiffCard*`, `TurnTimeline*`, `PromptLegend*`, `WorldMarkerPin*` | Art-directed RPG/tactical HUD chrome decoupling visual styling from gamepad navigation and headless controllers | **[ ] Planned** |

