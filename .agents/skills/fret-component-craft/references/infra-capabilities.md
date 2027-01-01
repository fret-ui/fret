# Fret UI Infrastructure Capabilities Cheat-Sheet

Quick symptom-to-capability index of what Fret's engine (`fret-core`, `fret-render`, `fret-wgpu`, `fret-cpu`), compiler (`fret-compiler`), data runtime (`fret-data`), headless SDK (`fret-base`), and CLI (`fret-cli`) **already provide natively**. Check this sheet before writing workarounds in `.fret`.

> **Infra Escalation Rule:** If a capability listed here as native fails to compile, renders with geometry/clipping artifacts, or lacks an expected DSL/controller seam, **do not hide it behind a `.fret` hack**. Record the minimal repro + file/line and escalate to fix the engine or compiler root cause.

---

## 1. "I Want To..." Capability Routing Table

| UI / UX / Motion Need | Native Fret Capability | Never Emulate With |
|---|---|---|
| Vertically center single-line button/badge text optically | Automatic `TextBoxTrim::Auto` cap-height trim on non-selectable single-line text (`rem` `pad_y` so 2× scale clears descenders) | Fixed `px`/`dp` `h:` on `text` leaves (`fixed_height_text_leaf`) or magic `margin_top: 1px` |
| Align numeric columns / counters / scrub values | `font_numeric: .tabular` + `direction: .ltr` | Monospace font hacks on UI labels |
| Truncate middle of file paths / hashes / breadcrumbs | Native `truncate: .middle` (`TextOverflow::MiddleEllipsis`, supports selectable/hit-testable text) or `truncate: true` (end ellipsis) | Manual string slicing in `.fret` |
| Match inner rounded corners to outer rounded container | Paint-domain `radius: .concentric` / `.parent_radius` (automatically inherits parent `corner_smoothing` unless explicitly overridden, including `0.0` opt-out) + logical `radius_top`/`radius_bottom`/`radius_start`/`radius_end` | Manual `radius_xl() - pad - border` arithmetic or redundant `corner_smoothing` repetition |
| Underline link triggers / strike-through / wavy underlines | Native `text_decoration` (`.none \| .underline \| .line_through \| .overline`), `text_decoration_style` (`.solid \| .wavy \| .dotted \| .dashed`), `text_decoration_color`, `text_decoration_thickness`, `text_underline_offset` (inherited sparsely from container skins to child `text` leaves; stops at `typography_boundary: .reset`) | `pad_y: 2dp` + `border_bottom` fake underline hacks |
| Collapse wrapper chrome around empty optional slots | Built-in `has_slot(name)` / `has_slot()` (`AppComponent`-only public `Bool`, tracks `fill ... => slot ...` relays recursively; empty `fill {}` returns `false`) | Redundant boolean `show_footer` toggles or zero-gap empty wrappers |
| Loading buttons that stay keyboard-focusable | `Button(loading: true)` / `HoldButton(loading: true)` automatically projects `aria_disabled = true`, `busy = Some(true)`, and `focus_when_disabled = true` (when not authored `disabled`) | Custom focus workarounds or dropping focus on submit |
| Join `ButtonGroup` / `ToggleGroup` / `PinInput` / flush `CardFooter` strips | Pure `@item_group` driving structural `.first_item` / `.last_item` (exempt from `auto_disabled_gate`) | Negative `-1px` margins + `overflow: .clip` corner slicing (`T7`) |
| Continuous-curvature Apple/Nova squircle corners & true pills/circles | `corner_smoothing: 0.6` (`radii::radius_smoothing()`) shared across SDF quad paint, clipping, and hit testing; **true circular pills/avatars/thumbs** using `radii::radius_pill()` MUST explicitly set `corner_smoothing: 0.0` so superellipse smoothing (`p = 2 + 4s`) does not square them into squircles | Fake SVG corner masks, or omitting `corner_smoothing: 0.0` on circular pills/avatars/scroll thumbs |
| Container inset focus ring over opaque scrolled/clipped children | Native `outline` with negative `offset < 0` (e.g., `offset: -2px` on `ScrollArea` viewport) — paints automatically *after* clipped/scrolled children (CSS UI Level 4) while outward `offset >= 0` stays fused in one SDF quad | Sibling `hit: .none` focus-ring overlay frames |
| Zero-wrapper branched root (`if/else` / `match` returning one control) | Mutually-exclusive single-root `...root` forwarding (`if hold_ms > 0 { HoldButton(..., ...root) } else { PressButton(..., ...root) }`) — forwards caller `key:` and props directly onto the concrete leaf | Wrapper `frame(...root)` or `display: .contents` zero-rect hacks |
| Crisp borders on translucent/dark surfaces | `bg_clip: .padding_box` (light) / `.border_box` (dark/dashed) + multi-stop `box_shadow: [...]` (including crisp `blur: 0dp, inset: true`) | Extra wrapper border nodes |
| Perceptual color mixing, conditional `.transparent` & semantic tint derivation | Built-in `oklch(...)`, `mix_color(a, b, t)` (premultiplied linear RGBA), `with_alpha(c, alpha)`, `srgba(...)`, `linear_rgba(...)`, and conditional `.transparent` (`bg: cond ? .transparent : color`) | Hardcoded raw hex literals (`no_raw_color`) or `with_alpha(c, 0.0)` hacks for transparent |
| Isolate floating overlay / HUD / popover typography from caller ancestors | Native `typography_boundary: .reset` on overlay/portal/panel roots (stops `font_family`, `font_size`, `text_decoration*`, `color` inheritance cleanly) | Re-declaring every typography reset property on every child `text` |
| Expose semantic heading hierarchy (`<h1>`–`<h6>`) to AccessKit | Native `heading_level: 1..=6` on titles (`CardTitle`, `DialogTitle`, `AlertTitle`, `PanelHeader`, `PauseMenu` headers) | `role: .heading` without a level or visual-only bold text |
| Host-driven shaders, custom textures, backdrop/filter effects, and spring scroll physics | 8 intentional extension / host seams: `@material(...)`, `render_slot`, `mask`, `clip_path`, `backdrop_blur`, `filter_blur`, `scroll_bounce`, and `text_gradient` (use deliberately for domain/stylized surfaces; do not force onto routine app widgets) | Emulating custom shaders/masks with stacked boxes |
| Scroll edge fade indicators without layout work | `@scroll_scope` + `scroll.can_scroll_x/y` & `scroll.progress_x/y` (`scroll_bounce` for elastic rebound) | Host-polled scroll state in `DataStore` |
| Child styling reacting to parent/ancestor state | Intra-component `&handle.<state>` or same-tree `@state_scope(panel)` (`when scope::panel.hover`); fallback `@visual_from` | Mirroring transient `hovered`/`focused` into `DataStore` |
| Inverted-surface text/icon ink (`Tooltip`, HC pills) | Rendered-host `NodeTypographySlots` inheritance (`color: .inherit`, `color: null` on `Icon`, `bg: .transparent`) + `context` | Hardcoding caller `text.primary` inside inverted surfaces (`T7`) |
| Tactile press / hover / focus / micro-scale feedback | **Tier 1** 16-channel paint/composite `@transition` (`0ms` press via `InstantPressMotionSkin`, `80–120ms` ease-out hover/border, `.spring(response, damping)`) | Animating layout properties (`w`/`h`/`pad`/`gap` -> `E212`) |
| Active tab pill glide / chip reorder / box shift | **Tier 2** component-node `@flip(key: ..., duration: ..., curve: .spring(...), mode: .redraw)` | Per-frame width/offset state updates |
| Smooth accordion / collapsible / sidebar collapse without mid-flight text re-wrap | **Tier 3** unified headless `Reveal` (`reveal_duration`, `collapsed_extent`, RTL-aware) | Animating `h` in layout or sudden `display: .none` pop |
| Anchored popup / modal / drawer enter & exit | `@animation(phase: .enter / .exit)` (`PopupMotionSkin`, `ModalMotionSkin`, opaque `>= 0.99` on enter), `choreography`, plus `DragSpring` / `rubber_band` in `fret-base` | Translucent enter fades that bleed background text (`Zero-Ghost-Bleed`) |
| Anchored overlay collision + arrow positioning | `@portal(to: &host)` + `@anchor_to(&trigger, placement: ..., collision: .flip_shift)` projecting `data-side`, `data-align`, `ArrowLayout`, and safe viewport clamping | Manual viewport coordinate math |
| Submenu / HoverCard diagonal mouse corridor | Built-in `SafeCorridor` in `fret-core`/`fret-base` (`safe_corridor: true`) | Ad-hoc close timers |
| Press feedback on pointer-captured steppers/thumbs/triggers | `PointerLease::claim_pressed` / `claim_pointer_pressed` in `fret-base` (`T15`) | Raw `PointerLease::claim` wiping `PseudoState::ACTIVE` |
| Responsive container / inspector label alignment | `@container(axis: .inline)` (`container.w`) and `split_scope: { ratio, min, max }` + `w: .split_lead` | Hardcoded magic widths |
| Secret inputs (passwords, OTPs, API keys) | `secret: true` editor redaction across clipboard, accessibility, and Inspector + masked bullet rendering | Exposing plaintext password/OTP values in clipboard or AccessKit |

