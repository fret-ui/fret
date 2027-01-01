# Idiomatic `@fret(1)` Component Design Patterns (Effective Fret)

Beyond writing syntax that compiles (`fret-authoring`), official `@fret_ui/*` modules serve as **best-practice reference exemplars** — the way `shadcn/ui` source serves frontend developers. Follow these architectural patterns when authoring or refactoring components.

---

## 1. Dual-Layer Composition: Compound Primitives + Zero-Duplication Facade

Expose composable `shadcn/ui` / Base UI primitives (`<Name>Root`, `<Name>Trigger`, `<Name>Header`, `<Name>Content`, `<Name>Footer`, `<Name>Item`) as the primary architecture. When also offering a data-driven or convenience facade (`Card`, `Dialog`, `Tabs`, `Accordion`), **delegate 100% to the compound primitives** using symmetric forwarding (`export part`, `export on`, `export slot`, `fill ... => slot`) — never copy-paste a second implementation.

```fret
// GOOD: Convenience facade delegates cleanly onto the compound primitive with zero duplicated layout.
export component Card(
    title: String = "",
    description: String = "",
    show_footer: Bool = true,
    ...root: Props<Layout, Paint, Typography, Motion, A11y>,
) {
    CardFrame(
        key: "card",
        title: title,
        description: description,
        show_footer: show_footer,
        ...root,
    ) {
        export part { root, body, header, title, footer }
        fill header => slot header
        fill => slot
        fill footer => slot footer
    }
}
```

---

## 2. Replacing CSS `:has(...)` & Group Selectors with Context, Named Slots & `@item_group`

`@fret(1)` omits `:has()`, `>`, `+`, and `~` to guarantee `O(1)` style evaluation and zero reflow. Express parent-child visual coordination cleanly using three idiomatic patterns:

1. **Lightweight `context` from Root to sub-primitives** (replaces Tailwind `group-data-[size=sm]`):
   - Root writes `provide card_size: size` / `provide tabs_variant: variant` / `provide dialog_role: role`.
   - Sub-primitives `consume` it automatically so callers never repeat `size: .Sm` on every child.
2. **Named optional `slot`s** (replaces `:has([data-slot=action])` / `:has(> svg)`):
   - Expose `slot prefix`, `slot suffix`, `slot action`, `slot header`, `slot footer` with sensible default fallbacks, forwarded via `export slot { prefix, suffix }` (same-name) or `fill [inner] => slot [outer]` (renaming, custom fallback override, or named-to-default `fill accessories => slot` where bare RHS `slot` always denotes the unnamed default slot).
3. **Pure `@item_group` + `.concentric` for flush ends & joined strips** (replaces `:first-child` / `:last-child` / `:has([data-slot=card-footer]):pb-0`):

```fret
// CardRoot attaches @item_group so CardFooter automatically seats flush as the last item
// whether passed as a direct child or via `fill footer`, while cards without a footer keep full bottom padding.
export component CardRoot(
    size: CardSize = .Default,
    ...root: Props<Layout, Paint, Typography, Motion, A11y>,
) {
    col(w: 100%, skin: CardRootSkin(size: size), ...root)
        @item_group
        as export part card_root: Skin<Paint, Typography> {
        provide card_size: size
        slot
        slot footer
    }
}

skin CardFooterSkin(size: CardSize = .Default, bordered: Bool = true) {
    let spacing = card_spacing(size)
    pad: spacing
    gap: $AppTokens.space.sm
    bg: $AppTokens.surface.muted_subtle
    when bordered {
        border_top: { width: 1px, color: $AppTokens.border.subtle }
        when .high_contrast { border_top: { width: 1px, color: $AppTokens.border.strong } }
    }
    when .last_item {
        margin_bottom: 0dp - spacing
        radius: .concentric
        radius_top: 0dp
    }
}
```

4. **Structural slot presence via `has_slot(...)`**:
   - Inside any component body, use `has_slot(footer)` (named slot) or `has_slot()` (default slot) to collapse wrapper chrome or omit empty dividers when a caller omits a slot or passes an empty `fill footer {}` — recursively tracking `fill footer => slot footer` relays with `0 B` steady-state overhead:
   ```fret
   if show_footer && has_slot(footer) {
       flow(dir: .row, wrap: true, gap: $AppTokens.space.sm, align_y: .center, distribute: .end)
           as export part footer: Skin<Layout, Paint> {
           slot footer
       }
   }
   ```
   - `has_slot(...)` is `AppComponent`-only (`OP_HAS_SLOT = 0x25`, public `Bool`); pass it as a `Bool` param into a `skin` when styling depends on slot presence.

