# Plan 84 Wave E1: `@fret_ui/app` `Card*`, `Command*`, and `Table*` Compound Primitives

## Status

- **Priority**: P1
- **Status**: Completed (Pending integration to `main`)
- **Scope**: Complete the final wave of `@fret_ui/app` compound primitives (`Card*`, `Command*`, and `Table*` — 29 primitives + `CardSize` enum) along with their required `fret-base` (`Collection` / `CommandPalette`) and `kits/fret-table` composable section seams, byte-for-byte mirrors under `kits/fret-ui-assets/assets/`, catalog story (`app.compound-wave-e1`), bidirectional coverage wiring, and RTX 4090 GPU golden verification.
- **Authoritative References**: [ADR-0027](../adr/0027-compound-primitives-over-frozen-v1.md), [Compound Primitives Roadmap](../compound-primitives-roadmap.md), [Plan 84 Wave E2](./84-compound-primitives-wave-e2.md), [Component Craft Standards](../component-craft-standards.md), [shadcn/ui Visual Checklist](../shadcn-visual-checklist.md), [Language Spec](../fret-language-spec.md)

---

## Architecture & Runtime Seams

### 1. `fret-base` `CommandPalette` Compound Seams (`crates/fret-base/src/controls/collection/`)
- **Sibling `CommandSeparator` auto-hide**: Added `GROUP_SEPARATOR_PART` to `PALETTE_PARTS`, indexed standalone sibling separators in `CollectionParts::sibling_separators` alongside group-nested separators, and implemented a `0 B` single-pass sibling visibility projection in `project_groups()` that hides leading, trailing, consecutive, and blocked separators unless visible `GROUP`/`OPTION` content both precedes and follows them.
- **Frozen-v1 per-item metadata parts**: Added optional `Count::ZeroOrMore` parts `OPTION_KEYWORDS` (`option_keywords`) and `OPTION_ALWAYS_VISIBLE` (`option_always_visible`) to `PALETTE_PARTS`, harvested in `configure_collection_parts()` and merged cleanly with root `item-metadata` so compound `CommandItem` supports fuzzy keyword aliases and pinned always-visible items without breaking `@fret(1)`'s frozen built-in node schema or `@virtual` adapters.
- **Transparent `Display::Contents` `TRIGGER` & `CLOSE` wrappers**: Wired `Layers::is_display_contents` and iterative `0 B` descendant discovery into `Collection` (`CommandPalette`) and `BaseRuntime`'s wrapped-layer projection/activation hooks so `CommandTrigger(attached: true) { Button(...) }` and `HoldButton` work identically to `DialogTrigger(attached: true)` (ADR-0027 Section 4), projecting `HasPopup::Dialog` / `controls` / `ACTIVATE` onto the wrapped button and returning focus on dismiss.
- **Direct compound `CommandItem` activation without raw shell waivers**: Updated `is_authored_palette_option` and `choose_collection_item` so compound `CommandItem` rows without raw `on click` emit `CommandPalette`'s `select(RowKey)` action on pointer click, keyboard `Enter`, and semantic `ACTIVATE` while preserving legacy `CommandOption` click handlers without double-firing.
- **Authored empty compound lists**: Preserved `authored_palette` under `authored_results: true` even when 0 `CommandItem`s are mounted, clearing stale registry state and presenting `CommandEmpty` instead of falling back to `CommandRegistry` rows.

### 2. `kits/fret-table` Composable Section Seam (`kits/fret-table/src/mount/`)
- Updated `Tables::apply_delta`, `MountedTable::publish_collection_semantics`, `HeaderScratch::retain_offsets`, `MountedTable::sync_header_layout`, and `publish_header_semantics` to traverse transparent `SemanticsRole::Box | Auto` section wrappers (`TableHeader`, `TableBody`), bounded at nested `SemanticsRole::Table | Grid` nodes.
- Updated slot reordering in `headers.rs` and `reorder_slots` to reorder header rows strictly inside their owning parent (`TableHeader` or `semantic_root`) while preserving trailing siblings (`TableFooter`, `TableCaption`) untouched, and honored authored resize divider widths (`12dp` on `TableHead`) while keeping legacy `8dp` compatibility.

---

## Exported `@fret_ui/app` Primitives (29 Components + 1 Enum)

