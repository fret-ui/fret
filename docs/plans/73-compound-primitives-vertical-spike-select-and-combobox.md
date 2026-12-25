# Plan 73: Compound Primitives Vertical Spike (`Select` & `Combobox`) + `shadcn/ui` v4 Visual Parity

## Status

- **Priority**: P1
- **Status**: Completed (Merged to `main`)
- **Scope**: Validate whether `@fret(1)` + `BaseRuntime` natively support `shadcn/ui` v4-style zero-boilerplate Compound Primitives by deeply refactoring `Select` and `Combobox` end-to-end (headless `anchor`/`clear` seams -> `@fret_ui/app` exported compound primitives + backwards-compatible config facades -> RTX 4090 1:1 visual proof across Light/Dark/High-Contrast -> DSL ergonomics evaluation & rollout blueprint for remaining components).
- **Authoritative References**: [Component Craft Standards](../component-craft-standards.md), [shadcn/ui Visual Checklist](../shadcn-visual-checklist.md), [Core Contracts](../contracts.md), [ADR-0012](../adr/0012-skin-agnostic-controls.md), [Language Spec](../fret-language-spec.md)

## Problem Statement

Comparing Fret's official `@fret_ui/app` `Select` and `Combobox` against upstream `shadcn/ui` v4 (`new-york-v4/ui/{select,combobox}.tsx`) exposed both architectural ergonomics friction and four concrete visual/interaction defects:

1. **Monolithic config-only authoring**: Callers could only pass flat `items`/`groups` structs into `Select(...)` or `Combobox(...)`, with no composable `SelectRoot`/`SelectTrigger`/`SelectValue`/`SelectContent`/`SelectItem` or `ComboboxRoot`/`ComboboxInput`/`ComboboxContent`/`ComboboxList`/`ComboboxItem` primitives for rich custom items, badges, inline headers/footers, or `shadcn/ui` v4's inline-typing `ComboboxInput`.
2. **Dual gray highlight bars**: `OptionSkin` used `when (.hover || .active) && !.disabled`, even though `fret-base` already synchronizes `.active` on pointer movement and suppresses stale hover during keyboard navigation. Moving the keyboard cursor while the pointer rested over another option rendered two competing highlighted rows simultaneously.
3. **Unwanted focus chrome on items & triggers**:
   - `OptionSkin` spread `...FocusSkin`, contradicting `shadcn/ui` v4's `outline-hidden` on menu/listbox items (outside `.high_contrast`).
   - `SelectTrigger` reused `FieldSkin` verbatim, which binds the 3dp focus halo to `.focused` (pointer clicks too) rather than `.focus_visible` (keyboard navigation), leaving a heavy bright ring around closed `Select` triggers after mouse selection.
4. **Hardcoded popup width & missing inline-input anchor/clear seams**:
   - `Select` and `Combobox` popups hardcoded `w: clamp(0dp, 272dp, 100vw)` rather than `clamp(8rem, .fit, 100vw)` sized to the anchor via `MATCH_ANCHOR_WIDTH`.
   - `fret-base`'s `Collection` popup anchored strictly to `parts.trigger.or(owner)` and assumed `parts.trigger.is_some()` meant popup-internal search, preventing an inline `ComboboxInput` container from housing both an inline `text_input`, a trailing chevron `trigger`, and an auto-hiding `clear` button while anchoring popup width to the full input frame.

## Architecture & Deliverables

### Seam 1: `fret-base` Collection `anchor`, `clear`, and Inline-Input Support
- Add optional (`Count::ZeroOrOne`) `ANCHOR = PartId("anchor")` to `SELECT_PARTS`, `EDITOR_PARTS`, and `COMBOBOX_PARTS`, resolving popup anchor via `parts.anchor.or(parts.trigger).or(owner)`.
- Add optional (`Count::ZeroOrOne`) `CLEAR = PartId("clear")` to `COMBOBOX_PARTS` (projected as `Role::Button`, auto-hidden when empty, `FocusMode::None` + `FocusOnPointer::KeepPrior`, clearing accepted selection and filter query on activation).
- Add `Collection::has_inline_input(&self, tree)` (checking whether `parts.input` sits outside `parts.content`) so inline `ComboboxInput` with a companion chevron `trigger` still projects the accepted label at rest, toggles cleanly without stealing Tab stops (`FocusMode::None` + `FocusOnPointer::KeepPrior`), and leaves popup-search `Combobox` and `TagInput` 100% unchanged.
- Cover all new behaviors with dedicated tests in `crates/fret-base/tests/controls/`.

