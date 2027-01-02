# Fret Authoring, Runtime & Integration Pitfalls

Mechanical invariants belong in `fret check` lints or `tools/check_boundaries.py`; this file captures contracts, trade-offs, and language/tooling traps that contributors run into repeatedly.

---

## 1. `@fret(1)` Authoring & Styling Traps

### 1.1 Fixed non-null `color` defaults on custom `Icon(...)` components
`@fret_ui/icons::Icon` and `NamedIcon` default to `color: Color? = null`, inheriting the surrounding text color (`currentColor`) so icons follow light/dark themes and `.disabled` rules automatically. Custom `Icon(...)` wrappers that give `color` a fixed non-null default (such as `#757575`, the legacy `$Icons.default_color` token) yield `< 3:1` contrast on dark surfaces when callers omit `color:` and fail to track theme or `.disabled` changes.
- **Fix**: Default wrapper `color` parameters to `Color? = null` (or pass an explicit semantic token `color:` / `color: null` at call sites).
- **Ratchet**: `implicit_icon_color` (`LintGroup::A11y`, default `warn`) is enabled as `"deny"` in all four official registries and flags any `Icon` component whose `color` parameter has a non-null default. Lowercase `icon(...)` primitives and `color: Color? = null` components are exempt.

### 1.2 `when color != null` inside `Icon` shadows caller `when` blocks
When styling an `Icon` via `@visual_from(&trigger, .checked)` + a `skin` (such as `ToggleButton`), pass `color: null` alongside `skin: MyIconSkin`. Passing a non-null `color:` (even a conditional expression) causes `Icon`'s internal `when color != null` rule to shadow caller state rules.

### 1.3 Base `.bg` transition + simultaneous conditional `color` change
A non-zero `@transition(prop: .bg, ...)` on a skin or node whose `when` branch flips both `bg` and `color` (such as `TabSkin` or `SegmentSkin` toggling to accent fill + `text.on_accent`) causes `color` to jump immediately while `bg` lags, dropping mid-frame contrast below `4.5:1`. Overriding `.bg` to `0ms` only inside the `when` branch still lags when leaving back to the base transition.
- **Fix**: Remove the base non-zero `.bg` transition or override it unconditionally to `0ms` on the composed node.
- **Ratchet**: `desynced_bg_color_transition` is enabled as `"deny"` in all four official registries.

### 1.4 Inline `color:` vs ancestor `.disabled`
Writing `color: $Tokens.text.primary` on a child `text` or `Icon` overrides an ancestor skin's `when .disabled { color: ... }`. When an outer control or ancestor (such as a disabled `FieldSet` or pooled row) can disable the subtree, propagate `.disabled` via `@visual_from(&parent, .disabled)` and check `.disabled` in the child skin/block instead of only reading a local `disabled: Bool` parameter.

### 1.5 `if let` is template-only; `%` needs explicit `Length` / `Ratio`
- `if let x = opt { ... }` is a template block, not a value expression (`E101`). Use ternary `opt != null ? ... : ...` or `??` inside value expressions.
- Percentage literals require an explicit `Length` or `Ratio` type context (`E214`). Bind `let full: Length = 100%` before multiplying by a `Number`.
- To clamp a vector to the unit disk, divide both components by `max(1.0, hypot(x, y))`. This preserves the direction and leaves vectors of length one or less unchanged.

---

## 2. Registry, Tooling & Compiler Pitfalls

### 2.1 `registries/recipes/hud` mirrors to `kits/fret-ui-assets/assets/fret-ui-hud`
Most registries mirror 1:1 by directory name (`fret-ui-app`, `fret-ui-studio`, `fret-ui-game`, `fret-ui-icons`, `stories` -> `fret-ui-stories`), **except** `registries/recipes/hud/...`, which mirrors to `kits/fret-ui-assets/assets/fret-ui-hud/...`. Always verify with `cargo test --manifest-path kits/Cargo.toml -p fret-ui-assets --test parity`.

### 2.2 `fret fmt` leaves `.fret-transaction.lock` in registry roots
Running `fret fmt` against files inside `registries/` creates a `.fret-transaction.lock` file in the registry root. Leaving it behind breaks `fret-ui-assets::parity::bundled_files_are_exact_copies`. Delete stray `.fret-transaction.lock` files under `registries/` before running parity or committing.

### 2.3 Adding a `PropSpec` to a built-in `ControlSpec` also requires `nodes.rs`
Adding a `PropSpec` in `crates/fret-base` alone is not enough for `.fret` authors to write that property on a built-in node (`E205 unknown built-in property`). Register the matching `(Controller::..., "prop_name")` entry in `crates/fret-compiler/src/typecheck/nodes.rs` as well.

### 2.4 `wraps headless::*` resolves custom host tags via `DeferredHost`
A component declaring `wraps headless::DevToolsPanel` (or `headless::GraphCanvas`, `headless::TimelineDopeSheet`, etc.) lets a bare `devtools_panel(...)` node compile as `TagResolution::DeferredHost` during standalone library compilation without requiring `CustomTagSpec` registration (`crates/fret-compiler/src/typecheck/body/node/tags.rs`). Adding a new `wraps headless::*` wrapper also requires updating the canonical inventory in `crates/fret-compiler/tests/registries/registry_*.rs` where checked.

