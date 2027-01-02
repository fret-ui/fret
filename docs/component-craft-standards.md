# Fret Component Craft, Defaults & Cross-Library Benchmark Standards

These standards cover official `@fret(1)` App, Studio, Game, and HUD components
and their headless controllers in `fret-base` and `fret-core`. Use the benchmarks
below to choose evidence for interaction, semantics, visuals, and runtime
behavior. [Language specification](fret-language-spec.md) | [Design system](design-system.md) | [shadcn/ui Visual Checklist](shadcn-visual-checklist.md) | [Studio Visual Checklist](studio-visual-checklist.md) | [Game & HUD Visual Checklist](game-hud-visual-checklist.md) | [Team contracts](team-contracts.md)

## 1. Four-Tier Industry Reference Benchmark Stack

| Responsibility | Fret ownership | Reference benchmarks | Evidence to compare |
| --- | --- | --- | --- |
| Headless interaction and semantics | `fret-base`, `fret-a11y` | Base UI, React Aria, WAI-ARIA APG | Keyboard contracts, roving focus, active descendants, focus trap and return, controlled receipts, dismissal, safe corridors, roles, and relations. |
| App defaults, visuals, and motion | `@fret_ui/app` | coss-ui, shadcn/ui, Linear, Raycast, Apple HIG, Microsoft Fluent 2 | Text selection, scroll chaining, disabled/loading/error states, density, press feedback, motion, and scrim continuity. |
| Studio workbenches | `@fret_ui/studio`, `fret-inspector` | Blender 4.x, Zed, Figma, Godot Editor | Dense inspector rows, scrub precision, range fill, multi-row selection, virtualized outliners, drop zones, and color picking. |
| Self-drawn engines and OS input | `fret-core`, `fret-host`, `fret-wgpu`, `fret-cpu` | Flutter, WinUI 3, LoopUI | Capture and window-blur recovery, drag slop, momentum handoff, scrollbar hover, IME placement, snapping, and scale changes. |

## 2. Default-Behavior Constitution

### Text Selection (`selectable`) & Safe Leaf Defaults

`text` and `rich_text` default to `selectable: false` for interactive chrome
(buttons, tabs, menu items, choice and field labels, toolbars, badges); opt in
explicitly via `selectable: true` on log bodies, validation details, read-only
paths, IDs, versions, hashes, Alert body copy, and code. Let diagnostic text
wrap when users need to read or copy it. Likewise, `icon` defaults to
`a11y: .decorative` when `a11y_label` is omitted, and `icon` / `image` without
pointer `on` handlers resolve `HitMode::Auto` to `.none` so decorative chrome
never steals clicks or focus from enclosing triggers.

### Motion Cadence & Presence

- Select motion strictly across Fret's three layout-safe tiers rather than
  attempting per-frame CSS-style width/height transitions:
  1. **Tier 1 — Paint & composite `@transition`** (`skin`, node, `@mod`): only
     the 16 non-layout channels (`opacity`, colors, `box_shadow`, `transform`
     components). Use for press/hover/focus feedback, checkmark/rating
     micro-motion (`100ms`–`120ms`), and `phase: .enter`/`.exit` presence
     (`Alert`/`Tag` fade-scale exit, `ActionBar` edge slide).
  2. **Tier 2 — Target-layout `@flip(duration: ..., mode: .redraw)`** (component
     nodes only; forbidden in `skin` and `@mod`): Taffy solves the target box
     once (supporting `.fit`, `1fr`, `%`, and `clamp(...)`) while paint-time
     projection interpolates bounds and translates children without stretching
     or per-frame reflow. Prefer for active indicators (`Tabs`,
     `SegmentedControl`, `DockTabBar`), reordered items, and self-contained box
     size shifts.
  3. **Tier 3 — Natural-extent clip-reveal** (`UiTree::set_reveal_start_extent`
     / `reveal_natural_extent` spring owned by headless controllers): use when
     collapsing/expanding regions must push siblings continuously without
     mid-flight text re-wrapping (`Accordion`, `Collapsible`, `AppSidebar` /
     `SplitPane`, `Sidebar`, `InspectorSection`). Always snap at `0ms` under
     `$env.prefers_reduced_motion` and high contrast, and keep an explicit `0ms`
     opt-out for dense Studio workbenches.
- Give `.pressed` immediate feedback on buttons, menu items, toggles, and tabs.
  Override any animated property that changes in the press state with a
  property-specific `@transition(prop: .bg, duration: 0ms, curve: .linear)` or
  its corresponding property. Use `80ms`–`120ms` ease-out for hover, border,
  thumb, and focus micro-transitions.
- Use `phase: .enter` and `phase: .exit` for anchored popups, with `100ms`–`150ms`
  opacity and a slight scale or `4dp`–`8dp` offset. Replay the first open and a
  reopen during exit. Keep exit tracks paint, transform, or composite only.
- Slide a `Sheet` or `Drawer` from its actual edge. Use `200ms`–`260ms` ease-out
  on entry and `160ms`–`200ms` ease-in on exit. Coordinate scrim opacity and blur
  across nested modals to preserve a continuous backdrop.
- Snap spatial movement and long ramps with `$env.prefers_reduced_motion`.
  Reserve `reduced_motion: .keep` for first-party gameplay readouts. Clear
  backdrop blur when high contrast or the host's reduced-transparency
  preference calls for it. Check `WakeDemand::Parked` after the surface settles.
- Calibrate tactile motion physics across three semantic tiers rather than ad-hoc
  curves: `snappy` (`response ~0.22–0.26s, damping 1.0`, zero overshoot) for
  desktop controls, menus, popovers, switches, and tabs; `smooth`
  (`response ~0.34–0.40s, damping 1.0` / Apple Sheet deceleration
  `cubic_bezier(0.32, 0.72, 0, 1)`) for drawers, sheets, accordions, and FLIP
  reflow; and `bouncy` (`response ~0.35s, damping 0.78–0.85`) reserved strictly
  for `@fret_ui/game` 120 Hz HUD or expressive feedback (never dense
  `@fret_ui/studio` workbenches).
- Verify every physically animated or interruptible control against four
  objective kinematics gates plus a 6-frame RTX 4090 filmstrip (`0ms`, `32ms`,
  `64ms`, `128ms`, mid-flight reversal/interrupt, and settled): (1) first-frame
  response with zero dead-frame lag; (2) $C^1$ position and velocity continuity
  on mid-flight catch or reversal; (3) frame-rate invariance across 60 Hz
  (`16ms`) and 120 Hz (`8ms`); and (4) `WakeDemand::Parked` with `0 B`
  steady-state allocations once settled.
- Use `when .high_contrast` and `when .reduced_motion` in static skins to
  select paint and motion treatments from the presenting surface's preferences.
  Contrast treatments can use dedicated tokens under the active `@theme`.

### Menus, Submenus & Overlays

- A sibling item entered outside the active safe corridor closes an open child
  submenu, including when the submenu held keyboard focus. Hover preserves
  checked state on action, checkbox, radio, and disabled items.
- Pressing an open popup's trigger requests close. Clicking the editor in an
  open `Combobox`, `Autocomplete`, or `CommandPalette` keeps typing focus and
  leaves selection unchanged.
- Pair `@portal(to: &host)` with `@anchor_to(&trigger, placement: .bottom_start,
  collision: .flip_shift)` for anchored overlays. Give the popup or its inner
  `scroll_view` a bounded height. A cap such as `h: clamp(0dp, .fit, 320dp)`
  lets short lists hug content. Check the last enabled item on long lists under
  keyboard and wheel input, including when viewport space tightens.
- Modals trap focus and restore it to the opener after close. Nonmodal popups
  follow their outside-press and Escape stacking policy. Check touch and
  trackpad momentum at dismissal.

### Selection, Forms & Collections

- Editable Combobox keeps focus in the input and projects the active option
  through `aria-activedescendant`. Test typing, Backspace, Up, and Down while open.
- Preserve typed `RowKey` values (`String`, `Int`, `u64`) across eager loops,
  reorder, virtualization, and receipts. Use stable `key` expressions for eager
  loops and adapter-supplied keys for `@virtual`.
- Cover `Shift+Arrow` ranges, platform-primary toggle, and `Home`/`End` in lists
  and trees. Single-line form submit ignores lock-key modifiers. Inline editors
  can use `overscroll: .propagate` when their scroll should chain to the page.
  At zero overflow, wheel and keyboard scrolling reach the next eligible target
  even when the viewport uses `.contain`.
- Required controlled inputs declare `inout x: T` and bind with `<=>`. Forward
  optional zero-slot channels with `inout? x: T` (`= expr` emits `E414`) and
  `<=>?`, preserving `using` commit policies; declare explicit local
  uncontrolled backing slots with `inout x: T = state(expr)` (bare `inout x: T =
  expr` emits `E414`). Test receipt acceptance, veto, and delayed acknowledgment.
