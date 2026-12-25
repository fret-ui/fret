# Plan 82: Compound Primitives Wave D (`Tabs`, `Accordion`, `Collapsible`, `ToggleGroup`, `RadioGroup`)

- **Status**: Completed (Merged to `main`)
- **Date**: 2026-12-25
- **Depends On**: [Plan 73](./73-compound-primitives-vertical-spike-select-and-combobox.md), [Plan 74](./74-compound-primitives-wave-a-modal-and-edge-overlays.md), [Plan 75](./75-compound-primitives-wave-b-popovers-and-tooltips.md), [ADR-0027](../adr/0027-compound-primitives-over-frozen-v1.md)

## Goal

Roll out zero-boilerplate `@fret(1)` compound primitives to all five navigation, disclosure, and
choice families (`Tabs*`, `Accordion*`, `Collapsible*`, `ToggleGroup*`, `RadioGroup*`) in
`@fret_ui/app`, aligned with `shadcn/ui` v4 (`new-york-v4`) visual anatomy and Radix/Base UI
composition ergonomics, while preserving 100% backwards-compatible legacy facades (`Tabs`,
`Accordion`, `Collapsible`, `Toggle`, `ToggleGroup`, `RadioGroup`), Mod `export part` ABI
surfaces, `WakeDemand::Parked`, `#![forbid(unsafe_code)]`, and `0 B` steady-state frame
allocations.

## Seam 1: `fret-base` Controller Seams (`tabs.rs`, `disclosure.rs`, `choices.rs`)

1. **`Tabs` nested-panel isolation (`crates/fret-base/src/controls/tabs.rs`)**:
   - Guard `Tabs::sync_parts` and `Tabs::project` (`PANEL` projection/parking loop) so only
     top-level keyed `PANEL` parts owned by the `Tabs` controller are projected and parked.
   - Foreign nested components exporting `as export part panel` (such as `FramePanel` placed
     inside `TabsContent`, with or without a `key`) are never marked duplicate, never flip `Tabs`
     root to `PseudoState::INVALID`, and are never silently parked with
     `PanelPresence::Park { reserve_layout: false }`.
   - Guard `CLOSE` parts nested inside `PANEL` subtrees from colliding with tab close buttons.
2. **`Disclosure` `Display::Contents` wrapper delegation (`crates/fret-base/src/controls/disclosure.rs` + `choices.rs`)**:
   - Add zero-allocation iterative subtree discovery (`find_wrapped_trigger`) and stack-backed
     `SmallVec<[(NodeId, OccupantId); 4]>` tracking for `Display::Contents` `TRIGGER` wrappers on
     both `Collapsible` and `Accordion`.
   - Suppress default click inference (`set_control_suppress_default_click(node, true)`) and clear
     focus/activation on transparent wrappers (`TRIGGER_WRAPPER` with `Role::Auto`), projecting
     `P::OPEN`, `controls`, `ACTIVATE | EXPAND | COLLAPSE`, `aria_disabled`, `focus_when_disabled`,
     and `Accordion` roving arrow keys onto the wrapped `Button`, `HoldButton`, or focusable
     descendant.
   - Route pointer click, Enter, Space, HoldButton completion, AccessKit `ACTIVATE`/`EXPAND`/`COLLAPSE`,
     `Accordion` arrow navigation, and panel-close focus recovery through the wrapped descendant,
     and cleanly ignore foreign nested `trigger`/`content`/`heading` parts inside disclosed content.
3. **`RadioGroup` indicator projection & `ToggleGroup` wrapper parity (`crates/fret-base/src/controls/choices.rs`)**:
   - Add controller-scoped `RADIO_INDICATOR` (`PartId("radio_indicator")`) and `RADIO_DOT`
     (`PartId("radio_dot")`) parts (`PartPlacement::DescendantOf("item")`) projecting
     `P::CHECKED | P::INVALID | P::DISABLED` and `data-state`/`data-invalid`/`data-disabled`,
     allowing `RadioGroupIndicator` to style purely via native `when .checked`/`.invalid`/`.disabled`
     across controlled and uncontrolled `RadioGroupRoot` instances without `@visual_from` coupling.
   - Preserve legacy `INDICATOR`/`DOT` parts 100% intact for the monolithic `RadioGroup` facade.
   - Add `Display::Contents` wrapper delegation for `ToggleGroupItem(attached: true)` (`Button`,
     `HoldButton`, or raw focusable descendant) with roving tabindex and guard against unkeyed
     foreign `item` parts nested inside an enclosing item.

## Seam 2: `@fret_ui/app` 21 Wave D Compound Primitives