### 2.5 `fret check` takes one manifest per invocation; `fret-cli` & `skins` locations
- `fret-cli` lives in the companion workspace (`--manifest-path kits/Cargo.toml -p fret-cli`). Pass a single manifest path per call: `fret check --deny-warnings --root registries registries/fret-ui-studio/fret.toml`.
- `fret-ui-assets`'s `skins` tests compile as `mod skins;` inside `--test registries` rather than a separate `--test skins` target.

### 2.6 Virtualized `DataTable` header contract
`kits/fret-table` registers virtual column headers via `item_key: column.id`, an outer `overflow: .clip` wrapper (`column_clip`), a sibling `key: "data_table_resize"` divider, and an out-of-flow height reservation when `rows == null`. Omitting any of these disables column resize, double-click auto-fit, drag-reorder, and horizontal header sync without a compile error.

### 2.7 Exact-key `extern` struct validation (`E410`) & flat DAG cap (`MAX_DAG_LEN = 256`)
- `DataStore::set` validates `UiValue::Object` keys against exported `.fret` `struct` declarations without auto-filling field defaults. Adding a defaulted field to an exported struct used in `extern` bindings (such as `App::TabItem` with `dirty`, `App::CommandItem` with `disabled_reason`, `InspectorRowStatus` with `animated_unkeyed`/`can_copy`, or `DataTableColumn`) requires updating every Rust fixture that constructs that `UiValue::Object`.
- `crates/fret-loader/src/expr_dag.rs` caps a single flat expression DAG at `MAX_DAG_LEN = 256`. Large inline `struct`/`List` literals (e.g. a `WorkbenchInspector` literal with ~7 `InspectorField` entries) expand every defaulted nested field into one DAG and fail ABI v1 bundle encoding (`E611`) even though `fret check` succeeds. Split large literals across smaller expressions or `extern` bindings.

### 2.8 `axis` on wrapped `scroll_view` nodes
`crates/fret-data/src/runtime/mount/style/props.rs` checks `NodeDefaults::scroll_container` / `scroll_view` (recorded from the primitive before `wraps headless::*` rewrites `node.tag`), so `axis` and `ensure_visible_key` work on wrapped `scroll_view` nodes (such as `DataTable` or `DataGrid`) while preserving the wrapper's layout `topology` (e.g. `Col` stacking stays `Col` on `axis: .both` instead of switching to `Grid`).

---

## 3. Runtime, Projection & Input Contracts

### 3.1 `PseudoState` is 15 bits (1 bit free in `u16`)
`crates/fret-data/src/runtime/mount/style/mod.rs` projects only the watched `data-*` attributes from `dirty.rs` (`watch_state_attrs`, 10 keys: `data-active`, `data-dragging`, `data-scrubbing`, `data-swiping`, `data-drop-target`, `data-invalid`, `data-disabled`, `data-state`, `data-autoplay`, `data-tree-focused`) into `pseudo_bits`.
- `data-swiping="true"` maps to bit 12 (`.dragging`), alongside `data-dragging` and `data-scrubbing`.
- `data-instant` (e.g. `"group"` emitted on sibling tooltip/menu/popover transitions) is consumed directly by `fret-core`'s `Timeline::tick` to snap finite forward non-exit animations to their settled frame without consuming a `PseudoState` bit.
- Other controller `data-*` attributes (`data-tone`, `data-urgent`, `data-depth`, `data-peek-offset`, `data-critical`, `data-offscreen`, `data-behind-camera`, `data-occluded`, `data-side`, `data-align`, etc.) are **not** observable in `@fret(1)` `when` predicates; do not write skins assuming CSS attribute selectors exist. Use typed component props, exported parts, or controller/core projection instead.

### 3.2 Mod access to the nine `$env` slots

Slots 2 (reduced motion), 3 (high contrast), 6 (reduced transparency) and 7 (`color_scheme: ColorScheme?`) are public. Slots 0 (HDR headroom) and 1 (SDR white scale) require `allow_mod_hdr_headroom`. Slots 4, 5 and 8 stay private, as does `$view`. Use `.light`, `.dark` or `null` for the scheme.

### 3.3 `edit.retire_pending_ime()` across focus loss / selection edits is intentional
In `crates/fret-core/src/text/edit.rs`, calling `set_text_selection_utf16` or losing focus retires a pending `ImePreedit("")` `AwaitCommit` (`RefIme::Superseded`, pinned by `crates/fret-core/tests/suite/text_history.rs`). This prevents stale commits from landing after an external selection/focus transition. Re-focusing or typing calls `resume_text_ime` automatically. Do not bypass `retire_pending_ime()` to "preserve" an orphaned preedit.

### 3.4 `GameHudMount` & authored `transform`
When a HUD recipe (such as `CompassBar`, `DamageNumberPool`, or `ThreatRing`) authors a `transform` for declarative/preview mode, `kits/fret-game`'s `GameHudMount::project_*` must cancel or overwrite the authored transform rather than composing on top of it, or elements double-translate/double-rotate when projected live.