5. **Native inherited text decoration (`text_decoration*`)**:
   - Use native `text_decoration` (`.none | .underline | .line_through | .overline`), `text_decoration_style` (`.solid | .wavy | .dotted | .dashed`), `text_decoration_color`, `text_decoration_thickness`, and `text_underline_offset` directly in container skins (such as `ButtonSurfaceSkin` for `.Link`) — they inherit sparsely to descendant `text(...)` leaves and stop at `typography_boundary: .reset`, eliminating `border_bottom` hacks.

---

## 3. Orthogonal CVA Skins & 3-Tier State Ladders

Keep styling modular, readable, and inside the compiler's `<= 64` LUT variant budget:

- **Factor orthogonal concerns into composable skins**:
  - `SurfaceSkin(variant)` — background, border, ink, hover/pressed/selected/disabled states
  - `SizeSkin(size)` — height clamp, padding, gap, radius, typography scale
  - `MotionSkin` / `ChromeSkin` — shared reusable transitions, focus rings, close buttons (kept in dedicated internal modules like `chrome.fret` and `overlay_motion.fret`, NEVER stuffed into `button.fret` where 40 unrelated files import them).
- **Use CVA `match` + 3-tier `when`/`else when` ladders**:
  - Tier 3.1: `when .pressed { ... } else when .hover { ... }` (`auto_disabled_gate` automatically excludes `.disabled`).
  - Tier 3.2: explicit `when .disabled { ... }` and `when .disabled && .focus_visible { ... }` for focusable `aria-disabled` controls.
  - Tier 3.3: `when .high_contrast { ... }` / `when .reduced_motion { ... }`.
- **Keep skin lists compact (`E416`) & parameterize rather than duplicate**: Multiple skins attached to one node (`skin: [SurfaceSkin(variant), SizeSkin(size), JoinedSkin(variant)]`) deduplicate shared discrete argument expressions (`variant`) and count compile-time constants (`.Primary`, `true`, `null`) as cardinality `1`, keeping orthogonal CVA composition comfortably inside the `64`-variant budget. Parameterize skins with runtime `Color`/`Length` inputs (e.g., `seam_color`, `track_size`) rather than copy-pasting variant skins, and `export skin` primary chrome skins (`ScrollTrackSkin`, `ScrollThumbSkin`, etc.) alongside `Skin<Paint, Motion>` part grants so downstream themes and mods can compose or override them cleanly.
- **True circular pills, avatars, and scroll thumbs**: Whenever a surface uses `radii::radius_pill()`, explicitly set `corner_smoothing: 0.0` in its skin (otherwise inherited `0.6` squircle smoothing squares off circular radii).
- **Conditional `.transparent` & composite loop keys**: Use `.transparent` directly inside conditional color/paint expressions (`bg: muted ? .transparent : $AppTokens.surface.card`), and in `for (item, idx) in items` loops use composite keys that include item identity (`key: f"{item}#{idx}"`) rather than bare positional indices (`idx` / `f"{idx}"`).
- **Branched single-root `...root` forwarding**: When a component dispatches between mutually-exclusive single-root implementations via `if/else` or `match`, forward `...root` directly to each branch root (`if hold_ms > 0 { HoldButton(..., ...root) } else { PressButton(..., ...root) }`) instead of adding a wrapper `frame` or `display: .contents`.
- **Inset container focus rings**: For scrollable or clipped containers that need an inner focus ring (`ScrollArea` viewport), use native `outline: { width: 2px, offset: -2px, color: ... }` directly on the container — negative-offset outlines paint after clipped children automatically.
- **Prefer `&handle.<state>` / `state_scope` over `@visual_from`**:
  - Inside one component: attach `row &trigger(...)` and read `when &trigger.checked { visible: false }` directly.
  - Across a child component in the same non-portal tree: attach `state_scope button_trigger` on the trigger and read `when scope::button_trigger.hover { ... }` inside `ButtonContent`.

---

## 4. Three-State `inout` Ownership, Symmetric Forwarding & `T20` Scroll Shells

1. **Compound Roots with optional control MUST use zero-slot `inout?` + `default_*` (`T1`)**:
   ```fret
   export component DialogRoot(
       inout? open: Bool,
       default_open: Bool = false,
       ...
   ) wraps headless::Dialog {
       event open_change(Bool)
       col(..., open <=>? open, default_open: default_open) {
           on open_change(open: next) => emit self::open_change(next)
           slot
       }
   }
   ```
   Never write `inout open: Bool = state(false)` on a compound Root — it shadows `default_open`!
2. **Forward every headless event (`T2`) and slot (`T3`)**:
   - Check `fret docs headless::<Controller>` and expose matching events via `export on { close, change }` or explicit typed relays.
   - Use `export slot` / `fill => slot` so omitted caller slots preserve default fallbacks.