### Seam 2: `@fret_ui/app` Compound Primitives & Backwards-Compatible Facades
- **`registries/fret-ui-app/src/components/select.fret`** (+ byte-for-byte mirror in `kits/fret-ui-assets/assets/`):
  - Fix `OptionSkin`: remove `...FocusSkin` outside `.high_contrast`, switch active highlight to single-cursor `when .active && !.disabled { bg: $AppTokens.surface.elevated }` (`#F5F5F5` Light / `#262626` Dark = exact `shadcn/ui` v4 Neutral `--accent`), keep resting `.selected` clean (right-aligned `CheckIcon` only outside `.high_contrast`).
  - Add `SelectTriggerSkin` (`focus_visible` halo instead of click-triggered `.focused` halo; Neutral `FieldSkin` base).
  - Export zero-boilerplate compound primitives: `SelectRoot`, `SelectTrigger`, `SelectValue`, `SelectContent`, `SelectGroup`, `SelectLabel`, `SelectItem`, `SelectSeparator`, `SelectEmpty`.
  - Rebuild `Select<K>(...)` directly on top of these primitives, preserving 100% backwards compatibility (`export part` surface, keys, `@virtual` adapter, controlled/uncontrolled ports).
- **`registries/fret-ui-app/src/components/combobox.fret`** (+ byte-for-byte mirror):
  - Export zero-boilerplate compound primitives: `ComboboxRoot`, `ComboboxInput` (authentic `shadcn/ui` v4 inline-typing field with `anchor`, borderless `input`, optional chevron `trigger`, and optional `clear` button), `ComboboxTrigger`, `ComboboxValue`, `ComboboxClear`, `ComboboxContent`, `ComboboxList`, `ComboboxItem`, `ComboboxGroup`, `ComboboxLabel`, `ComboboxSeparator`, `ComboboxEmpty`, `ComboboxCreateItem`.
  - Rebuild `Combobox(...)` directly on top of the primitives, keeping 100% compatibility with existing popup-search contracts and `@virtual` lists.
- Add a Compound Primitives showcase specimen exercising inline-typing `ComboboxInput` + rich custom `ComboboxItem` rows + compound `SelectRoot` composition.

### Seam 3: RTX 4090 1:1 Visual Proof, Audit, DSL Ergonomics Findings & Ship
- Render RTX 4090 close-ups of `Select` and `Combobox` across Light, Dark, and High Contrast in Closed, Open, Pointer Hover, Keyboard Active, Selected, Inline Typing, Grouped, and Creatable states; visually inspect every PNG via `read_file`.
- Verify `0 B` steady-state allocations, `WakeDemand::Parked`, `parity`, `fret-compiler::registries`, fresh-context Codex adversarial audit, full CI-parity (`fmt`, `clippy -D warnings`, `check_boundaries.py`, `check_docs.py`), and RTX 4090 `gpu_goldens` + `gallery --verify-pixels`.
- Record concrete `@fret(1)` compound-primitive ergonomics findings (what worked natively vs any remaining DSL friction) and the prioritized per-component rollout queue for subsequent plans.

## Acceptance Criteria

1. `fret-base` unit/integration tests verify `anchor` width matching, inline `ComboboxInput` + chevron `trigger` + `clear` button lifecycle, Escape restoration, controlled veto safety, and single active cursor across pointer hover + keyboard navigation.
2. Callers compose `SelectRoot { SelectTrigger { SelectValue(...) } SelectContent { SelectGroup { SelectLabel(...) SelectItem(...) } } }` and `ComboboxRoot { ComboboxInput(show_clear: true) ComboboxContent { ComboboxList { ComboboxItem(...) } } }` with **zero** manual `as part x = x` wiring.
3. Existing `Select(...)` and `Combobox(...)` callers, `@virtual` adapters, `export part` Mod contracts, and all `zag_matrix_app` / `registries` / `completeness_matrix` / `gpu_goldens` suites pass with zero regressions.
4. RTX 4090 1:1 visual captures visually verified across Light/Dark/High-Contrast showing single highlight bar, zero unwanted focus box on items or clicked `SelectTrigger`, exact popup-to-anchor width alignment, crisp right-aligned checkmark, and clean inline typing.
5. Fresh-context Codex adversarial audit reports 0 unresolved P0/P1 findings.

## Completion Summary & Measured Results