### 3.5 Browser host clipboard, IME focus, and `UiCue`
- Route browser paste events through `native_clipboard_with_controls` (or `BrowserDom::native_clipboard_with_controls` on `wasm32`) so `BaseRuntime::apply_clipboard_paste` and `notify_text_edited` enforce filters such as numeric `PinInput` instead of mutating raw `EditBuffer` state.
- `ImeProxy::focus_on_pointer_down` walks ancestors via `UiTree::pointer_focus_target` so tapping `forward_focus` padding or icons inside an input focuses the hidden proxy without stealing focus on unrelated canvas clicks.
- Drain queued `UiCue` feedback via `fret_host::browser::drain_cues` to connect audio/haptic drivers.

### 3.6 `DevToolsSkin` row templates, `ColorPickerView` keys & `AssetPickerPopover` delegation
- `headless::Collapsible` and `Accordion` strip `PseudoState::READ_ONLY` in `disclosure.rs` (matching `layers/projection.rs`), so binding a read-only `open` prop no longer poisons descendant controls.
- `fret_devtools`'s `ElementRows::add_slot` mounts row templates via `CompiledModule::mount_row_template` (`is_row_pool_template`), so `export(package)` pool rows no longer need to be `export component` entries. However, the compiler only emits an `export(package)` component into `internal_row_entries` when referenced by a string literal in a `row_template` property/argument/parameter default (e.g. `devtools_panel(row_template: "DevToolsElementPoolRow", ...)`). Both `ElementRows::mount` and `DevTools::matches_skin` resolve bare row-template aliases via `MountedBundle::resolve_entry_template`. When embedding a `DevTools` panel inside a host `DockTabBar`, place `DockTabBar` as a sibling of the five panes rather than wrapping them inside `fill panels`, otherwise the `headless::Tabs` boundary intercepts `DevToolsParts` anatomy attachment.
- `ColorPickerController` writes 26 keys with `linear_rgba` for `color_picker` (`STUDIO_TAG`), but 22 keys with `base_rgba` for generic/custom skins. Gate projections into `studio-model` on `open == true` and `linear_rgba` (or `is_studio()`) to avoid `E410` mismatches.
- In `AssetPickerPopover`, without a compiler `is_writable` builtin, `delegate_open` defaults to `is_provided(open)` (true for both `open: expr` and `open <=> state`). Pass `delegate_open: false` to auto-toggle a writable `open`, and `delegate_dismiss: true` to veto Escape/outside-click dismissal.

### 3.7 Transient `Toggle` resets, bare `button` vs headless controls, and `TextEditConfig::preserves_session`
- A bare `button(...)` primitive does **not** attach `headless::Button` (`base_button`); interactive buttons that need Space/Enter activation and AccessKit state must wrap `headless::Button` or `headless::Toggle`.
- `ControlState::projected_state()` carries only `INVALID | READ_ONLY`—never `DISABLED`. Checking whether a control is disabled in `fret-base` must inspect `PseudoState::DISABLED` / `SemanticsFlags::DISABLED` along its `UiTree` ancestor chain (as `Toggle`'s `reset_on_disable: true` does when resetting local transient toggles on disable or unmount).
- Display-only `TextEditConfig` flags such as `reveal_masked` must be ignored by `TextEditConfig::preserves_session` in both `UiTree::set_text_input` and `fret-data`'s reload planner (`plan.rs`), otherwise toggling a sibling conditional branch in the same frame as `reveal_masked` retires the editor's occupant epoch and wipes the user's draft.

## Authoring checks for interactive components

Passing a constant to a state-backed `inout` port locks the value and triggers `W_READONLY_INOUT_BINDING`.

```fret
@fret(1)
component Disclosure(inout open: Bool = state(false)) {
    if open { text("Details") }
}
export component Demo() {
    Disclosure(open: true)
}
```

Omit `open` to use local state, or declare `state expanded: Bool = false` in `Demo` and pass `Disclosure(open <=> expanded)`. The official `fret-ui-app` component `Accordion` names its port `expanded`.

- An inactive `fill header when show` restores the nearest relay fallback or, if none exists, the slot declaration’s fallback. A populated relay fallback makes `has_slot(header)` true. An active empty fill suppresses fallback and makes it false. Put a required role on `slot viewport(wire: headless::ScrollArea::Viewport)` so a replacement inherits it.
- Use `@state_scope(panel)` with `scope::panel.hover` for an ancestor in the same portal. A peer watch needs a stable, guaranteed-once sibling in the same component. Test hover and selected independently on disabled controls.
- Use `1fr` for available space and `anchor: .fill` for overlay stretch. Use `pad` and logical `offset_inline` or `offset_block`. Physical `offset_x` and `offset_y` belong in shadow records. Test `line_height` in both absolute and font-relative units.
- `HostEnvironment::ignore_system_accessibility()` leaves locale and theme intact. Pin appearance separately and set `direction: .ltr` for a fixed-direction subtree. Muting the `a11y` or `rtl` lint group does not change host preferences.