---

## 2. 50 Built-In Headless Controllers (`@wire` Catalog)

Use `fret docs headless` (full index), `fret docs headless::<Controller>` (props, events, roles), and `fret docs headless::<Controller>::<Role>` (role bindings & outputs) for live schema inspection, or read `crates/fret-compiler/src/hir/wire_table.rs`. Structural wiring ALWAYS uses `wraps headless::<Controller>[::<Role>]` / `@wire(headless::<Controller>::<Role>)` — never visual `as export part` names.

| Family | Controllers (`headless::<Name>`) | Key Structural Roles |
|---|---|---|
| **Actions & Toggles** | `Button`, `HoldButton`, `Toggle`, `ToggleGroup`, `Toolbar`, `InputCapture` | `Trigger`, `HoldFill`, `HoldReady`, `Icon`, `Item`, `Label` |
| **Forms & Inputs** | `Field`, `Fieldset`, `Form`, `PinInput`, `DragNumber`, `Rating` | `Input`, `Label`, `Error`, `ErrorText`, `Reset`, `Slot`, `Caret`, `Handle`, `Decrease`, `Increase`, `Fill`, `Feedback`, `Item`, `Readout` |
| **Choices & Ranges** | `Checkbox`, `CheckboxGroup`, `Switch`, `RadioGroup`, `Slider`, `Meter` | `Trigger`, `Indicator`, `Glyph`, `Track`, `Thumb`, `Item`, `Dot`, `Fill`, `Value` |
| **Disclosure & Navigation** | `Collapsible`, `Accordion`, `Tabs`, `SplitPane`, `ResizablePanelGroup`, `ScrollBar`, `ScrollArea` | `Trigger`, `Content`, `Heading`, `Strip`, `Tab`, `Panel`, `Close`, `DirtyIndicator`, `Indicator`, `First`, `Handle`, `Second`, `Viewport`, `HorizontalTrack`/`Thumb`, `VerticalTrack`/`Thumb`, `Empty` |
| **Collections & Search** | `Listbox`, `Select`, `Combobox`, `Autocomplete`, `CommandPalette`, `TreeView`, `Sortable`, `Carousel` | `Trigger`, `Anchor`, `Input`, `Content`, `Option`, `Group`, `GroupLabel`, `GroupSeparator`, `OptionLabel`, `ValueLabel`, `Clear`, `Chip`, `ChipRemove`, `CreateOption`, `Loading`, `Failure`, `Empty`, `Results`, `Shortcut`, `Close`, `Indent`, `Toggle`, `SortableList`/`Item`/`Handle`/`Overlay`/`DropIndicator`, `Viewport`, `CarouselTrack`, `Slide`, `Previous`, `Next`, `Dot`, `Status`, `AutoplayToggle` |
| **Menus** | `Menu`, `MenuBar`, `ContextMenu`, `MenuItem`, `MenuItemCheckbox`, `MenuItemRadio`, `RadialMenu` | `Trigger`, `MenuSubTrigger`, `Content`, `Item`, `Entry`, `MenuRadioGroup`, `Indicator`, `Arrow` |
| **Overlays & Toasts** | `Dialog`, `AlertDialog`, `Sheet`, `Drawer`, `Popover`, `Tooltip`, `HoverCard`, `ToastViewport` | `Trigger`, `PopoverAnchor`, `Content`, `Close`, `SafeAction`, `AuthoredClose`, `Handle`, `DrawerViewport`, `Arrow`, `OverlayTitle`, `OverlayDescription`, `Item`, `Message`, `ToastAction`, `ToastDismiss` |
| **Game / Interactive** | `Typewriter`, `SlotTransfer` | `Text`, `Advance`, `SkipLabel`, `ContinueLabel`, `Slot` |