### Delivered & Verified
- **Engine Seams (`crates/fret-base/src/controls/collection/`)**:
  - Added optional `ANCHOR = PartId("anchor")` (`SELECT_PARTS`, `EDITOR_PARTS`, `COMBOBOX_PARTS`), separating `popup_logical_opener` (outside-click & focus-outside scope) from `popup_placement_anchor` (geometry & `MATCH_ANCHOR_WIDTH`) with live open-layer re-anchoring on non-detaching anchor swaps and clean retirement on detached anchor unmount.
  - Added optional `CLEAR = PartId("clear")` (`COMBOBOX_PARTS`) with SSOT projection & execution predicates (`has_clearable_selection`, `has_clearable_query`, `clear_value_for`, `clear_allowed`, `clear_part_blocked`): preserves `removable: false` and disabled chips in multi-select, blocks `read_only`/`disabled` roots/inputs/clears, guards both marked and pending IME commits (`has_active_ime`), and defers search-query reset via `pending_clear` until host acceptance so controlled vetoes preserve active search context.
  - Added `Collection::has_inline_input(&self, tree)` so inline `ComboboxInput` keeps `Role::ComboBox` + `HasPopup::ListBox` + `EXPAND`/`COLLAPSE` on the focusable `input` (`EditableComboBox`), projects the trailing chevron `trigger` as an auxiliary `Role::Button` (`FocusMode::None`, `FocusOnPointer::KeepPrior`, deterministically resetting to `FocusOnPointer::Default` if topology switches back), honors `close_on_select` on single-select `Combobox`, re-projects on `ImePreedit`, and avoids restarting blurred-window caret timers (`window_has_focus`).
- **Official `@fret_ui/app` Compound Primitives (`registries/fret-ui-app/src/components/{select,combobox}.fret` + mirrors)**:
  - Exported 9 `Select` primitives (`SelectRoot<K>`, `SelectTrigger`, `SelectValue`, `SelectContent`, `SelectGroup`, `SelectLabel`, `SelectSeparator`, `SelectItem<K>`, `SelectEmpty`) and 13 `Combobox` primitives (`ComboboxRoot<K>`, `ComboboxInput`, `ComboboxTrigger`, `ComboboxValue`, `ComboboxClear`, `ComboboxContent`, `ComboboxList`, `ComboboxItem<K>`, `ComboboxGroup`, `ComboboxLabel`, `ComboboxSeparator`, `ComboboxEmpty`, `ComboboxCreateItem`).
  - Added `SelectTriggerSkin` (pixel-aligned with `FieldSkin` geometry, `.focus_visible` halo removing sticky click focus rings), fixed `OptionSkin` (`outline-hidden` outside HC, single `.active` cursor matching `$AppTokens.surface.elevated` `#262626`/`#F5F5F5`), upgraded `ComboboxInlineAffordanceSkin` to `app_target(coarse, 24dp)` (`44dp` coarse touch target), used true slot delegation (`fill ... => slot ...`) on `ComboboxItem`/`ComboboxGroup`, and rebuilt config facades `Select` / `Combobox` on the shared primitives (retiring the legacy `"app SelectControl eager items"` craft-oracle waiver!).
  - Added runnable catalog story `@story("app.compound-choices")` (`registries/stories/src/app/compound_choices.fret` + mirror) and RTX 4090 visual/runtime parity test `kits/fret-ui-assets/tests/gpu_goldens/compound_choices.rs`.
- **Fresh-Context Codex Adversarial Audit (`0 P0`, `4 P1`, `8 P2` — all 12/12 fixed & locked by regression tests)**:
  - Fixed P1-1 (`ComboboxItem` true slot delegation), P1-2 (multi-select `CLEAR` preserving locked/disabled chips), P1-3 (`read_only` root/input blocking `CLEAR` + `ComboboxRoot(read_only:)`), P1-4 (inline `input` owning `ComboBox`+`EXPAND`/`COLLAPSE` while chevron `trigger` projects `Role::Button`), plus all 8 P2s (`has_active_ime` pending guard + `ImePreedit` re-projection, `pending_clear` veto query preservation, sibling `anchor` logical-opener separation, live anchor re-sync, deterministic `FocusOnPointer::Default` reset, `44dp` coarse target, single-select `close_on_select`, and strengthened `0 B` multi-state / computed-fill / AccessKit assertions).
