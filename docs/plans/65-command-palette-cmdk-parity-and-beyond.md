# Plan 65: `CommandPalette` `cmdk++` — Full Parity & Beyond (App, Studio & Headless)

- **Status**: Completed (Merged to `main`)
- **Goal**: Bring Fret's `CommandPalette` (`headless::CommandPalette` + `@fret_ui/app` + `@fret_ui/studio`) to full parity with — and surpass — `cmdk` / Linear / Raycast, combining Fret's existing desktop-grade context evaluation, virtualization, and revision-safe async loading with `cmdk`'s signature ergonomics: grouped sections with automatic empty-group hiding, keyword-weighted fuzzy ranking, live matched-character highlighting, leading icons, `always_visible` fallback actions, circular wrap + `Ctrl+N`/`Ctrl+P` + `Alt+Up/Down` group navigation, and nested sub-page stacks with breadcrumb pills and empty-query `Backspace`/`Escape` back navigation.

---

## Architecture & Scope

### Wave 1 (`P65-W1`): Headless Engine & Compiler Foundation (`fret-base`, `fret-compiler`)
1. **Group Parts & Auto-Hiding Empty Groups**:
   - Add `group` (`GROUP`) and `group_label` (`GROUP_LABEL`) parts to `PALETTE_PARTS` and `GROUP_PROJECTION` to `COMMAND_PALETTE` projections.
   - During `Collection::project`, automatically hide any `GROUP` part whose descendant `OPTION` parts are all hidden (`projection.hidden = !has_visible_option`), and tag visible groups with `data-group-position` (`"first"` vs `"subsequent"`) so inter-group dividers never appear above the first visible group.