All legacy facades (`Tabs`, `Accordion`, `Collapsible`, `Toggle`, `ToggleGroup`, `RadioGroup`)
and exported structs (`TabItem`, `AccordionItem`, etc.) remain 100% intact until Plan 87 collapse.

1. **`registries/fret-ui-app/src/components/tabs.fret` — 7 primitives**:
   - `TabsRoot<K>` (`wraps headless::Tabs`, provides `tabs_variant`, `tabs_orientation`, `tabs_flip_key`, `tabs_close_prefix`)
   - `TabsList` (`as export part strip`, segmented pill tray & underline line variant, default `slot indicator`)
   - `TabsTrigger<K>` (`as export part tab`, local `@flip` spring selection pill, `slot close`, optional `dirty` mark)
   - `TabsContent<K>` (`as export part panel`, focusable fallback ring)
   - `TabsIndicator` (`as export part indicator`, `PaintFlip` underline glide)
   - `TabsClose` (`as export part close`, accessible tab close button)
   - `TabsScrollArea` (bounded `@scroll_scope` + `scroll_view` + `ScrollEdgeFade` for overflowing tab strips)
2. **`registries/fret-ui-app/src/components/accordion.fret` — 7 primitives**:
   - `AccordionRoot<T>` (`wraps headless::Accordion`, single & multiple, collapsible, heading level, `ClipReveal`)
   - `AccordionSection` (named `AccordionSection` to avoid `E207` collision with `export struct AccordionItem`; provides `accordion_section_key` / `accordion_section_disabled` and Shadcn bottom divider)
   - `AccordionTrigger` (`as export part heading` + `as export part trigger`, 180deg rotating chevron, `attached: Bool = false` `Display::Contents` support)
   - `AccordionContent` (`as export part content`, `overflow: .clip` for `ClipReveal`)
   - `CollapsibleRoot` (`wraps headless::Collapsible`, `inout open`, `default_open`, `atomic_change`)
   - `CollapsibleTrigger` (`as export part trigger`, `attached: Bool = false` `Display::Contents` support)
   - `CollapsibleContent` (`as export part content`, `overflow: .clip` for `ClipReveal`)
3. **`registries/fret-ui-app/src/components/toggle.fret` — 3 primitives + `ToggleVariant`**:
   - `ToggleVariant` (`.Default`, `.Outline`)
   - `ToggleGroupRoot<T>` (`wraps headless::ToggleGroup`, joined border rounding when `spacing == 0dp`, provides variant/size/orientation/joined/invalid context)
   - `ToggleGroupItem<K>` (`as export part item`, joined `-1px` overlap & inset focus ring, `.Default`/`.Outline`, `attached: Bool = false` support)
   - `ToggleGroupSeparator` (orientation-aware hairline divider between logical item groups)
4. **`registries/fret-ui-app/src/components/radio_group.fret` — 4 primitives**:
   - `RadioGroupRoot<K>` (`wraps headless::RadioGroup`, controlled & uncontrolled, automatic/manual activation, orientation context)
   - `RadioGroupLabel` (`as export part label`, accessible group heading)
   - `RadioGroupItem<K>` (`as export part item`, default `slot indicator { RadioGroupIndicator() }` + custom content slot)
   - `RadioGroupIndicator` (`as export part radio_indicator` + `as export part radio_dot`, styled natively via projected `.checked`/`.invalid`/`.disabled`)

## Seam 3: Verification, Story & GPU Goldens

- `crates/fret-base/tests/controls/compound_wave_d.rs`: Headless integration suite covering all
  5 families (nested `FramePanel` isolation inside `TabsContent`, roving focus, closable tabs,
  vertical orientation, indicator motion, `Accordion` single/multiple + `Display::Contents`
  trigger + disabled section, `Collapsible` wrapped `Button`/`HoldButton` across pointer,
  Enter, Space, and AccessKit, `ToggleGroup` single/multiple + `Display::Contents` + roving
  focus, `RadioGroup` indicator pseudo-state projection across controlled/uncontrolled + invalid
  + disabled + arrows + generic `<K>` keys, source & `.fretb` parity, `WakeDemand::Parked`, and
  `0 B` steady-state allocations).
- `registries/stories/src/app/compound_wave_d.fret` (+ mirror): `@story("app.compound-wave-d")`.
- `kits/fret-ui-assets/tests/gpu_goldens/compound_wave_d.rs`: RTX 4090 GPU verification covering
  Light/Dark/HC captures (`FRET_P82_CAPTURE_DIR`), Tabs indicator motion, Accordion expand/collapse
  + chevron rotation, Collapsible wrapped trigger, ToggleGroup outline/active contrast, RadioGroup
  indicator dot contrast, RTL, 2.0x text scale, and `WakeDemand::Parked`.
