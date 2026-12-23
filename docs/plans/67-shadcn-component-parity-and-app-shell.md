# Plan 67: Core Frontend Component Parity & App Shell Primitives

- **Status**: Completed (Merged to `main`)
- **Goal**: Bring Fret's everyday application primitives (`Tooltip`/`HoverCard`/`Menu`, `Calendar`/`DatePicker`, `Combobox`/`Select`, `Kbd`, `AppSidebar`, `ResizablePanelGroup`) to full parity with `Radix` / `Base UI` / `React DayPicker` / `shadcn/ui`, retiring discovered P1/P2 overlay, datetime, and split-pane tech debt in the process.

---

## Architecture & Disjoint Parallel Waves

### Wave 1A (`P67-W1A`): Grouped & Creatable `Combobox` / `Select` (Reusing Plan 65)
- **Owned files**: `crates/fret-base/src/controls/collection/**`, `registries/fret-ui-app/src/components/{select,combobox}.fret`.
- **Scope**:
  - Extend Plan 65's live `RichText` match highlighting and zero-alloc group visibility tracking from `CommandPalette` to `Combobox` and `Select`.
  - Upgrade shared `ChoiceRow` with optional leading `icon` and secondary `description` slots (with explicit virtualized row-extent budget).
  - Add an interactive, keyboard-highlightable, localized `Create "{query}"` option row on `Combobox` (visible only when `creatable` is enabled, no exact match exists, and remote results are current/unblocked), routing both click and `Enter` through the same controlled `CREATE` action while respecting IME composition priority.
- **Acceptance**: Conformance tests for auto-hidden empty groups, first-group separator, virtual row recycling, stale remote results, controlled create rejection, and RTX 4090 visual verification.

### Wave 1B (`P67-W1B`): 2-Month Range `Calendar` & Preset `DatePicker`
- **Owned files**: `kits/fret-datetime/**`, `registries/fret-ui-app/src/components/{calendar,date_picker}.fret`.
- **Tech-Debt Cleanup**:
  - Unify `kits/fret-datetime/src/mount.rs` so data publication and semantic projection consume a single typed month-grid snapshot instead of generating grids twice and reparsing `"month|row"` string keys.
- **Features**:
  - Project explicit per-month grids (`months: List<CalendarMonthView>`) and view mode from `CalendarState`, enabling side-by-side 2-month range selection on desktop viewports (gracefully stacking vertically on narrow viewports).
  - Upgrade range styling to continuous rounded range bands per week row with distinct start/end caps, hover preview, and disabled-day breaks.
  - Add fast Month/Year dropdown jump triggers (updating browse cursor without disturbing active selection or focus restoration on `Escape`) and a structured quick-presets sidebar (`Today`, `Last 7 days`, `Last 30 days`, `This quarter`) anchored to host-injected `today`.
- **Acceptance**: Cross-month keyboard navigation, leap days, disabled dates, same-day range, dropdown `Escape` focus restoration, and RTX 4090 Light/Dark/RTL/2x captures.

### Wave 1C (`P67-W1C`): Auto Platform `Kbd` Formatting & App Shell (`AppSidebar` + `ResizablePanelGroup`)
- **Owned files**: `crates/fret-core/src/input/{keys.rs,keymap/catalog.rs}`, `crates/fret-base/src/controls/range.rs` (extracting `split_pane.rs`), `registries/fret-ui-app/src/components/kbd.fret`, `registries/fret-ui-studio/src/components/{split_panel,log_console_chrome}.fret`, new `@fret_ui/app` `app_sidebar.fret` & `resizable.fret`.
- **Tech-Debt Cleanup**:
  - Extract `SplitPane` constraint solving out of the 3,525-line `range.rs` into a dedicated `crates/fret-base/src/controls/split_pane.rs` module and replace the hardcoded `"collapse-when-empty"` node-key convention with an explicit typed pane configuration prop.
- **Features**:
  - **`Kbd` Auto Platform Formatting**: Publish host `ShortcutPlatform` via `provide` / `consume` context so `Kbd(chord: "Primary+K")` automatically resolves through `fret-core`'s `KeyChord::keycaps` (`⌘K` on macOS vs `Ctrl+K` on Windows/Linux) with canonical ARIA `aria-keyshortcuts` and localized screen-reader labels.
  - **`AppSidebar`**: First-class collapsible desktop navigation sidebar built atop `SplitPane` with icon-only rail collapse preserving item identity, focus, accessible names, and host-persisted expanded width.
  - **`ResizablePanelGroup`**: Generalize `SplitPane` to bounded N-pane horizontal/vertical groups with stable panel keys, shared min/max/collapsible constraint solving, single atomic group commit, and keyboard/double-click reset.

### Wave 2 (`P67-W2`): `TooltipProvider` Skip-Delay, Safe-Corridor Plumbing & `Menu` Arrows
- **Owned files**: `crates/fret-base/src/overlay.rs`, `crates/fret-base/src/controls/{layers/hover.rs,menus/**}`, `crates/fret-core/src/{behaviors/tooltip.rs,input/submenu.rs}`, `crates/fret-data/src/runtime/mount/portal_binding.rs`, `registries/fret-ui-app/src/components/{tooltip,popover,menu}.fret`.
- **Tech-Debt Cleanup**:
  - Wire the existing `safe-corridor` schema property (`crates/fret-data/src/schema.rs`) through `portal_binding.rs` and `fret-core/src/input/submenu.rs` so explicit `false` disables the corridor cleanly instead of being silently ignored.
  - Extract shared internal popup panel + arrow chrome in `@fret_ui/app` to eliminate duplication across `Tooltip`, `HoverCard`, `Popover`, and `Menu` (replacing the 5-level manual menu expansion with a bounded recursive/indexed model).
- **Features**:
  - **`TooltipProvider`**: Provide group identity, cold open delay, and skip-delay warm window via `provide` / `consume` so `warm_group` sharing and peer exclusivity always resolve the same scope.
  - **Menu / Submenu Arrows**: Expose optional declarative `arrow` part on `Menu` / `Submenu` positioned outside the inner scroll clip, reusing `PopupArrowSkin` and `Layer.arrow`.
- **Acceptance**: Group isolation, peer close veto, diagonal traversal after collision flip, corridor stall timeout, arrow alignment in LTR/RTL, and RTX 4090 visual inspection.