2. **Keywords, `always_visible` (`forceMount`), Multi-Term CJK-Friendly Fuzzy Ranking, Pluggable `CommandMatcher` & Live Matched-Character Highlighting**:
   - Upgrade `crates/fret-base/src/fuzzy.rs` with zero-dictionary CJK & multi-term improvements (0 KB static dictionary bloat):
     - Unicode whitespace & fullwidth space (`\u{3000}`) multi-term splitting with order-independent matching (`"png 导出"` matches `"导出透明背景 PNG"` and highlights both matched spans).
     - Consecutive-character streak bonus, CJK <-> Latin/Digit script-boundary start bonus (`"导出PNG"`), and fullwidth ASCII folding (`ＰＮＧ` -> `png`).
   - Add a pluggable `CommandMatcher` trait (`Fn` / trait object hook on `BaseRuntime`, defaulting to Fret's built-in matcher) so hosts requiring Pinyin initials (`"sz"` -> `"设置"`), Hangul Choseong, Romaji, or dictionary segmentation (`jieba-rs` / `icu_segmenter` / `nucleo-matcher`) can inject custom scoring + highlight `byte_ranges` without bloating `crates/` or WASM bundles.
   - Support optional `item_metadata` (`item-metadata`) on `headless::CommandPalette` carrying per-`RowKey` `keywords` and `always_visible` (`forceMount` equivalent).
   - Upgrade authored local filtering in `Collection::filter_options` from boolean `fuzzy_is_match` to the unified matcher (`fuzzy_match_aliases` / custom `CommandMatcher`) so authored `CommandPalette` computes real `FuzzyMatch` scores and `byte_ranges`/`grapheme_ranges`, preserves `always_visible` fallback rows even when zero standard rows match, and emits `data-match-graphemes`.
   - Render matched characters live on `row.label` via `UiTree::set_rich_inline_text` (`TextSpan` with bold `FontWeight::BOLD`, plus underline in high-contrast mode) whenever `matched.byte_ranges` is non-empty, restoring plain text when cleared — zero extra nodes, zero steady-state allocations, works for both registered and authored palettes.
3. **Keyboard Craft & Nested Sub-Page Navigation**:
   - Add `wrap_navigation` (`wrap-navigation`, `Bool`) prop on `headless::CommandPalette` (default `true` for `CommandPalette` loops) forwarded to `LinearNavDelegate::new(Orientation::Vertical, wrap, page_size)`.
   - Support `Ctrl+N` / `Ctrl+P` (next/prev option) and `Alt+ArrowDown` / `Alt+ArrowUp` (jump to first enabled option in next/previous visible `GROUP`) when focused in `CommandPalette`.
   - Add `has_parent_page` (`has-parent-page`, `Bool`) prop and `back` event on `headless::CommandPalette`:
     - Pressing `Backspace` while `has_parent_page == true`, `query` is empty, and not in IME composition emits `back()` instead of mutating nothing.
     - Pressing `Escape` while `has_parent_page == true` emits `back()` (popping the sub-page while keeping the modal open and search input focused) instead of dismissing the modal; a subsequent `Escape` at root (`has_parent_page == false`) dismisses the modal normally.

### Wave 2 (`P65-W2`): `@fret_ui/app`, `@fret_ui/studio` & Flagship `enterprise_dashboard` Showcase
1. **`@fret_ui/app::CommandPalette` (`registries/fret-ui-app/src/components/command_palette.fret`)**:
   - Additive fields on `CommandItem` (backward-compatible defaults): `icon: AssetRef<Icon>? = null`, `keywords: String? = null`, `always_visible: Bool = false`, `has_submenu: Bool = false`.
   - New exported `CommandGroupSection` struct (`id: RowKey, heading: String, items: List<CommandItem>`) and `groups: List<CommandGroupSection>? = null` prop on `CommandPalette`.
   - New exported declarative primitives: `CommandGroup(heading: String, ...)` (`export part group` + `export part group_label`), `CommandSeparator()`, and `CommandOption(...)` for JSX/`cmdk`-style custom slots.
   - Sub-page navigation props & events: `pages: List<String> = []`, `wrap_navigation: Bool = true`, `event back()`, rendering a crisp clickable back chevron + compact Zinc breadcrumb pills inside the integrated search header.
   - Leading `15dp` icon slot and trailing subtle `$Icons.chevron_right` submenu affordance on `CommandRow`.
2. **`@fret_ui/studio::CommandPalette` (`registries/fret-ui-studio/src/components/command_palette.fret`)**:
   - Synchronize Studio `CommandPalette` to the crisp edge-to-edge `cmdk` Obsidian workbench aesthetic (`480dp` card, integrated borderless search header with `$Icons.search` + breadcrumb pills, subtle active row highlight, leading icons, `CommandGroupSection` / `CommandGroup` / `CommandSeparator`, `keywords`, `always_visible`, `has_submenu`, `wrap_navigation`, `on back`).
3. **Mirror, Flagship Dogfooding & Visual/Contract Verification**:
   - Mirror both registries byte-for-byte into `kits/fret-ui-assets/assets/` and pass `parity`, `registries`, `craft_oracle`, `completeness_matrix`, and RTX 4090 `gpu_goldens`.
   - Upgrade `crates/fret-host/examples/enterprise_dashboard/` to exercise grouped commands with icons + shortcuts, nested `"Theme"` / `"Team"` sub-pages with `Backspace`/`Escape` back navigation, live matched-character highlighting, and `always_visible` `"Search tasks for ..."` fallback action; capture and visually inspect RTX 4090 screenshots via `read_file`.

---

## Acceptance Criteria

1. `CommandPalette` supports grouped rendering with automatic empty-group hiding, keyword-aware fuzzy matching, live bold matched-character highlighting, leading icons, `always_visible` fallback rows, `wrap_navigation`, `Ctrl+N`/`Ctrl+P`, `Alt+ArrowDown`/`Alt+ArrowUp` group jumping, and nested sub-page stacks (`pages` + `on back` via empty `Backspace` or `Escape`).
2. Both `@fret_ui/app::CommandPalette` and `@fret_ui/studio::CommandPalette` share the crisp `cmdk` visual grammar and pass all compiler lints, `parity`, `registries`, `craft_oracle`, `completeness_matrix`, and RTX 4090 `gpu_goldens`.
3. `enterprise_dashboard` demonstrates root grouped palette, fuzzy highlight + hidden empty groups + fallback action, and nested sub-page breadcrumbs, with automated interaction tests and visually inspected RTX 4090 PNG captures.