---

## 3. Intentional Firewall Exclusions (CSS Features Fret Does NOT Have)

These are **permanently rejected** by Fret's `O(1)` single-node style & zero-reflow architecture (`docs/ui-semantics-matrix.md`). Always use the Fret-idiomatic pattern on the right (see [dsl-patterns.md](dsl-patterns.md)):

| Rejected CSS Feature | Idiomatic `@fret(1)` Equivalent |
|---|---|
| Ancestor / sibling selectors (`>`, `+`, `~`) | Intra-component `&handle.<state>`, same-tree `@state_scope`, or `@item_group` (`.first_item`/`.last_item`) |
| `:has(...)` (e.g., `:has([data-slot=card-footer])`) | Explicit named `slot` + `has_slot(footer)` (`AppComponent`-only), lightweight `context`, or `@item_group` `.last_item` |
| Synthetic `::before` / `::after` pseudo-elements | Multi-shadow `BoxShadow[]` + `bg_clip` on `SdfQuad`, or an explicit lightweight `frame(a11y: .decorative, hit: .none)` inside a `stack` |
| Layout-property CSS transitions (`transition: height`) | Tier 2 `@flip(mode: .redraw)` for target-box shifts; Tier 3 controller `Reveal` for sibling-pushing collapses |
| Global class cascades / `!important` | Composed pure-static `skin: [SurfaceSkin(v), SizeSkin(s)]` (`E416` deduplicates shared discrete args & pins constants to cardinality 1) + explicit 3-tier `when`/`else when` + `@theme(apply:, patch:)` |