- **Verification Gates (All Green)**:
  - `fret-base::controls` new suite (`inline_combobox`, `multi_combobox_clear`, `read_only_inline_input`, `sibling_anchor`, `single_select_combobox`, `0 B` flush across closed-long-key / open-filtering / empty states): **12/12 passed** (`0.38s`).
  - Root full CI (`fmt`, `check_boundaries.py`, `check_docs.py`, `test_check_boundaries.py` 123/123, `clippy -D warnings` across default/vello/no-default, `cargo doc -D warnings`, `nextest --profile ci`): **6,856/6,856 passed** (`9m 36s`), `fuzz` corpus **35/35 passed**.
  - Kits full CI (`clippy -D warnings`, `parity` **25/25**, `completeness_matrix`, `craft_oracle`, `catalog`, `stories_catalog`, `nextest --profile ci`): **2,707/2,707 passed** (after registering `app.compound-choices` & retiring the resolved waiver).
  - Real RTX 4090 GPU gates: `gpu_goldens` **94/94 passed** (`48.93s`, **0-pixel diff** on all 5 `app-*.png` goldens without golden churn), `gallery --verify-pixels` **PASS**, and all Light/Dark/High-Contrast close-up renders visually inspected.

### `@fret(1)` Compound Primitives Ergonomics Verdict

**Verdict: Strongly Suitable — Zero DSL Spec Changes Needed.**

1. **Zero-boilerplate part propagation works natively**: Child components without `wraps` that expose `as export part <role>` propagate parts transparently up to an enclosing `wraps headless::*` controller (`SelectRoot`, `ComboboxRoot`), enabling authentic `shadcn/ui` v4 JSX-like composition with zero manual `as part x = x` boilerplate at call sites.
2. **Four concrete authoring rules validated for future component waves**:
   - **Always make `inout value: K?` generic (`<K>`)** on compound roots (`SelectRoot<K>`, `ComboboxRoot<K>`) so callers can bind `String?`, `u64?`, or `RowKey?` without hitting `E407`.
   - **Always use true slot delegation (`fill name => slot name` and `fill => slot`)** in wrapper primitives (`ComboboxItem` -> `SelectItem`); plain `slot` or `fill name { slot name }` suppresses inner default fallbacks.
   - **Keep Mod `export part` facades cleanly layered**: config-driven facades (`Select`, `Combobox`) compose shared child primitives inside an internal `wraps` controller to keep static Mod `export part` surfaces intact while compound roots expose open `slot` composition.
   - **Preserve resting geometry parity across sibling skins**: trigger skins (`SelectTriggerSkin`) that sit beside `FieldSkin` controls must match corner radius and `corner_smoothing` identically while differing only in focus modality (`.focus_visible` vs `.focused`).

### Prioritized Per-Component Compound Primitives Rollout Queue

Following this validated blueprint, remaining `@fret_ui/app` components can now be rolled out one family per focused wave (each preserving backwards-compatible config facades + Mod ABI + catalog story + RTX 4090 visual proof + fresh Codex audit):

1. **Wave A (Modal & Sheet Overlays)**: `Dialog` (`DialogRoot`/`Trigger`/`Content`/`Header`/`Title`/`Description`/`Footer`/`Close`), `AlertDialog`, `Sheet`, `Drawer`.
2. **Wave B (Anchored Popovers & Hints)**: `Popover` (`PopoverRoot`/`Trigger`/`Anchor`/`Content`/`Header`/`Footer`/`Arrow`), `HoverCard`, `Tooltip`.
3. **Wave C (Command & Action Menus)**: `Menu` / `DropdownMenu` (`MenuRoot`/`Trigger`/`Content`/`Group`/`Label`/`Item`/`CheckboxItem`/`RadioGroup`/`RadioItem`/`Sub`/`SubTrigger`/`SubContent`/`Separator`/`Shortcut`), `ContextMenu`.
4. **Wave D (Disclosure & Navigation)**: `Tabs` (`TabsRoot`/`TabsList`/`TabsTrigger`/`TabsContent`), `Accordion` (`AccordionRoot`/`AccordionItem`/`AccordionTrigger`/`AccordionContent`), `Collapsible`, `ToggleGroup`.
5. **Wave E (Data Surfaces & Palette)**: `Card` (`Card`/`CardHeader`/`CardTitle`/`CardDescription`/`CardAction`/`CardContent`/`CardFooter`), `CommandPalette` (compound `CommandDialog`/`CommandInput`/`CommandList`/`CommandEmpty`/`CommandGroup`/`CommandItem`), and `Table` composable header/body/row/cell wrappers.
