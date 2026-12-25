# Plan 78: Compound Primitives Wave C (`DropdownMenu*`, `ContextMenu*`)

- **Status**: Completed (Merged to main)
- **Date**: 2026-12-25
- **Depends On**: [Plan 73](./73-compound-primitives-vertical-spike-select-and-combobox.md), [Plan 74](./74-compound-primitives-wave-a-modal-and-edge-overlays.md), [Plan 75](./75-compound-primitives-wave-b-popovers-and-tooltips.md), [ADR-0027](../adr/0027-compound-primitives-over-frozen-v1.md)

## Goal

Complete the overlay/popup compound-primitive trilogy (Waves A + B + C) by shipping zero-boilerplate
`@fret(1)` compound primitives for `DropdownMenu*` (15 exports) and `ContextMenu*` (14 exports) in
`@fret_ui/app`, matching `shadcn/ui` v4 (`new-york-v4`) visual anatomy and ergonomics while
preserving 100% backwards-compatible `Menu`, `ContextMenu`, `MenuBar`, `Submenu`, `MenuItem` struct,
Mod `export part` ABI, safe-corridor submenu hover triangles, `WakeDemand::Parked`, and `0 B`
steady-state frame allocations.

## Seam 1: `fret-base` Menu Runtime Seams & Integration Tests

1. **Zero-allocation child-control item discovery (`CONTENT`-scoped)**:
   - Replace `BaseRuntime::menu_items` (previously inspecting only `control.parts` matching
     `ITEM | ENTRY`, which missed wrapped child `MenuItem` / `MenuItemCheckbox` / `MenuItemRadio` /
     nested `Menu` controllers due to `fret-data` `build.rs:2034` setting `part_name = None` on
     child controller roots) with zero-allocation iterative DFS bounded inside `CONTENT` (for
     `Menu`/`ContextMenu`) or `root` (for `MenuBar`) and stopping at nested controller and layer
     boundaries.
   - Add zero-allocation `BaseRuntime::menu_contains_item` for hot pointer-hover and menu-switch
     paths, defer `menu_items()` collection in `sync_menu` until initial focus actually applies,
     guard legacy plain-node `ITEM | ENTRY` projections inside `CONTENT`, and mark enclosing
     `Menu`/`ContextMenu`/`MenuBar` controllers affected when child items spawn, retire, or reorder.
   - Inherit `close_on_select` from enclosing `Menu`/`ContextMenu` ancestors when child menu items
     omit an explicit override.
2. **Controller-scoped parts (ADR-0027 collision isolation)**:
   - Add `MENU_SUB_TRIGGER` (`PartId("menu_sub_trigger")`, `Count::ZeroOrOne`) and
     `MENU_RADIO_GROUP` (`PartId("menu_radio_group")`, `Count::ZeroOrMore`, `DescendantOf("content")`)
     to `POPUP_PARTS` (preserving `CONTENT`, `ARROW`, `TRIGGER`, `ITEM`, and `ENTRY`).
   - Scope unnamed (`group: ""`) `MenuItemRadio` controls to their enclosing `MENU_RADIO_GROUP` node
     so multiple `DropdownMenuRadioGroup` / `ContextMenuRadioGroup` blocks in one menu never collide.
3. **`Display::Contents` triggers, `HoldButton` / `Button` parity, `ContextMenu` anchor, and `0 B` projection**:
   - Wire `tree.set_control_suppress_default_click(wrapper, is_transparent_wrapper)` on `TRIGGER` /
     `MENU_SUB_TRIGGER` wrappers so `Display::Contents` wrappers never advertise ghost `ACTIVATE`
     actions and restore cleanly when `attached` toggles back to `false`.
   - Extend `resolve_menu_trigger` and `resolve_menu_layout_anchor` with 0-alloc `find_in_subtree`
     to support `Button`, `HoldButton`, `R::Button`, and focusable / laid-out descendants inside
     `Display::Contents`, preserving structural anchor identity across temporary unavailability.
   - Route `HoldButton` wrapped menu triggers through `HoldButton`'s full hold duration before
     opening/closing the menu, and fire wrapped `Button` `press` actions once when attached via
     `Display::Contents` while preserving legacy `Menu` `fill trigger` contracts.
   - Resolve `ContextMenu` `Display::Contents` `ContextMenuTrigger` layout anchors and project
     `SHOW_CONTEXT_MENU` onto the laid-out child without hijacking left-click on interactive children.
   - Eliminate the per-projection `Vec<NodeId>` heap allocation in `menus/projection.rs`
     (`has_focusable_descendant`).
4. **Tests (`crates/fret-base/tests/controls/compound_menus.rs`)**:
   - Comprehensive suite covering `DropdownMenu*` & `ContextMenu*` anatomy, nested `Submenu`
     safe-corridor hover triangles, `CheckboxItem` / multi-`RadioGroup` isolation (uncontrolled,
     per-item two-way, and group-level `value`), destructive items, `Display::Contents` `Button` &
     `HoldButton` triggers, `ContextMenu` right-click / touch hold / `Shift+F10` / `SHOW_CONTEXT_MENU`
     / programmatic `Display::Contents` anchor, RTL submenu direction & `mirror_rtl`, disabled items
     & sub-triggers, typeahead without shortcut pollution, nested menu inside `Dialog`/`Popover`,
     source & `.fretb` bundle parity, `WakeDemand::Parked`, and `0 B` steady-state across 10 closed
     compound menus.

## Seam 2: `@fret_ui/app` 29 Compound Primitives (`menu.fret`)

- Export 15 `DropdownMenu*` primitives (`DropdownMenuRoot`, `DropdownMenuTrigger`,
  `DropdownMenuContent`, `DropdownMenuGroup`, `DropdownMenuLabel`, `DropdownMenuItem`,
  `DropdownMenuCheckboxItem`, `DropdownMenuRadioGroup`, `DropdownMenuRadioItem`,
  `DropdownMenuSeparator`, `DropdownMenuShortcut`, `DropdownMenuSub`, `DropdownMenuSubTrigger`,
  `DropdownMenuSubContent`, `DropdownMenuArrow`) and 14 `ContextMenu*` primitives
  (`ContextMenuRoot`, `ContextMenuTrigger`, `ContextMenuContent`, `ContextMenuGroup`,
  `ContextMenuLabel`, `ContextMenuItem`, `ContextMenuCheckboxItem`, `ContextMenuRadioGroup`,
  `ContextMenuRadioItem`, `ContextMenuSeparator`, `ContextMenuShortcut`, `ContextMenuSub`,
  `ContextMenuSubTrigger`, `ContextMenuSubContent`) over shared private `CompoundMenu*` internals.
- Avoid `E207` module-scope collision with `export struct MenuItem` while keeping legacy `Menu`,
  `ContextMenu`, `MenuBar`, `Submenu`, `MenuItem`, `MenuItemKind`, `MenuItemVariant`, and
  `MenuCheckRequest` 100% intact and byte-for-byte mirrored in `kits/fret-ui-assets`.

## Seam 3: Story & RTX 4090 GPU Goldens

- Add `@story("app.compound-menus")` in `registries/stories/src/app/compound_menus.fret` and mirror
  byte-for-byte to `kits/fret-ui-assets/assets/fret-ui-stories/src/app/compound_menus.fret`.
- Add RTX 4090 GPU golden suite (`kits/fret-ui-assets/tests/gpu_goldens/compound_menus.rs`) with
  `FRET_P78_CAPTURE_DIR` Light / Dark / High Contrast captures, submenu hover corridor,
  checkbox/radio contrast, destructive ink, RTL, 2.0x text scale, and `WakeDemand::Parked`.