---

## 4. Zero-Recompile Verification & Inspection Tooling

- **Static & schema**:
  - `fret docs headless` / `fret docs headless::<Controller>` / `fret docs headless::<Controller>::<Role>` — live controller index, props, roles, and events (`fret docs <symbol> --entry <file.fret> --component <name>` for `.fret` symbols)
  - `fret fmt --check <file>` — canonical formatting
  - `fret check <pkg> --deny-warnings` — full Arena HIR + post-LUT `hir_lint`
  - `fret semver-check <pkg> --baseline <json>` — Mod part & token ABI safety
- **Real-GPU live preview (no Rust rebuild when editing `.fret`)**:
  - `fret preview <preview.fret> --entry <Entry> --package "@fret_ui/app=<path>" --package "@fret_ui/icons=<path>" --backend gpu --theme light|dark|high-contrast [--rtl] [--text-scale 2.0] [--focus <key>] --check --oracle --out <png>` (note: `fret preview` uses `--entry <ComponentName>`, not `--component`)
- **Full Rust test oracles**:
  - `parity` (`kits/fret-ui-assets`) — byte-for-byte mirror & embedded asset check
  - `craft_oracle` — `TemporalCraftOracle`, `SingleFocusOracle`, `HostInputOracle`, `InteractiveStorySweep`
  - `completeness_matrix` — optical contrast, concentric corners, stress tests
  - `gpu_goldens` & `ux_ratchets` — real-GPU 3-state feedback, pill polarity, clearance, filmstrips