| Family | File | Exported Symbols | Scoping & Compatibility Notes |
| --- | --- | --- | --- |
| **`Card*`** (7 + 1 enum) | `components/card.fret` | `CardSize`, `CardRoot`, `CardHeader`, `CardTitle`, `CardDescription`, `CardAction`, `CardContent`, `CardFooter` | All Mod parts scoped as `card_*` (`card_root`, `card_header`, `card_title`, `card_description`, `card_action`, `card_content`, `card_footer`) — safely nests inside `DialogContent`, `SheetContent`, `DrawerContent`, `PopoverContent`, and `CommandDialog` without hijacking overlay parts. Preserves `Card`, `CardFrame`, `Frame`, `FramePanel`, `PanelSkin`. |
| **`Command*`** (10 core + 3 companions) | `components/command_palette.fret` | `CommandOptionData` (renamed from internal `CommandItem` struct to resolve `E207`), `CommandRoot`, `CommandDialog`, `CommandTrigger`, `CommandInput`, `CommandList`, `CommandEmpty`, `CommandGroup` (evolved), `CommandItem<K>`, `CommandSeparator` (evolved to `group_separator`), `CommandShortcut`, `CommandLoading`, `CommandError`, `CommandFooter` | `CommandDialog` directly `wraps headless::CommandPalette` (`presentation: "modal"`, never nested inside `DialogRoot`); `CommandShortcut` composes Plan 83 `KbdSequence`/`Kbd` consuming `shortcut_platform` and `active_chord_prefix`; `CommandItem` preserves `option_label` fuzzy highlights and `hit: .none` decorative icons with zero `check_boundaries.py` waivers. Preserves `CommandPalette`, `CommandOption`, `CommandGroupSection`. |
| **`Table*`** (9) | `components/data_table.fret` | `TableRoot`, `TableHeader`, `TableBody`, `TableViewport` (promoted), `TableFooter`, `TableRow`, `TableHead`, `TableCell`, `TableCaption` | Renamed private helper `TableRow` -> `DataTableRowView` (and updated `tools/check_boundaries.py`); scoped all Mod parts with `table_*`; `TableHead` uses `TableSortTrigger wraps headless::Button` (zero shell waivers) and `12dp` resize handle with resting `1px x 18dp` `$AppTokens.border.subtle` hairline + paint-only hover/pressed feedback. Preserves `DataTable`, `DataGrid`, `DataTableVariant`, `SortDirection`, `DataTableColumn`, `DataTableRow`, `TableRowSkin`, `TableCellSkin`. |

---

## Verification Coverage

- **Unit & state-machine tests**:
  - `crates/fret-base/tests/controls/compound_wave_e1.rs` (sibling separator auto-hide + `0 B` steady-state navigation, `option_keywords`/`option_always_visible` merging + direct compound selection, `Display::Contents` `Button` & `HoldButton` triggers + wrapped `CLOSE` + focus return, authored empty list vs registry fallback, sub-page `Escape` & caret-0 `Backspace` back navigation, `WakeDemand::Parked`).
  - `kits/fret-table/tests/suite/mount/composable_sections.rs` (`TableRoot { TableHeader { TableRow { TableHead... } } TableViewport(...) TableFooter { ... } TableCaption(...) }` with `gridloom-core` virtualization, sorting, `12dp` resizing, pinned columns, footer/caption preservation, `TableBody`-wrapped viewport, and nested `Table` traversal boundary).
- **Catalog story, bidirectional registrations & RTX 4090 GPU goldens**:
  - `registries/stories/src/app/compound_wave_e1.fret` (`@story("app.compound-wave-e1")`) registered in `registries/stories/fret.toml`, `registries/stories/src/index.fret`, `crates/fret-compiler/tests/registries/registry_stories.rs`, `registry_app.rs`, `kits/fret-ui-assets/tests/parity.rs`, `completeness_matrix/app_matrix.rs`, and `registries/catalog.rs`.
  - `kits/fret-ui-assets/tests/gpu_goldens/compound_wave_e1.rs` verifying Light, Dark, High Contrast, attached `CommandDialog`, nested `CardRoot` isolation inside both `CommandDialog` and `DialogContent`, interactive keyword filtering / sibling separator auto-hide / sub-page breadcrumbs / `TableHead` sorting, `0 B` steady-state, and `WakeDemand::Parked`.