3. **Partition outer/inner scroll-shell padding cleanly (`T20`)**:
   - Outer shell declares `...root: Props<Layout - pad, Paint, Typography, Transform, Motion, Composite, A11y>` in its **signature** (excluding `pad` automatically excludes all 8 built-in padding keys: `pad`, `padding`, `pad_x`, `pad_y`, `pad_top`, `pad_bottom`, `pad_start`, `pad_end`, so callers bind the explicit `pad: Length` param while `E412` rejects silently-dropped sibling keys like `pad_y`) and writes bare **`...root`** (whole spread, NOT `...root<Layout - pad, ...>`) on its single root node so caller `key:` forwards cleanly alongside the already-excluded grant!
   - Middle `scroll_view` has `pad: 0dp` (or `pad_x: pad` directly on `scroll_view` for pinned panels where tests assert `parent(body) == scroll_view`, zero `scroll_viewport_padded_outside` warning).
   - Inner scrolled `col` (when wrapping freeform content) owns `pad: pad` (e.g., `16dp`) so child borders and `3dp` focus halos never clip against the scroll seam at 125%/150% DPI.
4. **Keep interactive `row` wrappers inside `wraps headless::*` / `@wire(...)`**:
   - Never extract a clickable `row(..., on click => ...)` (such as an `attached: Bool` trigger/close face) into an un-wired helper component — `tools/check_boundaries.py` strictly forbids raw clickable `row`s outside a headless controller or `@wire(...)` part. Keep it directly inside the `wraps headless::<Controller>::<Role>` component, or reuse `Button` / `IconButton` / `button`.

---

## 5. Flat Elastic Layout & 2× Text-Scale Discipline

- **Choose the flattest container** (`row`, `col`, `flow`, `grid`, `stack`, `frame`) — avoid React-style `div`-inside-`div` nesting to stay on GPU `fs_simple`.
- **Single-line controls under `TextBoxTrim::Auto` MUST use `rem` vertical padding**:
  - Because cap-height trim keeps single-line text boxes tight around cap height, fixed `dp` `pad_y` (`2dp`/`4dp`) locks button heights at 2× text scale and lets descenders (`g`/`p`/`y`) touch borders.
  - Pair elastic `h: clamp($AppDensityTokens.control.height, .fit, 80dp)` with `pad_y: 0.375rem` (`0.25rem` for `Xs`/`Sm`): pixel-exact `24/28/32/36/40dp` at 1×, clean elastic growth with generous descender clearance at 2×!
- **Flexible text in bounded rows**: Use `w: 1fr` (with `truncate: true` or `overflow_wrap: .anywhere`) or `w: flex_fit(1)` to preserve intrinsic minimum width without collapsing inside `.fit` parents.
- **Logical RTL everywhere + explicit `.ltr` islands**: Use `pad_start`/`pad_end`, `margin_start`/`margin_end`, `text_align: .start`, `radius_start`/`radius_end`, `mirror_rtl: true`, and pin `direction: .ltr` on numbers, timestamps, code, coordinates, and keycap chords.

---

## 6. Three-Tier Motion & Quiescence Patterns

Select the lowest motion tier that expresses the interaction with zero per-frame layout reflow:

1. **Tier 1 (`@transition` / `@animation`)**:
   - Press detent: `InstantPressMotionSkin` (`0ms` engage on `.pressed`), `80ms–120ms` `.ease_out` hover/border, `1px` downward `translate_y` on non-popup/non-link buttons (`0ms` down, `120ms` ease-out release).
   - Overlays: `PopupMotionSkin` / `ModalMotionSkin` with `opacity >= 0.99` on enter (zero ghost bleed over dense content) and brisk `100ms–150ms` opacity+scale exit.
   - Inline visibility switches inside a fixed-size control (like `HoldButton`'s `hold_ready` overlay): toggle `visible: false -> true` instead of `display: .none -> .auto` to avoid layout width thrash.
2. **Tier 2 (`@flip(key: ..., duration: ..., curve: .spring(...), mode: .redraw)`)**:
   - Shared-element active indicators (`Tabs`, `SegmentedControl`), list reorders (`Sortable`), and self-contained box shifts. Always snap `duration: 0ms` under `$env.prefers_reduced_motion || $env.prefers_high_contrast || $AppTokens.contrast.high`.
3. **Tier 3 (Controller `Reveal`)**:
   - `Accordion`, `Collapsible`, `AppSidebar` — pass `reveal_duration: reduced_or_hc ? 0 : reveal_duration` and `overflow: .clip` on content so siblings glide smoothly without mid-flight text re-wrapping.
4. **Always verify settle**: Every finite motion MUST settle to `WakeDemand::Parked` with `0 B` steady-state allocations.