- Bind `PasswordInput` and `SecretPinInput` through `inout value: String`. Use
  `secret: true` on the actual editor, track edits with an opaque revision and
  verify redacted accessibility and Inspector output even during reveal.
  [Sensitive editor rules](fret-language-spec.md#33-sensitive-editors-and-mod-isolation)

### Studio Workbench Ergonomics

- `ScrubNumber` distinguishes click-to-edit from drag-to-scrub with pointer slop.
  Use `Shift` for fine steps, `Alt` for coarse steps, and `Ctrl` for snap across
  drag, wheel, and keyboard. Restore the baseline on Escape or capture loss.
- Give `SplitPanel` the cursor for its resize axis and a double-click reset. Use
  bounded `split_scope` with `.split_lead` for aligned inspector labels. Publish
  numeric range and adjustment actions on the actual focus owner.
- Persistent, paused, and idle widgets park wake demand once pending work settles.

### Visual Geometry, Concentric Radii, Rendering Parity & Focus-Ring Integrity

- **Corners, `@item_group`, and clipping.** Prefer paint-domain `radius:
  .concentric` / `.parent_radius` (resolved in a `16 B` preorder paint stack
  using `max(0, parent_corner - min(border_h + pad_h, border_v + pad_v))` per
  corner, with optional per-corner overrides like `radius_start: 4dp` and
  automatic `corner_smoothing` inheritance unless explicitly overridden) and
  logical edge-pair radii (`radius_start`, `radius_end`, `radius_top`,
  `radius_bottom`) instead of hand-subtracting nested corner radii. Use pure
  `@item_group` on joined strips (`ButtonGroup`, `ToggleGroup`) to drive
  structural `.first_item` and `.last_item` corners with zero implicit negative
  margins or z-index mutations. When a theme sets base corner radius to `0`
  (sharp Studio or sci-fi HUD profiles), pill and full-round tokens must degrade
  cleanly to `0` (`radius_full = 0` when base `radius == 0`) instead of
  surviving as hardcoded `999dp`/`9999dp` literals. Check flush children at
  rounded corners. A popup search header flush with the outer contour uses a
  bottom divider and shares the panel's exposed corners.
- **Loading focus & native text decoration.** Loading buttons (`Button(loading:
  true)` / `HoldButton(loading: true)`) retain keyboard focus via
  `focus_when_disabled = true` (when not authored `disabled`) while suppressing
  activation so screen readers can announce `busy` + `aria-disabled` without
  dropping focus. Link-style triggers use native `text_decoration: .underline`
  and `text_underline_offset` (inherited from container skins to child text
  leaves) instead of bottom-border hacks.
- **Desktop-first conventions.** Buttons, tabs, checkboxes, and dense workbench
  controls use the `default` arrow cursor; reserve the `pointer` hand cursor
  for navigation links. Never hide critical actions behind hover-only
  affordances, avoid nested card-inside-card chrome, and reserve semantic
  status hues (success, warning, destructive) strictly for status meaning rather
  than decorative fills.
- **App focus.** Give `.focus_visible` a crisp edge and outward halo. Clear the
  resting shadow when it obscures the focus stroke. On solid and destructive
  fills, check a 2-physical-pixel outline with a 2-pixel offset against both the
  fill and surrounding surface. Keep a distinct invalid cue and a solid
  high-contrast outline. Target at least 3:1 for relevant non-text boundaries
  and state indicators.
- **Studio focus.** Use a physically snapped hard inset focus cue in dense rows.
  Paint a canvas focus indicator after the canvas in a `stack`. Check the stroke
  under scale changes, rounded ancestor clips, viewport bounds, and isolated
  layers. Outward focus rings bypass ordinary ancestor rounded clips, while
  borders and inset shadows follow the rounded padding box.
- **State preservation & controller wire separation.** Reuse pure-static `skin`
  with CVA `match` and `else when` ladders over the fixed 3-tier Layer 3 cascade
  (Tier 3.1 regular/interactive states auto-gated with `auto_disabled_gate`
  decoupled from structural `.rtl`/`.first_item`/`.last_item` rules, Tier 3.2
  explicit `.disabled` including `when .disabled && .focus_visible` for
  focusable `aria-disabled` controls, and Tier 3.3 `.high_contrast`/`.reduced_motion`).
  Keep `.selected`, `.active`, `.hover`, `.pressed`, and `.focus_visible`
  distinguishable in every theme. Bind structural headless roles exclusively via
  `@wire(headless::<Controller>::<Role>)` / `wraps headless::<Controller>::<Role>`
  across all 50 canonical controllers, and reserve `as export part name: Skin<...>`
  strictly for deliberate visual skinning and Mod customization points. Read
  enclosing states explicitly with intra-component `&handle.<state>` or
  same-tree `state_scope` (`scope::<name>.<state>`, rejected across `@portal`
  with `E310`), and rely on rendered-host slot typography inheritance plus
  `.inherit`/`.transparent` for inverted surfaces such as `Tooltip`.
- **Text and icons.** Set the inherited font with `rem` tokens and
  `line_height: 1.4x` or another `RatioScale`. Give rows elastic height such as
  `h: clamp(24dp, .fit, 64dp)`. Check full glyph coverage at 2× text scale and
  mixed Latin/CJK baselines. Preserve accessible shortcut text. Use the
  `@fret_ui/icons` `Icon` contract for the matching path, stroke, and view box.
  Paint single-edge dividers using the shared physical-pixel snapping rule.
- **Direction and semantics.** Use `pad_start`/`pad_end` and `text_align: .start`.
  Set `direction: .ltr` on physical-order islands such as coordinates, code,
  timestamps, and gamepad clusters. Mirror directional icons once. Give
  icon-only actions an `a11y_label`. Put `a11y: .decorative` on painted chrome
  outside focus and semantics. Use a typed `export enum` for semantic variants
  such as `MenuItem.kind` or `Button.variant`.

CPU and GPU share glyph coverage and snapping rules. Current regression
coverage includes small-text auto-hinting with preserved linear metrics,
`GlyphInstance` coverage calibration, and exact texel fetch for snapped
monochrome runs. The renderer uses linear sampling for transformed or zoomed
text. Inspect actual paint alongside roles, actions, and focus. [Render contract](contracts.md#contract-1-drawlist--hostless-wgpu-rendering-fret-render--fret-wgpu)

### 5-Level Extension Seam Escalation Ladder

Choose the lowest level that expresses the variation. Move up when the caller
needs a different kind of control over the component. Keep keyboard behavior,
focus ownership, and semantics with the headless controller at every level.

| Level | Use it when | Fret contract and benchmark |
| --- | --- | --- |
| **L1 Tokens** | The same parts need a different palette, density, or motion cadence. | Override typed tokens in a lexical `@theme`. Check theme and density switching across the subtree, including slots and portals. |
| **L2 Part skins and WGSL `material`** | Existing parts need different paint or a host-defined visual effect. | Style `as export part` through its bounded `Skin<...>` capabilities. Keep `when` predicates node-local. Register stylized shader effects through the host's material seam. Compare Base UI and Radix state styling on named parts. |
| **L3 Optional named slots** | The caller needs to insert or replace content at a specific composition point. | Declare `slot ...?` and a default where appropriate. Test both the default and a caller fill, including focus and semantic ownership. Compare React Aria slots and Radix composition. |
| **L4 Headless transient projections** | A paint effect needs live state already owned by a controller or layout scope. | Publish read-only values such as `ResourceBar`'s `hit_flash` and `last_damage_span`, or read scroll state within `@scroll_scope`. Let the host supply time and motion preferences. Verify no steady-state allocations and park finite tracks after settle. Compare Floating UI's resolved geometry outputs. |
| **L5 Headless controller with a custom shell or `RenderSlot`** | The caller needs a different tree structure, renderer, or domain view. | Reuse the controller's parts and ports in a custom shell. Use `RenderSlot` for host-owned drawing and retain the surface's clipping, input routing, and semantics. Compare Rerun's view composition and Unreal Slate's widget composition. |

For a resource bar, use theme tokens for colors, a part skin or material for
fill paint, `track_overlay` to add content, and the damage projection to time a
hit effect. Use a custom shell when the host changes how the bar is composed.
[Controller and render contracts](contracts.md#hostless-seams-retained-mounts-and-virtualization)

## 3. Per-Component 3-Way Adversarial Cross-Audit Protocol

1. **Headless behavior and semantics.** Exercise the keyboard matrix, focus
   ownership, dismissal, role and relation projection, and controlled and
   uncontrolled receipts in `fret-base` and `fret-a11y`.
2. **Skin, layout, and motion.** Check defaults, hit targets, bounded single-slot
   sizing, `when` precedence, enter/exit/reopen, and live preferences. Inspect
   rendered PNGs for resting, open, focused, and hovered states in light, dark,
   high contrast, and RTL, plus 2× text scale.
3. **Engine and interruption.** Exercise pointer capture, window blur, seat
   retirement, competing gestures, scrolling, clipping, slot recycling, and
   wake quiescence. Include rapid or interrupted transitions.
4. **Closure.** Verify each finding against live source. Fix confirmed P0, P1,
   and focused P2 issues, then replay failing-before and passing-after cases.
   Mirror official registry edits into `kits/fret-ui-assets/assets/` and verify
   parity, affected GPU goldens, and accessibility updates. Record systemic
   checks in Section 5 and the audited component below. [Testing](testing.md)
5. **Re-audit.** Recheck the component after cross-cutting controller, layout,
   or paint changes. Include state precedence and behavior that crosses layers.

## 4. Official Component Craft Sign-Off Tracker

These records cover the component audits completed under Plan 14a hardening.
The commits and diagnostic IDs identify the checks used during those audits.
[Plan index](plans/README.md)

| Order | Component Group | Primary Skin(s) & Controller(s) | Status | Key Known Focus Areas |
| --- | --- | --- | --- | --- |
| **01** | `Menu`, `Submenu`, `ContextMenu`, `MenuBar` | `app/menu.fret`, `studio/context_menu.fret`, `base/controls/menus.rs` | **Done (Pass-2 Re-Audited & Merged)** | Pass-1 (`8e72066`) closed 4 P0s (`M-A-01..04`) + 14 P1s + Gallery `SYS-01`; Pass-2 regressions (`M2-A-01`, `M2-C-02`, `M2-B-01..05`, `M2-A-02`) closed across Waves 2B (`bff9292`), 2.5 (`4b29269`), 3 (`2b6cc47`), and Wave 6 (`4d0f6d1` / `916449d`) |
| **02** | `Sheet`, `Drawer` | `app/edge_overlays.fret`, `base/controls/layers.rs`, `core/paint.rs` | **Done (Pass-2 Re-Audited & Merged)** | Closed in Wave 3 (`2b6cc47`) & Wave 6 Pass-2 (`4d0f6d1`): 4-edge slide motion, edge-based sizing, swipe-linked `scrim_opacity`, single Tab stop (`W107`), nested touch scroll vs swipe arbitration, stale `DismissAttempt` guard, local modal AccessKit scope, read-only modal exit, exposed-corner radius & RTL logical `start`/`end` |
| **03** | `Dialog`, `AlertDialog` | `app/dialog.fret`, `app/confirm_dialog.fret`, `base/controls/layers.rs` | **Done (Pass-2 & Confirmation Verified)** | Closed in Wave 3 (`2b6cc47`), Wave 6 (`4d0f6d1` / `916449d`), and Confirmation Closure (`033b912`): scrollable tall body keeping footer visible, `alert_dialog` policy parity, `autofocus` override, custom trigger popup semantics, delegated dismiss consistency (`W108`), `150-200ms ease-out` enter, nested modal scrim continuity (`SYS-02`), single-event routing for the authored close button and custom footer dismissal with one-way `open`, & diagnostic `selectable: true` |
| **04** | `Popover`, `HoverCard` | `app/popover.fret`, `app/tooltip.fret`, `base/controls/layers.rs` | **Done (Pass-2 Re-Audited & Merged)** | Closed in Wave 3 (`2b6cc47`) & Wave 6 Pass-2 (`4d0f6d1`): keyboard reachability + Shift+Tab return, non-modal outside click/touch passthrough, viewport-constrained scrollable Popover, reverse-side HoverCard corridor, single Tab stop (`W107`), `SYS-03` child Popover Tab escape inside parent Modal, unified anchor clip visibility & stationary-scroll hover |
| **05** | `Tooltip`, `Toast` | `app/tooltip.fret`, `app/toast.fret`, `base/controls/toasts.rs` | **Done (Pass-2 Re-Audited & Merged)** | Closed in Wave 3 (`2b6cc47`) & Wave 6 (`4d0f6d1` / `916449d`): **P0** `T-C-01` persistent/paused `Toast` idle redraw leak, direct `set_focus` Toast resume, swipe capture protection, interactive Tooltip touch/pointer keep-alive, stale hover after stationary-cursor scroll, `FocusCause::Restored` suppression, 4px card gap pause, enter motion, diagnostic `selectable: true`, `Above`/`Left` corridor fix, per-item tone projection |
| **06** | `Combobox`, `Autocomplete` | `app/combobox.fret`, `base/controls/collection.rs` | **Done (Pass-2 Re-Audited & Merged)** | Closed in Wave 2 (`bff9292`), Wave 4+5 (`e6d669d`), and Wave 6 (`4d0f6d1` / `916449d`): **P0** clipped search focus ring & fixed popup height (`W105`), ArrowDown focus on the input part, typed `RowKey`, controlled `open` & veto, `Autocomplete` free text, `KeepPrior` passive regions, `4px` gap, distinct active/selected/hover/press (`W101`), concentric `radius.xs`, `Field` focus-owner validation, unified HC predicate, IME cross-frame guard, post-layout reveal (live-disabled Shift range unified in `14a-core`) |
| **07** | `Select` | `app/select.fret`, `base/controls/collection.rs` | **Done (Pass-2 Re-Audited & Merged)** | Closed in Wave 2 (`bff9292`) & Wave 4+5 (`e6d669d`): typed `RowKey`, controlled `open` & veto, `Field` focus-owner semantics + AccessKit value, redundant re-select suppression, dedicated checkmark column, real drag slop before release commit, post-layout reveal, `coss-ui` outer 3px focus ring clearing `shadow.control` `W106` offset leak, closed typeahead & `PageUp`/`PageDown` |
| **08** | `CommandPalette` | `app/command_palette.fret`, `studio/command_palette.fret`, `base/controls/collection.rs` | **Done (Pass-2 Re-Audited & Merged)** | Closed in Wave 2 (`bff9292`), Wave 2.5 (`4b29269`), Wave 3 (`2b6cc47`), and Wave 6 (`4d0f6d1` / `916449d`): typed `RowKey`, controlled `open` veto, fit-to-content App popup (`W105`), viewport bounds for top-anchored panels, 50-200 command wheel scrolling over reused slots, `Home`/`End` caret preservation + `PageUp`/`PageDown`, `KeepPrior` passive regions, distinct active, hover, and disabled states, live modal blur/scrim sync, narrow-width responsive shortcut hiding, `SYS-04` host momentum handoff |
| **09** | `Tabs`, `Accordion`, `Collapsible` | `app/tabs.fret`, `app/accordion.fret`, `base/controls/{tabs,disclosure}.rs` | **Done (Pass-2 Re-Audited & Merged)** | Closed in Wave 4+5 (`e6d669d`) & Wave 6 (`4d0f6d1` / `916449d`): nested `Tabs` inside collapsed `Accordion`, middle-click close `HitFilter`/slop, narrow `TabList` scroll, typed `RowKey`, static `TabPanel` Tab stop, Shift+Tab re-entry, pending auto-activation receipt, `TabItem.closable`, `Cmd/Ctrl+W` keymap/chord yield, concentric `radius.xs` & HC states |
| **10** | `TextField`, `TextArea`, `PasswordInput`, `Field` | `app/{field,text_area,password_input,search_input}.fret`, `base/controls/form.rs`, `core/text/` | **Done (Pass-2 & Confirmation Verified)** | Closed in Wave 4+5 (`e6d669d`), Wave 6 (`4d0f6d1` / `916449d`), and Confirmation Closure (`033b912`): **P0** `TF-C-01` external value replacement + same-bytes Undo UTF-8 panic, AccessKit `SetValue` Field sync, dynamic bare-editor `disabled` Field refresh + single-pass nested discovery + `state_parent` portal eligibility, password redaction preserving `required`/`error_message`, `TextArea` Primary+Enter submit (`W115`), editor contrast tokens & dark read-only selection (`6.14:1`), wrapping selectable field feedback (`W118`), focused-invalid halo, Linux middle-click paste dirty tracking, drag-select auto-scroll |
| **11** | `Slider`, `NumberInput`, `Switch`, `Checkbox`, `RadioGroup`, `Button` | `app/{slider,stepper,switch,checkbox,radio_group,segmented_control,button,toggle}.fret`, `studio/{icon_button,toggle_button}.fret`, `base/controls/{range,choices,toggle}.rs` | **Done (Pass-2 Re-Audited & Merged)** | Closed in Wave 4+5 (`e6d669d`) & Wave 6 (`4d0f6d1` / `916449d`): **P0** `VC-C-01` hidden `Spinner` frame leak, AccessKit `Increment`/`Decrement`/`SetValue` same-text draft commit, `Field` focus-owner & `RadioGroup` error jump, typed `RowKey`, read-only `CheckboxGroup`, `Button` `loading`/`aria_disabled`, Space press/release split, Slider track `>= 3.0:1` across all 4 surfaces & RangeSlider thumb-center alignment, Studio checkbox geometry & focus, `SegmentedControl`/`Toggle` focus/checked cues, touch/wheel isolation, `U2` unified App focus ring |
| **12** | `ScrollArea`, `DataTable`, `DataGrid`, `TreeOutliner` | `app/{scroll_area,data_table,data_grid}.fret`, `studio/{tree_outliner,outliner_row,workbench_outliner}.fret`, `base/controls/tree_view.rs`, `kits/fret-{table,grid}` | **Done (Pass-2 & Confirmation Verified)** | Closed in Wave 6 (`4d0f6d1` / `916449d`) and Confirmation Closure (`033b912`): Tree `Shift+Arrow` & symmetric `RowKey` round-trip, DataGrid keyboard and active-cell behavior and drop-target feedback (`W112`), passive virtual scroll focus recovery, Editor `AssetGrid` ordinary-click replace & offscreen Space preservation, DataTable sort header forwarding & column alignment, ScrollArea Tab stop / HC thumb `>= 3:1` / hover keep-alive / RTL logical-end track, trackpad scroll propagation, TreeOutliner failed-capacity stop |
| **13** | `Studio Inspector`, `ScrubNumber`, `ColorPicker`, `SplitPanel`, `DockTabBar` | `studio/{workbench_inspector,inspector_section,property_row,scrub_number,vec3_row,color_picker_popover,workbench_color_picker,asset_picker_popover,split_panel,dock_tab_bar,log_console,devtools}.fret`, `crates/fret-inspector`, `kits/fret-dockspace` | **Done (Plan 25 Wave C5/C6 Re-Audited & Merged)** | Closed in Plan 14a (`4b29269`, `4d0f6d1`) and Plan 25 Waves C5 (`74568f2262`) & C6 (`3213a579b5`): Modern Precision Workbench calibration, `ScrubNumber` soft-range fill z-order & >= 3:1 bar contrast, `InspectorCheckbox` `on_accent` contrast, `OutlinerRow` disclosure `headless::Button` + inline editor focus protection, `ColorPickerPopover` OKHSL/HSV & alpha checkerboard, `Vec2/3/4Row` per-channel soft bounds & caption ink (`>= 4.5:1`), `touch` >= 44dp density, `NodeGraph` WCAG 2.1.2 Tab escape + marquee/pan/zoom, `Dockspace` press-release close + splitter reset + overflow popup nav, `TimelineEditor` multi-seat delete + interactive track controls + shared split ruler, `DataTable` grid keyboard + `aria-sort`, `AssetGrid` desktop replace-on-click + empty state, and all 15 compiler craft lints set to `"deny"` in `@fret_ui/studio` |
| **14** | `Core UI Infra`, `Carousel`, `App Overlays`, `Display & Navigation` | `crates/fret-{core,base,compiler}`, `app/{carousel,toast,popover,confirm_dialog,select,command_palette,menu,sheet,progress,meter,breadcrumb,pagination,avatar,card,alert,empty_state}.fret` | **Done (Plan 25 Wave C1/C2 Audited & Merged)** | Closed in Plan 25 Waves C1 (`761df0585d`) & C2 (`34d3d3c92b`): Floating UI cross-axis flip, `Stage::ALONG_EDGE` default shift, `arrow` clamping, `SafeCorridor` apex/sub-corridor buffer, non-modal outside secondary-click switch, controller `LiveRegion::Off`, RTL/sticky `reveal_rect_aligned`, deep `Carousel` state machine (`Idle`/`Focused`/`Dragging`/`Settling`/`Autoplay`, swipe slop, `slides_per_move`, pause countdown), 6-corner LTR/RTL Floating `Toast`, 320dp × 2× scrollable `Popover`/`ConfirmDialog`, `>= 3:1` progress/meter tracks, paintable optional parts, and 8 new compiler craft lint ratchets |
| **15** | `DateTime Suite` (`Calendar`, `DateField`, `DatePicker`, `DateTimePicker`, `TimePicker`) | `kits/fret-datetime`, `app/{calendar,date_field,date_picker,date_time_picker,time_picker}.fret` | **Done (Plan 25 Wave C3 Audited & Merged)** | Closed in Plan 25 Wave C3 (`761df0585d`): real `UiTree` focus sync on segment nav & digit auto-advance, `min_date`/`max_date` clamping across pages/scans, range endpoint vs interior distinction, RTL segment/arrow alignment, localized meridiem + Backspace/Delete + deferred range validation, `DatePicker` dialog focus transfer/restore, `TimeSlotList` skinning, and `Calendar` drilldown `Escape` + `columnheader` semantics |
| **16** | `Specialized Forms` (`PinInput`, `SecretPinInput`, `TagInput`, `SearchInput`, `FileDropzone`, `Form`, `Fieldset`, `InputGroup`) | `crates/fret-{core,base,data,a11y,driver,host}`, `app/{pin_input,combobox,search_input,file_dropzone,form,field}.fret` | **Done (Plan 25 Wave C4 Audited & Merged)** | Closed in Plan 25 Wave C4 (`60ca608fe3`): `PinInput`/`SecretPinInput` dedicated `part caret` (centered caret on empty active slot only, zero caret collision on filled active slots, zero caret parts & identical 4×4px mask bullet without double-masking on `SecretPinInput`, symmetric concentric focus halo, full-width OTP normalization, pending-IME & real-Driver undo-preserving full-OTP paste, non-primary seat paste, scrolled slot hit-mapping), `TagInput` mutually exclusive editor/chip/popup navigation + hidden inline caret while chip highlighted + RTL chip nav + `Field`-integrated `Form` validation, `SearchInput` `SearchBox` role + deliverable-submit check + HC/coarse clear button, `FileDropzone` pure host-injected metadata + `max_file_size` + side-effect-free hover probe, `Form` declarative `reset` & non-empty `label` fallback, `InputGroup` child state observation, and all 15 compiler craft lints set to `"deny"` in `@fret_ui/app` |
| **17** | `Game UI & HUD Suite` (`WorldMarkerPool`, `SlotTransfer`, `TransitionCurtain`, `RadialWheel`, `InventoryGrid`, `HoldAction`, `Scoreboard`, `PromptLegend`, `NameplatePool`, `CastBar`) | `kits/fret-game`, `crates/fret-base`, `game/*.fret`, `recipes/hud/*.fret` | **Done (Plan 25 Wave C7 Audited & Merged)** | Closed in Plan 25 Wave C7 (`8fb2dcb1c4`): `WorldMarkerPool` 4-edge arrows + unified dp/px coordinates + unrotated labels + live LTR/RTL toggle, `SlotTransfer` ARIA `grid`/`row`/`gridcell` + 2D Up/Down + pointer slop + strict drop rejection, `TransitionCurtain` active modal blocking through 180ms fade-out, `RadialMenu` `cancel` port + 16/24-item TV 1.5×/2× scaling, `InventoryGrid` seat isolation + gamepad + wall-kick, `HoldAction` live progress & confirmed-label snapshot, `Scoreboard` 320dp × 2× dual-row, `PromptLegend` `.Touch` 6-family parity, and all 15 compiler craft lints set to `"deny"` in both `@fret_ui/game` and `@fret_ui/hud` |

## 5. Dogfooding-Driven DSL Lint & Preview Oracle Candidate Ledger

For each component, record the five-layer wiring ledger before editing. Trace host data → controller → topology, skin and brand → layout, paint, clip and stacking order → host wake and frame cost. Keep live and test caches identical. Capture rest, hover, press and focus at both endpoints with independent accent overlays.

- **Geometry oracle.** Compare short underlines to shaped labels, contain endpoint markers in their clips, and verify scrub fills precede editor ink. Reject full-width label borders and vertical bars through digits.
- **Stateful oracle.** Probe optional-part removal, 60 parked frames with zero store revision delta after motion, ten rapid toggles with mid-gesture Escape and blur followed by reopening, and brand hue fidelity alongside contrast. Measure editor writes on moves and defer telemetry during paint-only motion.

- **First paint and hosted tables**. Test checked controls at zero elapsed time with motion enabled. Compare the exposed track and thumb pixels as well as the projected state. A settled frame or reduced motion can hide a transition from the unchecked fill. Compare header and cell content origins in both authored and pooled rows. Hover the real resize target and measure its painted child separately from the transparent hit area. The App craft oracle and Gallery capture tests cover these cases.

Record the smallest reproduction with its source, viewport, scale, theme,
input trace, expected result, and suggested correction. The compiler rules
below run through the fused post-LUT `hir_lint` engine (`crates/fret-compiler/src/hir_lint/`,
reporting explicit `ProofStatus::Unknown` outcomes alongside configurable
diagnostics) and manifest `[lints]`, paired with mounted `fret preview --check`
and GPU craft oracles. [Component craft skill](../.agents/skills/fret-component-craft/SKILL.md) | [Arena-IR ADR](adr/0028-arena-ir-compiler-and-query-engine.md) | [DSL & wire ADR](adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md)

### Studio viewport and timeline coverage

- Tab into both the default scroll viewport and a replacement with a focusable child. Inspect the viewport outline with the child focused alone and with another keyboard seat still on the viewport. A descendant focus projection cannot identify the seat that owns direct focus. The scroll feedback oracle checks the rendered edge as well as the focus targets.
- At 672 × 560 and 2× text, hit-test all three scene tools, the scene and the workspace Timeline tab. Measure the visible track row against every clipping ancestor. At 240, 260 and 300 dp, reserve canvas space beside the track header and verify that the ruler and sheet share an origin. Check coarse-pointer track actions before any hover in both Standard and Compact density.

### Selection and close target preview coverage

- Implemented in `tabs_render_exactly_one_selection_treatment`. At 300 dp and 1×, mount a selected, dirty, closable App tab in each default palette. A segmented pill with a painted underline fails the check. Keep the controller part mounted with zero opacity in segmented mode. Underline mode requires a transparent strip and tab with a 2 dp marker.
- Implemented in `native_tab_focus_tracks_all_four_edges_at_accessible_sizes`. At 440 × 180, probe the close target above and below the icon. Reserve 18 dp for a fine pointer and 28 dp for touch. Expand the hit area to 24 or 44 dp and keep the focus outline visible on every edge.
- Candidate for `fret preview --check`. Composite translucent resting edges over the actual clipped surface in linear light. Check the stronger focus edge and high contrast theme separately. Reproduce with an Outline button on a raised App surface and a Studio number input on a panel.

### HUD slot and transfer preview coverage

- Put a display component exporting its own `trigger` inside an `ItemSlotRoot`. Click the art and the surrounding padding, then use Enter, Space, gamepad confirm and semantic activation. Each input must reach the same button once. Verify both transfer directions against a sealed cell and check the next valid swap.
- Reverse a keyed aura exit before the fade ends. Check both countdown glyphs against the settled frame and reject writes through superseded bindings. Sample the separator on both sides of a critical health trail in high contrast.

- In the combat story at 912 × 860, pick the blade, rotate, preview row 2 columns 2 and 1, rotate again, then confirm. Both targets must expose rejection, and focus must return to the source without a transaction. Carry the target key with the host verdict so consecutive true values remain distinguishable.
- In a desktop Hotbar at 1×, combine a queued action at 40% blocking cooldown with one charge of three and 50% recharge. Check both visible fill rectangles for overlap. Repeat with a custom face and verify the same disabled button owns semantics and input.
- Mount and reload the original host slot objects before accepting new defaulted record fields. The compiler expands defaults at authored literals. Extern objects must still satisfy the complete host record schema. Put optional visual state in companion inputs.

### Toolbar preview coverage

The Studio ToolStrip matrix exercises a 460 px RTL surface, 2× text and a
128 px vertical strip in the dark theme. Check that repeated boundaries occupy
one gap, the first tool has no divider and shortcut text stays LTR. At 2×,
keep the label and show the shortcut in the wrapping tooltip. After enabling a
wrapped button, ArrowRight must reach it and Escape must dismiss the hint while
preserving focus. See the [GPU matrix](../kits/fret-ui-assets/tests/gpu_goldens.rs)
and [interaction cases](../kits/fret-ui-assets/tests/registries/component_behavior/studio.rs).

### v1 compiler and loader checks

| Check | Trigger and evidence | Authoring correction |
| --- | --- | --- |
| `empty_stretch_in_fit`, `truncate_with_inline_margin` | In-flow stretch collapses inside `.fit` or an unstretched implicit `.auto` spacer row. A conditional parent can choose `.fit`, and a sibling supplies a definite basis only if every size branch provides one. Inline margin can crowd truncated text next to adjacent actions. | Give stretch and toolbar rows a proven size basis (`w: .fill` or definite skin width). Use `1fr` on flexible text in a bounded row and leave fixed chrome intrinsic or explicitly sized. |
| `unbounded_fr_in_intrinsic_flex`, `unclipped_fr_text_overflow` | A `Fr`/`.fill` child on an intrinsic flex main axis (`.fit` or unstretched `.auto` `row`/`col`) projects to `flex-basis: 0px, min-size: 0px` and collapses or overflows even when it has children; a zero-minimum main-axis `Fr` container wrapping an unclipped `text` leaf can shrink below unbreakable tokens (such as `$84,120`) and paint past its bounds. | Give the flex parent a definite or stretched main-axis size (`w: 100%`, `w: .fill`, or `align_x: .stretch` on the enclosing `col`), or use `w: flex_fit(1)` to preserve intrinsic minimum width. Inside bounded `Fr` containers, set `truncate: true`, `overflow_wrap: .anywhere`, `overflow: .clip`, or a positive `clamp(min, 1fr, .unbounded)` floor. |
| `fixed_height_text_leaf` | A single-line `text` leaf gets a fixed or fill height from its arguments or resting skin. The text renderer pins its line to the top of that box. | Give the parent the intended height, center the intrinsic label, and leave the leaf at `.fit` or `.auto`. Use a line budget for intentional multiline boxes. |
| `unaligned_sized_container` | An interactive or pill-shaped label row has a fixed height or a substantial minimum height and leaves its text or icons top-aligned. | Center the contents with `align_y: .center` on the sized container. |
| `clipped_fixed_dp_text_container` | A container clips its block axis and encloses a direct text leaf or a single-root text component in a fixed `dp` or `px` height. A length token can impose the same bound across themes. The glyph box can outgrow the clip at 2× text scale. | Use a text-relative height or an elastic `.fit` target, and check the label at 2× scale. |
| `misplaced_controller_config`, `incompatible_controller_topology` | Controller configuration declared as an `out` port on a wrapped component (e.g. `HoldButton`/`RadialMenu`), or `SplitPane` authored on a wrapping `flow`. | Pass controller configuration properties directly on the wrapped root node, and keep `SplitPane` on `row`, `col`, or `flow(wrap: false)`. |
| `invalid_a11y_relation_ref`, `overlay_dismiss_deadlock` | A11y relation properties (`labelled_by`, `described_by`, `aria_errormessage`) use legacy `"#id"` strings instead of scoped `&handle`s; or an overlay duplicates exclusive `trigger`/`close` parts or binds read-only `open` with no dismiss route. | Pass scoped `&handle` expressions for accessibility relations, keep `trigger`/`close` parts mutually exclusive, and wire `inout open`, `on dismiss`, or an explicit close action. |
| `unbounded_scroll_viewport` | A `scroll_view` has no finite bound on its scroll axis. Long `Combobox` and `CommandPalette` lists need a cap. | Bound the popup and verify that the internal viewport reaches the last enabled item. |
| `shrinkable_scroll_child` | A direct scroll content container uses automatic sizing or stretch without a minimum on a scroll axis. A slot behind `Wrap(display: .contents)` still uses the viewport's axes. A resting skin such as `Ratio { w: 100dp; aspect_ratio: 2.0 }` can derive an automatic axis. Positioned `@virtual` rows have their own extent. | Give the content `.fit` or a definite size on each scroll axis. Measure positive scroll range and reveal the final item. |
| `aspect_ratio_overconstrained`, `split_scope_unbounded_lead` | Both aspect-ratio axes are fixed, or an inspector split has no complete clamp. | Leave the derived axis at `.auto`. Supply `min` and `max` for `split_scope` and use `.split_lead` for aligned labels. |
| `physical_edge_in_rtl_project` | Physical horizontal offsets, edges, corners, or anchors appear where an RTL branch is reachable. Reusable library and public skins can run in RTL, and private skins inherit direction where they are applied. | Use logical start and end edges and declare `direction: .ltr` on physical-order islands. |
| `fixed_virtual_row_extent` | A vertical `@virtual` extent or `tree_view` row height uses a bare `dp` or `px` literal. A bare numeric `tree_view` row height also triggers this check. | Use `rem`, a text-scale-aware helper or parameter, or a density token. |
| `nested_scroll_missing_overscroll` | A `scroll_view` nested lexically inside another `scroll_view` in the same component omits an explicit overscroll policy. | Set `overscroll: .contain` or `overscroll: .propagate` inline or in the attached skin. |
| `duplicate_or_shadowed_key` | The same literal key identifies siblings that can appear together or a node and its descendant within one component. | Give each node a distinct key within that subtree, including keys passed through root props. |
| `duplicate_or_shadowed_key` (implemented in `fret check`) | A stateful loop formats a `RowKey` into its key, including a struct field typed through local or imported aliases. In Studio OutlinerRow, replacing `10u64` with `"10"` while editing `Cube` reused the old draft. | Key the outer loop on the raw identity and the inner rename session on the accepted label. |
| `stale_change_prop_emit` | A value-bearing `change`, `input`, `select`, `complete`, or `submit` handler emits or writes back the previous value of the edited port, including a struct field such as `form.name`. | Bind and forward the fresh value. Carry auxiliary payload fields alongside it when needed. |
| `unprojected_control_pseudo` | A visual rule requires a state absent from its controller part, a native node, or the handle named by `@visual_from`. Pointer hit testing and keyboard focus provide distinct state channels. | Style the projecting node or use `@visual_from` to explicitly read the state from its owner. |
| `dead_disabled_child_color` | A text or icon color shadows the disabled color inherited from its control. | Inherit the control color or provide a disabled color on the leaf using the control's disabled state. |
| `theme_geom_invalidation_hotspot`, `hot_list_dynamic_gradient` | Theme switches change geometry in a frequently updated subtree, or a repeated row builds a gradient per item. | Keep hot palette changes paint-only. Reuse a static token or skin gradient where the appearance can share it. |
| `exit_snapshot_long_duration`, `E212` | A long exit holds a detached snapshot, or an exit animates layout. The compiler lint checks exit duration including delay, iterations, and choreography offsets. | Keep exit tracks short and limit them to paint, transform, and composite effects. |
| `redundant_accessible_role`, `small_coarse_touch_target` | A wrapper and controller both publish interactive roles, or a coarse-input target is smaller than `44dp`. | Give the controller one semantic and focus owner. Size the hit area for the presenting input mode. |
| `nested_interactive_control` | A control or interactive role appears under another action or focus owner. Ownership follows an explicit Button `trigger` through slot fills and applies within `item` parts of CheckboxGroup, RadioGroup, and ToggleGroup. | Put independent actions beside the trigger or item, as in DevTools row selection and disclosure. Exercise both actions with Tab, Enter, and pointer input. |
| `large_px_layout_literal` | A size, inset, spacing, radius, or extent uses a raw value greater than `2px`, including `spacer(12px)`. Physical hairlines and border, outline, and shadow spread properties are permitted. | Use `dp`, `rem`, or a layout token. |
| `visual_from_shadows_interactive_pseudo` | An interactive control redirects its own hover, press or focus-visible channel. | Put `@visual_from` on a passive reveal container, as in PropertyRow. |
| `unbounded_popup_width` | An anchored or dialog surface has a fixed literal width. Opt in under `[lints]` for libraries. | Use `w: clamp(0dp, 360dp, 100vw)` and test a narrow viewport. |
| `pressed_shadowed_by_selection` | Selection overwrites pressed paint on the same property. | Put press last or cover the overlap with a later intersection rule, as in StudioSelectionSkin. |
| `unemitted_component_event` | A declared event has no emit in the component body. Opt in under `[lints]` for libraries. | Forward the live handler payload or remove the dead declaration. |
| `hover_overrides_selection_state` | Hover and selection compete for a paint property or a border edge in either order, including across skins. A later rule must cover the full intersection for each property. | Guard hover with `!.selected` or `!.checked`, or author a dedicated hover treatment for the intersecting state. |
| `non_hc_disabled_dashed_border` | A `.disabled` rule sets a dashed border, including the `style` of a border record, without requiring the surface's high-contrast preference. A resting dashed border, as used by FileDropzone, is permitted. | Reserve the disabled dash treatment for `when .high_contrast`. |
| `string_semantic_prop` | An exported component gives `variant`, `tone`, `size`, `severity`, `intent`, `placement`, `orientation`, `activation`, or `kind` the `String` type. | Define an `export enum` for the accepted choices. |
| `manual_rtl_scale_flip_on_icon` | An inline or reusable skin `.rtl` rule sets horizontal scale to `-1` on `icon(...)` or `Icon(...)`. | Use `mirror_rtl: true` on the icon. |
| `rtl_mirrored_rotated_icon` | An `icon` or `Icon` with `mirror_rtl: true` uses a literal rotation other than `0deg` or `±180deg` without an explicit RTL rotation on the node or its skin. | Add a `when .rtl` rotation for the same icon. Verify its direction in both layouts. |
| `deprecated_aria_hidden_prop` | A node or skin uses the literal `aria_hidden: true`. Dynamic `aria_hidden` bindings are permitted. | Use `a11y: .decorative` for static decoration. |
| `stretched_text_leaf` | A resting or conditional self-alignment stretches a single-line `text` leaf vertically in its parent and pins its glyphs to the top of its box. | Center the intrinsic label with `self_align_y: .center` or use a centered parent. |
| `positional_slot_fill_cross_package` | A fill for another package's slot binds fields by position, even when it has only one field. Within-package positional fills and fully bound relays remain supported. | Use `fill control(label: caption)` to bind by name, or `fill control { ... }` when you need no payload. [Library source compatibility](team-contracts.md#library-source-api-acceptance) |
| `E205`, `E211`, `E215` | A state predicate uses an invalid type or position, or a size clamp has reversed constant bounds. | Use the declared enum cases and place canonical states in `when` or `@visual_from`. Use `clamp(min, val, max)`. |
| `E410`, `E412`, `E416`, `E417` | Slot fill cardinality, a part override, or overlapping part hosts violate the declared contract. | Match the slot signature, target a public part, and keep capability masks consistent and within the declared grants. |
| `mod_breaking_part_removed`, `mod_breaking_cap_narrowed`, `mod_breaking_token_abi` | A release removes a public part, narrows its capabilities, or changes the token ABI used by Mods. | Review `diff_app_abi` before release. Check `W601`, `W602`, and `E612` behavior against the ABI evolution rules. |
| `app_breaking_entry_param_removed`, `app_breaking_entry_param_type_changed` | A release removes, renames, or incompatibly narrows an App entry parameter (on root mounts or subpath/namespace facade entries) so existing hosts calling strict `mount` would fail with `Unknown` or `TypeMismatch`. | Keep previously accepted entry parameters and only widen accepted input types (for example `String -> String?`, `Ratio -> Number`, `Length -> Size`). |
| `int_to_number_precision_loss` | A statically provable `Int` literal (including immutable bindings, branches, unary minus, `oklch` hue, and unadorned integers exceeding `u64::MAX`) outside `[-2^53, 2^53]` is implicitly promoted to IEEE-754 `Number` (`f64`). | Use `RowKey` for IDs, keep exact counts as `Int`, or write an explicit floating-point literal when rounding is intentional. |
| `border_color_without_border_width`, `dead_press_on_primitive`, `live_region_label_masks_body`, `state_change_border_width` | A skin sets `border_color` without a resting `border.width`, binds `.pressed` on a non-interactive primitive, puts `a11y_label` on a live region masking its dynamic text body, or changes `border_width` across interaction states (causing 1–2px layout jitter). | Declare a resting border (using `transparent` when invisible), move `.pressed` to the interactive control, omit redundant live-region `a11y_label`, and keep `border_width` constant across states (these craft lints are set to `"deny"` across all four official registries). |
| `desynced_bg_color_transition` | A skin or non-decorative node keeps a reachable non-zero `@transition(prop: .bg, ...)` while a `when` branch changes both `bg` and `color` (including composed skin + inline rules). Smallest repro: `TabSkin` / `SegmentSkin` at `380×84` dp (1×, Light/Dark/High Contrast), switching controlled selection `Design -> Preview` after settling `200ms` — `color` jumps immediately to `$AppTokens.text.on_accent` while `bg` lags over `80ms`, dropping 50/108 mid-frame samples below 4.5:1 (down to `1.00:1` on Dark at `0ms`). Overriding `.bg` to `0ms` only inside `when` still lags when leaving the branch back to the base transition. | Remove the base non-zero `.bg` transition (or override it unconditionally to `0ms` on the composed node, as in `DevToolsToggle`) so `bg` and `color` switch atomically on the same frame. Defaults to `warn` (`a11y` group) and is set to `"deny"` across all four official registries. |
| `border_color_masked_by_gradient` | A reachable state in a node or composed skin changes a solid border color while the resting gradient still paints the border. Reproduce with a gradient-backed inventory tile and a hover color. | Implemented in `fret check`. In the state, clear the gradient with `border_gradient: null` or supply its own gradient. |
| `conditional_builtin_copy` | In a localized library, a branch or helper returns hard-coded natural-language copy to `text(...)` or `a11y_label`. Reproduce with a fallback shown only when a value is missing. | Implemented in `fret check`. Localize the fallback with `t(...)` at the call site or pass localized text to the helper. |
| `implicit_icon_color` | A call to an `Icon` component whose optional `color` parameter has a non-null default (such as a fixed mid-gray like `#757575`, which drops below WCAG 3:1 on dark Studio surfaces: `2.95:1` on `surface.control`, `2.86:1` on `surface.overlay`, `2.54:1` on `surface.hover`) omits the `color` argument. `@fret_ui/icons::Icon` itself defaults to `color: Color? = null` (`currentColor`). | Default `Icon` wrappers to `color: Color? = null`, or pass an explicit semantic token `color:` (or `color: null` to inherit the surrounding text color). Does not flag the lowercase `icon(...)` primitive or `Icon` components whose `color` defaults to `null`. Defaults to `warn` (`a11y` group) and is set to `"deny"` across all four official registries. |
| `border_start_text_clearance` | Shipped in post-LUT `hir_lint` (`surfaces.rs`). A container declares a visible inline-start border (`border_start_width > 0`) while hosting start-aligned text without positive inline-start padding, causing glyphs to touch the leading bar. | Add a non-zero `pad_start`, `pad_x`, or `pad` floor (for example `pad_start: label_indent + $StudioTokens.space.sm`). Defaults to `warn` (`a11y` group). |
| `resize_handle_discoverability` | Shipped in post-LUT `hir_lint` (`surfaces.rs`). A resize or drag handle (`cursor: .col_resize` / `.row_resize` / `.ew_resize` / `.ns_resize` / `.grab`) has `0dp` extent, an effective hit target below `10dp` (`size + 2 * hit_slop < 10dp`), or invisible resting paint. | Keep hit extent `>= 10dp`–`12dp` and render a subtle resting hairline or grip indicator that brightens on `.hover` and `.pressed`. Defaults to `warn` (`a11y` group). |
| `scroll_viewport_padded_outside` | Shipped in post-LUT `hir_lint` (`layout.rs`). Placing padding on an outer scroll viewport shell around flush inner scrolled content puts borders and focus rings on the scroll clip seam at fractional DPI. | Move padding onto the inner scrolled content container or partition root props via disjoint `...root<Layout - pad, Paint, Motion>`. Defaults to `allow` (`craft` group). |
| `W_REDUNDANT_INOUT_SHADOW_STATE` | Shipped in post-LUT `hir_lint`. A manual local `state` field duplicates the fallback storage of an `inout x: T = state(expr)` parameter. | Remove the shadow `state` and bind directly to the `inout x: T = state(expr)` parameter (or use zero-slot `inout? x: T` for pure relay). Defaults to `warn` (`craft` group). |
| `mod_quota_near_default_profile`, `W603` | A Mod nears or exceeds a profile resource ceiling. | Trim resource requests or apply the host's intended profile explicitly. Check cumulative and live reservations. |

`large_px_layout_literal`, `non_hc_disabled_dashed_border`,
`string_semantic_prop`, and `manual_rtl_scale_flip_on_icon` default to `allow`
for existing sources (alongside opt-in craft checks such as `pressed_shadowed_by_state`,
`border_color_without_border_width`, `dead_press_on_primitive`,
`live_region_label_masks_body`, `dead_hit_none_pseudo`, and `state_border_width_shift`).
Enable them with `"warn"` or `"deny"` under `[lints]`. The remaining craft rules listed
above (including `desynced_bg_color_transition` and `implicit_icon_color`) default to `warn`.

### Mounted oracles and proposed checks

| Check | Status | Reproduction and expected behavior |
| --- | --- | --- |
| Live color projections | Studio registry and inspector tests | Drag the plane, hue, alpha and exposure to both endpoints. Keep the two linear color tuples and exposure synchronized, retain the contrast report and contain each marker. Native editors consume the committed snapshot until release or cancellation. |
| Brand fills and joined controls | Registry CPU pixel tests | Check the polarity of filled and empty rails on both schemes. Compare caption and surface contrast separately, then sample both edges of the selected middle button for clipping by a sibling. |
| Overlay ownership and idle telemetry | Gallery interaction tests | Launch a palette while a story search field owns focus. Check the owning layer, focus, capture and store revisions through dismissal, a full caret blink and 60 parked frames. |
| Modal input during exit | HUD craft oracle | Uncover `TransitionCurtain` at 480×320. At 90 ms the live busy modal must still block clicks, Enter and gamepad South while its visual child fades. Return focus at 180 ms or immediately with reduced motion. |
| Physical marker coordinates and locale | HUD craft oracle | Populate all four edges of `WorldMarkerPool` at 640×400 dp, at 1× and 1.5× density. Normalize viewport pixels before comparing dp coordinates. Rotate only the glyph and preserve surface direction for text through a live locale change. |
| `bounded_carrier_center_drift` | Implemented in `fret-tooling` | Sample a centered nameplate, marker, or tooltip after layout at wide and narrow viewport widths. Supply the intended anchor and safe viewport in surface logical pixels. Use the resolved width to center the carrier and clamp it at either edge. |
| `static_table_column_alignment` | Implemented in `fret preview --check` | Mount a `StatDiffCard` with header and data rows. Each data row must expose the same number of logical columns as the header, including the delta cell. The check reads the shared semantic projection and measures static rows. |
| Scaled HUD geometry | HUD craft oracle | Use 2× text on a 320 dp `Scoreboard` and a TV `RadialWheel` with 16 or 24 items starting at 17 degrees. Reserve a second line for metrics and bound wedge diagonals by the chord between centers. |
| `studio-caption-ink` | Implemented in `studio_reasons_use_caption_ink_in_all_palettes` | Render a standalone `PropertyRow` and the `Vec4Row` reason slot at 1× on Dark, Light and High Contrast. Require the resolved secondary ink, 0.6875rem caption size and at least 4.5:1 against the panel. Set both properties on the slot's text leaf. |
| `studio-inline-option-activation` | Implemented in the Studio registry and Core pointer tests | Select a sibling, click a disclosure or edit a label in an inline Listbox, then press Enter or Escape. The button owns expansion, the editor owns the caret and the original selection stays intact. |
| `concentric-radius-mismatch` | Preview `FRT-RT-006` | Check measured inset and corner radii in Combobox, CommandPalette, and Accordion. Match concentric radii or round the exposed corners. |
| `idle-redraw-leak` | Preview `FRT-RT-008` | A paused Toast parks wake once its visible motion settles. An active finite exit at the sampling cap needs review. |
| `drawlist-focus-indicator`, clipped and offset focus | Preview `FRT-RT-009`, additional geometry cases proposed | Compare Tab-focused and resting DrawLists. Check clippings, physical signed outline offsets, and contrast against the composited backdrop. Include flush Combobox search headers, Studio scrub fields, and transformed local portals. Clear a resting shadow that offsets the focus stroke. |
| `mixed-channel-scrub` | Preview `FRT-RT-010` | Replay a relative edit on two different starting values. Check both value changes, bounds, veto, and cancel. |
| `long-overlay-scrollability` | Preview `FRT-RT-011` | Constrain the popup height and give its options a scroll viewport with positive range. Replay End and wheel to make the last enabled item visible and actionable. Check short lists for unwanted blank space. |
| `interactive-preference-replay` | Preview `FRT-RT-012` | Open, navigate, switch high contrast, reduced motion, or RTL, then select or dismiss. Check live scrim and blur, focus return, receipts, hit geometry, and idle wake. |
| `zero-ink-surface` | Preview `FRT-RT-013` | A settled HUD surface with visible-sized nodes emits visible ink. Use `a11y: .decorative` on passive visual chrome and verify both paint and semantics. |
| Composite control centering and hit geometry | Registry craft oracle and GPU regression | Measure cap height and baseline against the actual trigger through nested rows at all three densities. Require square icon targets and balanced action widths. In the light Project settings dialog, compare the first capital's top and bottom ink gaps within one pixel. In Studio, check both descenders in the truncated Material graph tab below its baseline. |
| `indicator-geometry-alignment` | Preview for supported two-thumb ranges, icon alignment proposed | Align the RangeSlider fill to thumb-center travel. Sample endpoints and midpoint. Match icon stroke to the view box at the presenting scale. |
| `rtl-scrollbar-side` | Preview for overflowing edge-aligned tracks | Verify the track on logical end, including the corner inset. Check custom floating tracks and single RTL icon mirroring separately. |
| `text-scale-2x`, `glyph_descender_self_clip`, `truncated_text` | Preview for supported text samples, full clipped-run coverage proposed | At fixed DPI, compare 1× and 2× glyph coverage after ancestor clipping and sibling reflow. Use `rem`, proportional line height, elastic boxes, and wrapping diagnostics. Include SearchInput descenders, field errors, and InputGroup affixes. |
| Sensitive editor redaction | Proposed interaction and preview oracle | Enter a synthetic credential, toggle reveal, attempt copy and cut, and inspect semantics and DevTools. Assert that the editor retains `SemanticsFlags::SECRET`, the clipboard stays unchanged and no public projection contains the credential. Verify that the host rejects a stale submit receipt. |
| `pin-slot-caret` | Registry craft oracle (`craft_oracle::app`) | Measure the centered insertion bar (`part caret`, zero `offset_inline`) ONLY in an empty active slot. Filled active slots (masked or unmasked) retain a focus ring and centered glyph/bullet with ZERO visible caret bar (never `|•` or `|4`). `SecretPinInput` mounts zero caret parts, skips Core double-masking on decorative static `•` so bullets match `PinInput(mask: true)` pixel-for-pixel, and renders a symmetric unclipped rounded focus halo. |
| `tag-input-single-focus` | Registry craft oracle (`craft_oracle::app`) | While a `TagInput` chip holds the active roving highlight (`chip_cursor`), suppress the inline text editor's visible caret so only one focus cue is shown at a time; restore the editor caret when returning to text editing. |
| `clipped_fixed_text_box` | Registry craft oracle | Mount `PasswordInput`, `PinInput`, App `DataTable`, and `InventoryGrid` at fixed DPR and 2× font scale. Check digit, header, cell, and item text against measured content boxes. Keep the masked editor's sizing independent of its value. |
| `top_pinned_single_line_text` | Registry craft oracle | Never put an explicit fixed `h:` directly on a `text(...)` leaf node or `align_y: .stretch` on a fixed-height `row` wrapping `text(...)`, because `NodeKind::Text` defaults to `TextVerticalAlign::Top`. Wrap labels in a `row(h: ..., align_y: .center)` container and verify vertical centering on App `DataTable` headers, `Pagination` status & page pills, Studio `ScrubNumber` handles, `AssetTile` captions, `Breadcrumb` current labels, and `LogRow` entries. |
| `focus_cue_precedence_and_dead_pseudo` | Registry craft oracle | Activate and focus a grid tile together, focus an invalid destructive button, and open an invalid `TagInput` with focus in its editor. Assert the visible outline and anchor geometry. Project state onto the paint owner and move disabled ink to the node that owns the state. |
| `unmirrored_directional_icon` | Registry craft oracle | In RTL, mirror a collapsed DevTools or pooled Outliner disclosure once; an expanded chevron points down in both directions. Mirror submenu and paging chevrons and keep coordinate rows physically ordered. |
| `unwrapped_diagnostic_text` | Registry craft oracle | Constrain `TagInput` to a narrow column and render an error containing an unbroken identifier. Require multiple lines and selectable text. Apply `overflow_wrap: .anywhere` and `selectable: true` to diagnostic details. |
| Virtual row extent and text scale | Registry skin matrix | At 1× and 2×, fit a command title and two detail lines in one virtual row. Change the table row height on a live mount and check that row placement and paint use the same height. |
| Controller events and pooled actions | Registry skin matrix | Forward the controller's proposed selection to read-only callers. Route pooled row buttons through native clicks and emit the current row identifier. Switching to an empty state unmounts stale rows without dropping required controller parts. |
| HUD radial spacing and hold feedback | Registry skin matrix | Keep radial labels disjoint and inside the wheel, including a four-item wheel at default size `264dp` and `start_angle: 45`. The default hold cue shows activity. A native `press` shows confirmation. Replay early release and reduced-motion discrete confirmation. |
| `fs_simple_ratio` | Preview metric | Sample resting chrome after warmup. Measure quad eligibility against the 98% target for flat chrome and grids. |
| Host-painted editor surfaces | Registry craft oracle `code_editor` | Apply caller layout and paint to the stack. Fix canvas direction, role, label and focus after forwarding. Tab into read-only and editable mounts and compare all four painted edges against the unfocused frame at double text scale, including RTL and high contrast. |
| Focus and state contrast | Registry craft oracle: `app_paint::focus_and_state_contrast_preserve_selection_marks` | Replay `.hover`, `.pressed`, `.selected`, `.checked`, `.drop_target`, and `.focus_visible` together where relevant. Check the final atomic-slot winners, a dedicated selection indicator, and the composited focus contrast in light, dark, and high contrast. |
| Disabled close icon on a selected tab | Registry CPU oracle `selected_segmented_tab_preserves_disabled_close_contrast` | Measure the disabled icon against the selected high-contrast pill. Guard both pointer states and check that a child color rule cannot override the inverted ink. |
| Selection mark contrast | App registry regression | A checked MenuRadio dot on a dark pressed row fell below 3:1. Use `accent.selection_mark` for the dot and Rating preview star. Sample the rendered mark against its backdrop across all three themes, including hovered, active and pressed radio rows. |
| Press and presence motion | Registry craft oracles: `app_paint::press_paint_and_transform_snap_on_the_first_frame`, `app_paint::popup_presence_samples_first_open_and_mid_exit_reopen` | Sample background, border, text color, and transform at frame zero, mid-transition, and settle. Replay first open and mid-exit reopen through enter and exit tracks. Inspect the settled frame separately from transition clipping. |
| Lexical palette resolution | Registry craft oracle: `app_paint::lexical_palettes_reach_projected_and_portalled_gradient_paint` | Apply `@theme` with a palette and a high-contrast overlay in two subtrees, including a projected slot and portal. Check resolved foreground and background values and independent themed gradient payloads. |
| Field and composite semantics | Registry craft oracle: `app_interaction::field_semantics_and_composite_keyboard_routes_follow_focus_owners` | Place required, invalid, and description relations on the actual focus owner. Verify a named icon action, a numeric range with executable adjustment routes, a single focusable popup trigger, and keyboard navigation for tabs and grouped choices. |
| Overlay dismissal and momentum | Registry craft oracle: `app_interaction::edge_overlays_delegate_read_only_dismissal_and_retire_scroll_gestures` | Exercise one effective close path per opener or dismissal. A read-only `open` needs a handler that reaches the host. Separate a swipeable panel from its inner body scroller and keep late momentum from leaking to the background after close. |
| Editor and collection edit routes | Registry craft oracle: `app_interaction::editor_and_collection_routes_preserve_types_and_current_receipts` | Authoritatively replace editor text during IME preedit and discard stale commits. Follow `<=>` or `<=>?` through every wrapper and check the write type, deferred edits, and current receipt. Replay keyboard, pointer, and semantic edits, including Primary+Enter on multiline submit. |
| Filtered tag removal | Registry craft oracle `collection_feedback::tag_input_backspace_preserves_filtered_selection_and_skips_the_trailing_locked_chip` | Use `local_chips: true` to limit chips to current results while honoring removal metadata. Explicit `remote: false` still infers remote chips from selected items, a results revision or disabled local filtering. Keep a selected key absent from `TagInput.items`. Press Backspace in the empty editor with a removable chip followed by a locked chip. Preserve the invisible and locked keys, and verify that Delete acts on the focused removable chip. |
| Collection reorder and scroll feedback | Registry craft oracles `collection_feedback::reordered_collection_recycles_without_transferring_cues_or_accepting_stale_receipts` and `scroll_feedback` | Reorder adapter keys and recycle rows while checking selection, active descendants, scrollbar geometry and offscreen reveal. Reject a duplicate confirmation. Replace a collection with a write still pending, reject its late receipt and accept the new generation’s write. Verify Tabs indicator coordinates during scrolling and motion, segmented selection handoff and reduced motion, logical-end and bottom-start track placement in LTR and RTL, unmasked thumbs and focus rings, overflow fades, sharp high-contrast content, and nullable scroll bounce overrides. |
| Clipped scrolling controls | Registry craft oracle `scroll_feedback` | Keep the viewport and tracks as direct ScrollArea parts. Paint edge masks before focus and tracks in the isolated stack. Never portal local chrome across an ancestor clip. Clip a 240dp child at 100dp, scroll it away, and click the neighboring button. Project `.focus_visible` from the viewport to hide masks during descendant keyboard focus. Test real edge buttons and outliner rows, tab and close outlines at coarse pointer and double text scale, and a single 50% vertical strip cap. |
| Custom Studio viewport | Registry craft oracle `scroll_feedback` | A `StudioScrollArea` replacement viewport must fill both axes. Bind `fill viewport(bounce: settings)` and forward `scroll_bounce: settings` to the native scroller. Check track and viewport bounds after resize and restore defaults with null. |
| High contrast in motion | Registry GPU oracle `scrolling_controls_gpu_goldens` | Snap the segmented marker in high contrast. Sample both marker rows against adjacent composited pixels at 72 ms. The paired Studio theme must also disable App fades when the OS preference is off. |
| Keyboard shortcut speech | Registry craft oracle `app_interaction` | Use `Kbd(chord: ...)` or pass an explicit `accessible_label` with a verbatim caption. Use `ToolStrip.bindings` and `MenuPresentation.binding` for generated Studio shortcuts. Test LTR caps inside RTL layouts, spoken modifier and arrow names, and canonical keyboard properties. |
| Logical portal placement | App registry regression | Mount all six floating Toast placements together in LTR and RTL. Anchor the panels within a viewport stack and click an underlying control through its empty area. |
| Compound command palettes | Controller and GPU tests in `compound_wave_e1` | Disable or replace the only close button of a controlled modal. Verify that the layer retires and returns with a usable exit. Filter options behind hidden wrappers and measure warmed separator projection. Check each keycap against its own fill while toggling the chord prefix. |
| Table header ownership | Table kit tests in `app_skin` | Put an independent table before the viewport and a summary heading after it. Remount only the viewport and verify one sort action per input, one focus target and a resize grip that regains its authored width. |
| Short overlay bodies | App registry regression | At 320dp height and double text scale, reserve intrinsic chrome inside a bounded panel. Verify positive scroll range and visible body height for Popover, ConfirmDialog and nonpositive CommandPalette limits. |
| Editor search and touch targets | Registry craft oracle (code_editor) | Verify that Enter follows button availability, uncontrolled inputs expose current values, and passive groups stay out of the Tab order. Measure each coarse pointer target and the aligned gutter. Track the active location outside the scrolling source and clear it on zero matches. |
| Wrapped code lines | Registry craft and GPU oracles (code_editor) | Put each logical line in a two-column stretch row. Give the row a minimum height and let the code column stretch. A fit-height column can leave gaps beside taller line numbers. Sample the 1px border across every visible row at 2× scale, including wraps and diagnostics. |
| Wrapped overlay triggers | App registry regression | Bound the trigger row to its card width and let its height fit all wrapped lines. Use intrinsic widths for Sheet and Drawer triggers in the row. Verify that all six triggers in Overlay lab stay disjoint and above the Alert on narrow and wide surfaces, including RTL. |
| Paintable optional parts | App registry regression | Compare empty and disabled Card footers and Alert or EmptyState actions. Override the populated part's background and border and inspect the emitted quad. |
| Radio anatomy | Registry craft oracle | Share the RadioGroup indicator and dot skins with Gallery's string-bound Render quality field. Match the checked interior to the unchecked interior and require 4.5:1 contrast for the filled center. |
| Track and fill contrast | App registry regression | Check the resolved track outline against its panel and every progress or meter fill against the interior in all three themes. A 50% Meter fill override must cover half the content width. |
| Diagnostic and progress text | Registry craft oracle: `app_paint::diagnostics_wrap_and_progress_and_editor_colors_resolve` | Keep diagnostics selectable and wrapping. Clamp out-of-range progress values and give each progress indicator a name. Inspect placeholder and selection contrast on the resolved editor fill. |
| Controller wire isolation & cross-component `slot_controllers` | Resolved structurally in Freeze B (`fret-compiler/src/hir/wire_table.rs`, `sema/component/paths.rs`, `fret-base`) | Headless structural binding uses nominal `@wire(headless::<Controller>::<Role>)` / `wraps headless::<Controller>::<Role>` strictly decoupled from visual/Mod `as export part`, eliminating visual-part bubbling collisions from display components (`Card`, `Alert`, `Badge`) into enclosing controllers (`Tabs`, `Menu`, `Dialog`, `ItemSlot`). In `ScrollArea` and `StudioScrollArea`, `slot viewport(wire: headless::ScrollArea::Viewport)` passes its role to the single fallback or fill root, including through relays. Test `fill viewport` both with and without a matching `@wire`. A fallback-local `@wire` alone must be repeated on the replacement to retain the role. Cross-component `slot_controllers` tracking rejects mismatched wires with `E205`. Nested same-kind controllers (`Tabs` inside `Tabs`) retain unified top-level structural ownership across `Destroy`/`Release`/`Keep`, projection, navigation, and ownership exit. |
| Rendered-host slotted typography & `SlotSurfaceContract` contrast proof | Resolved structurally in Freeze B (`fret-core` `NodeTypographySlots`, `hir_lint` `ProofStatus`) + GPU oracle (`gpu_goldens::compound_popovers`) | `NodeTypographySlots` (`8 B/node`) propagates from the rendered slot host parent (resetting to `theme_baseline` at `@portal` roots) while `ThemeScopePool` and `context` stay strictly lexical. Caller slot fills inside inverted surfaces (`TooltipContent`, High Contrast pills) inherit inverted host ink cleanly via `.inherit` / `.transparent` and are verified post-LUT against the real rendered host backdrop via `SlotSurfaceContract` (`Proved` / `Failed` / `Unknown`), alongside independent pixel contrast checks across Light, Dark, and High Contrast. |
| Tactile physics filmstrip & $C^1$ interruption gate | Registry GPU oracle & `fret-base` kinematics suite (Plans 76, 77, 80, 83) | Extract mathematical equations, damping constants, velocity thresholds, and interruption rules from reference motion libraries (`motion`, `vaul`, `sonner`, `use-gesture`, `base-ui`, Flutter physics) into Fret's `0 B` analytical springs and semantic motion tokens without copying DOM hacks. Verify first-frame movement, mid-flight $C^1$ reversal continuity, 60 Hz vs 120 Hz settle parity, 6-frame RTX 4090 filmstrip inspection, and `WakeDemand::Parked`. |
| `inout?` zero-slot relay vs `inout = state(...)` ownership (T1) | Enforced at language boundary in Freeze B (`E414`) | `inout? x: T` is a zero-slot optional pure relay (`= expr` emits `E414`), whereas explicit local uncontrolled slots require `inout x: T = state(expr)` (bare `inout x: T = expr` emits `E414`), eliminating silent shadowing of headless `default_*` props. |
| `compound_root_missing_controller_event_relay` | `fret check` lint candidate (`compound-design-traps.md` T2); reduced by Freeze B `export on { ... }` | A compound root `wraps headless::*` whose controller emits semantic events (`close`, `change`, `dismiss`, `select`, `submit`) should forward them concisely via `export on { ... }` (or explicit `event` + `on` relay) so sub-primitives (`TabsClose`, `DialogClose`) never hit dead routes. |
| `opaque_hit_on_controller_container_part` | `fret check` lint candidate (Plan 76, `compound-design-traps.md` T4) | Setting `hit: .opaque` (`PointerFilter::Stop`) on a non-trigger container/item part (e.g., `CarouselItem`) stops `PseudoState::HOVERED` propagation to an ancestor controller that observes hover (breaking autoplay pause-on-hover). Keep passive item wrappers at default `PointerFilter::Pass` and check part hover states when child buttons legitimately stop pointer propagation. |
| `scroll_viewport_padded_outside` (T19/T20) | Shipped in post-LUT `hir_lint` (`layout.rs`, default `allow`) + `ZeroSpuriousScrollOracle` & `ZeroFlushClipOracle` (`fret-test`, `universal_ux_sweep`) | Placing outer `pad > 0` on a popup/overlay shell (`PopoverContent`, `HoverCardContent`, `TooltipContent`, `DialogContent`, `SelectContent`) around a flush `pad: 0` inner `scroll_view` puts child borders and focus rings directly on the scroll clip seam. At fractional DPI (`1.25x` / `1.5x` / `1.75x`), 1-ULP `f32` accumulation residue or divergent half-pixel `PixelSnap` rounding can activate spurious scroll/overscroll bounce or slice 1px off a flush child's border. Normalize raw scroll overflow through the single-source sub-half-pixel deadzone in `fret-core`, keep non-overflowing scroll clips bounded by the snapped padding box, unproject `PixelSnap` far edges consistently in `fret-render`, and use Freeze B disjoint `...root<Layout - pad, Paint, Motion>` partitioning to route padding cleanly onto the inner scrolled content container without breaking caller `pad: 0dp` overrides. |
| Compound controller lifecycle, delegation & per-frame `0 B` audit | `fret-base` conformance matrix (`compound-design-traps.md` T8–T14) | Enforce one structural top-level ownership set across candidate staging (`Destroy`), mount bindings (`Release`/`Keep`), projection, activation, keyboard nav, and ownership-exit cleanup; refresh `Display::Contents` delegated targets on `MountDelta` and clear `control_focus_mode` on revocation; never clobber `HoldButton` `P::CHECKED`, read stale previous-turn `INVALID`, or copy inherited `DISABLED` onto indicators; bind Space/Hold credentials to `(control, wrapper, item_key)` generation; keep `hir/wire_table.rs` and `hir_lint/projection.rs` synced for new projected wire roles; and enforce strict `0 B` on continuous per-frame paths (idle, active hold/spring/scroll/drag ticks, `paint()`) while keeping discrete keypress/sync paths clean without adding persistent per-widget scratch buffers. |
| Independent theme axes | Nested and reordered theme oracles | Exercise brand, density and radius both inside and alongside a high-contrast scheme. A theme on the same schema masks the inherited contrast selector. Resolve companion tokens at the component use site and measure marks, track fills and selected edges against their actual neighbors. |
| Projected state and overlay geometry | Keyboard, paint and hit-test oracles | Count visible focus rings across multi-slot selections, replay disabled model states, check every ancestor clip at scaled targets and sample the corners of local backdrops during card entrance. Require painted, monotonic intermediate frames for intentional scene fades. |

Preview JSON records `warmup_frames`, `sampled_frames`, and `text_scale` in
`repro`. Findings with unknown contrast backdrops or unproven geometry stay
available for review. `fret preview --check` and `fret skin check` read optional
project-root waivers from `fret-audit-baseline.toml`. A `[[waiver]]` records the
`rule`, relative `file`, optional exact `story` ID, `rationale`, `owner`, and
exclusive UTC `expires` date. Waived findings keep their original evidence in
JSON. Coverage limits retain their own verdict.
