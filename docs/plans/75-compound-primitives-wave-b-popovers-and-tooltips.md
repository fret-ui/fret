# Plan 75: Compound Primitives Wave B (`Popover`, `HoverCard`, `Tooltip`)

- **Status**: Completed (Merged to `main`)
- **Date**: 2026-12-25
- **Depends On**: [Plan 73](./73-compound-primitives-vertical-spike-select-and-combobox.md), [Plan 74](./74-compound-primitives-wave-a-modal-and-edge-overlays.md), [ADR-0027](../adr/0027-compound-primitives-over-frozen-v1.md)

## Goal

Roll out zero-boilerplate `@fret(1)` compound primitives to anchored non-modal overlays
(`Popover*`, `HoverCard*`, `Tooltip*`) in `@fret_ui/app`, aligned with `shadcn/ui` v4
(`new-york-v4`) proportions and ergonomics, while preserving 100% backwards-compatible
config facades (`Popover`, `HoverCard`, `Tooltip`, `TooltipProvider`), Mod `export part`
ABI surfaces, and `0 B` steady-state frame allocations.

## Seam 1: `fret-base` Anchored Layer & `fret-core` Wrapper Semantics Seams

1. **`POPOVER_PARTS` & `HOVER_CARD_PARTS` extensions**:
   - Add optional controller-scoped `POPOVER_ANCHOR` (`PartId("popover_anchor")`, `Count::ZeroOrOne`)
     for `PopoverAnchor` (following ADR-0027 container-part isolation so nested display components
     exporting generic `anchor` Mod parts never collide).
   - Relax `TRIGGER` on `POPOVER_PARTS` to `Count::ZeroOrOne` (preserving `PartRole::Decorator`
     and `.with_routes(&["context"])`) so controlled `PopoverRoot(open <=> open)` with
     `PopoverAnchor` and no `PopoverTrigger` validates cleanly.
   - Add `CONTENT_TITLE` (`overlay_title`) and `CONTENT_DESCRIPTION` (`overlay_description`)
     to `POPOVER_PARTS` and dedicated `HOVER_CARD_PARTS` for automatic, collision-proof
     `labelled_by`/`described_by` projection.
2. **Layout-anchor, `opener`, `HoldButton`, truncation, and `suppress_default_click` seams**:
   - Resolve `placement_anchor = popover_anchor.or(trigger)` for `ControlKind::Popover` (and
     `trigger` for `HoverCard`/`Tooltip`) through `Display::Contents` wrappers using 0-alloc
     `find_in_subtree`, separating temporary child unavailability (`anchor_hidden` + auto-restore)
     from occupant replacement, and tracking `opener: Option<OccupantId>` separately from
     `trigger`/`anchor`.
   - Add `ControlSemantics::suppress_default_click` in `fret-core` so controller-owned transparent
     `TRIGGER_WRAPPER` / `CLOSE_WRAPPER` boxes omit ghost `ACTIVATE` actions without disturbing
     ordinary `Display::Contents` containers.
   - Preserve externally controlled sibling `Tooltip` values when a shared `Popover` opens, clear
     `hover.suppressed` cleanly on leave/cleanup, reuse `BaseRuntime` scratch `Vec`s (`0 B` steady
     state across 10+ closed compound overlays), sync dynamic RTL anchor flips, generalize
     `HoldButton` completion to wrapped `TRIGGER` & `CLOSE`, and scan wrapped trigger subtrees for
     `only-when-truncated`.
   - Route `Popover` `spring_load_delay` to the wrapped interactive trigger when `TRIGGER` is
     `Display::Contents`, and verify managed `HoverCard` floating placement without `@portal`.
3. **Tests (`crates/fret-base/tests/controls/compound_popovers.rs`)**:
   - 20 integration tests covering separate/anchor-only `PopoverAnchor`, nested generic `anchor`
     collision isolation, temporary child unavailability matrix, swapped wrapped trigger opener,
     dynamic RTL anchor flip, `Display::Contents` `PopoverTrigger`/`PopoverClose` (`Button` &
     `HoldButton` full mouse/Enter/AccessKit matrices), `overlay_title`/`overlay_description`,
     managed `HoverCardRoot`, `TooltipRoot` + `TooltipProvider` + controlled sibling suppression +
     multi-child `only-when-truncated`, dual source/`.fretb` parity, and `0 B` steady-state across
     10 closed compound overlays.

## Seam 2: `@fret_ui/app` 21 Compound Primitives (Disjoint Parallel Tracks)

- **Seam 2A (`registries/fret-ui-app/src/components/popover.fret`) — 10 primitives**:
  - `PopoverRoot`, `PopoverTrigger`, `PopoverAnchor`, `PopoverContent` (`w-72` / `288dp`, `p-4` / `16dp`, bounded `scroll_view`, optional `show_arrow`), `PopoverHeader`, `PopoverTitle`, `PopoverDescription`, `PopoverFooter`, `PopoverClose`, `PopoverArrow`.
  - Keep legacy `Popover(...)` facade 100% intact.
- **Seam 2B (`registries/fret-ui-app/src/components/tooltip.fret`) — 11 primitives**:
  - `TooltipRoot`, `TooltipTrigger`, `TooltipContent` (`show_arrow: Bool = true`, slot supporting rich content like `Kbd` or `message: String`), `TooltipArrow` (alongside existing `TooltipProvider`).
  - `HoverCardRoot`, `HoverCardTrigger`, `HoverCardContent` (`w-64` / `256dp`, `p-4` / `16dp`, bounded `scroll_view`, optional `show_arrow`), `HoverCardHeader`, `HoverCardTitle`, `HoverCardDescription`, `HoverCardArrow`.
  - Keep legacy `Tooltip(...)`, `HoverCard(...)`, `TooltipProvider(...)` facades 100% intact.

## Seam 3: Story, Bidirectional Registration, GPU Goldens, Visual Diff & Audit

- Add `@story("app.compound-popovers")` in `registries/stories/src/app/compound_popovers.fret`
  (+ mirror and bidirectional updates across `registry_stories.rs`, `registry_app.rs`,
  `gallery/mod.rs`, `table_showcase/bindings.rs`, `parity.rs`, `app_matrix.rs`, `catalog.rs`).
- Update `tools/check_boundaries.py` / `craft_oracle` closed set if needed (`anchor` / `arrow`
  if flagged, keeping strict zero-leak guardrails).
- Add RTX 4090 GPU golden tests (`kits/fret-ui-assets/tests/gpu_goldens/compound_popovers.rs`)
  covering Light/Dark/HC, RTL, 2.0x text scale, `PopoverAnchor` offset positioning, `HoverCard`
  rich content, and `Tooltip` with `Kbd` + arrow, plus side-by-side `shadcn/ui` v4 visual diff.
- Run fresh-context Codex adversarial audit (`astra + high`), triage & fix all P0/P1/P2 findings,
  and pass all Root, Kits, Fuzz, GPU, boundary, docs, and privacy gates.
