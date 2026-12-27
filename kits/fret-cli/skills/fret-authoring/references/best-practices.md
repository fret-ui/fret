# `@fret(1)` Layout & Modern Component Best Practices

This reference is the authoritative playbook for writing and rewriting `.fret` packages and components across `@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, and `@fret_ui/hud`. Every pattern aligns with the frozen `@fret(1)` language specification (`docs/fret-language-spec.md`), package & ABI v1 specification (`docs/fret-pkg-abi-spec.md`), encapsulated single-pass Taffy layout bridge, `fret-base` headless controllers, and the built-in compiler lint / preview oracle suite.

---

## 1. Layout Constitution (7 Topologies, Single-Slot `Size`, Overlays & Queries)

### Choose the Right Flat Container Primitive
Avoid React/HTML-style wrapper stacks (`div` inside `div`). Extra wrapper nodes bloat per-node memory and knock simple cards/buttons off the `fs_simple` GPU fast path.

| Layout need | Preferred primitive | Avoid |
| --- | --- | --- |
| Horizontal linear strip (auto-reverses in RTL) | `row` | Nested horizontal wrappers |
| Vertical stack | `col` | Faking vertical flow with non-vertical primitives |
| Wrapping horizontal/vertical chips or tool palettes | `flow` | Manual row chunking in host state |
| Aligned 2D columns / key-value forms / dense grids | `grid(cols: [minmax(110dp, 180dp), 1fr])` | Parallel `row` trees trying to fake column alignment |
| Overlapping visual layers (focus overlays, badges, canvas + HUD) | `stack` | Manual absolute coordinates everywhere |
| Single-child styled / clipped frame | `frame` | Wrapping a single child in a full flex `row`/`col` |
| Scrollable viewport | `scroll_view` | Putting scroll properties on non-scrolling primitives |
| Variable-height masonry cards | `grid_lanes(cols: [1fr, 1fr])` | Padding every card to the tallest one |
| Transparent semantic / conditional wrapper | `display: .contents` | Adding an extra layout box just to group children |

### Single-Slot `Size` Algebra & Overflow Hygiene
`@fret(1)` replaces competing CSS `min-width`/`width`/`max-width`/`flex-grow`/`flex-shrink` with one `w` slot and one `h` slot per node:

- **Use `w: 1fr` (or `clamp(min, 1fr, max)`) for flexible / truncating children** inside `row` and `grid`. In Fret's Taffy projection, `1fr` natively maps to a zero-minimum flexible track (`minmax(0, 1fr)`), so text with `truncate: true` shrinks cleanly without overflowing its parent. Avoid combining `truncate: true` with inline margins that squeeze siblings (`truncate_with_inline_margin`).
- **Keep icons, badges, keycap hints, dividers, and headers at explicit `dp` or `.fit`** so long sibling labels never crush them.
- **Never put `.fill` or `1fr` directly inside a `.fit` container without a minimum** (`empty_stretch_in_fit`), and **never put `scroll_view` inside an unconstrained `.fit` parent** (`unbounded_scroll_viewport`).
- **Bound popup lists elastically**: attach both `@portal(to: &host)` and `@anchor_to(&trigger, placement: .bottom_start, collision: .flip_shift)` to the overlay node (`@anchor_to` requires co-located `@portal` per `E310`). Because `.flip_shift` handles collision placement without constraining height on its own, give the popup or its inner `scroll_view` a definite/clamped height bound (e.g., `h: clamp(0dp, .fit, 320dp)` on the container with a bounded inner `scroll_view`) so short lists hug their content and long lists scroll internally to the last enabled item.
- **Never overconstrain `aspect_ratio`**: when setting `aspect_ratio`, leave the derived axis at `.auto` (`aspect_ratio_overconstrained`). Fret locks both axes deterministically so `aspect_ratio` never reverse-inflates its parent.
- **Use `split_scope` + `w: .split_lead` for aligned Studio inspectors**: configure an outer panel with `split_scope: { ratio: lead_ratio, min: 120dp, max: 320dp }` and mark label columns `w: .split_lead` instead of hardcoding magic label widths. Always supply both `min` and `max` (`split_scope_unbounded_lead`).
- **Use `@container` for local responsive layouts**: attach `@container(...)` to size-providing parents (avoid mutating the container's own sizing inside its own breakpoint rule).

### Responsive 2× Text Scaling (WCAG 1.4.4), Rendered-Host Typography, Safe Leaf Defaults & Concentric Geometry
- **Rely on rendered-host typography inheritance**: `NodeTypographySlots` (`8 B/node`: `color`, `font_size`, `line_height`, `font_family`, `font_weight`, `letter_spacing`, `text_align`, `font_style`, `font_numeric`, `lang`, `overflow_wrap`) propagates along the **rendered slot host parent** (resetting to `theme_baseline` at `@portal` roots), while `@theme`, `context`, and `Secret<U>` stay strictly lexical. Use `.inherit` and `.transparent` ink sentinels inside inverted slot hosts (`Tooltip`, High Contrast pills) so post-LUT `SlotSurfaceContract` verifies contrast against the real host backdrop.
- **Safe leaf defaults**: `text` and `rich_text` default to `selectable: false` (set `selectable: true` only on copyable diagnostics, IDs, coordinates, logs, and code); `icon` defaults to `a11y: .decorative` when `a11y_label` is omitted; `icon` and `image` without pointer `on` handlers resolve `HitMode::Auto -> .none`.
- **Scalable typography**: declare UI font sizes in `rem` tokens and pair them with typed `RatioScale` line heights (`line_height: 1.4x`, never string `"1.4x"` or fixed `px` line heights).
- **Elastic row height**: never lock single-line controls, scrub handles, or badges holding `rem` text to a rigid `h: 24dp`. Use `h: clamp(24dp, .fit, 64dp)` (or direct `Length` math `h: 0.875rem * 1.4 + 8dp` — there is no `calc(...)` function) so 1× layout stays pixel-exact while 2× text scale expands cleanly without clipping glyphs or collapsing sibling tracks.
- **Single-edge hairline dividers**: prefer `border_width` / single-edge borders (physically snapped at DPR) over extra 1px dummy nodes.
- **Paint-domain concentric corner radii & pure `@item_group`**: prefer `radius: .concentric` (or `radius: .parent_radius`, optionally combined with per-corner overrides like `radius_start: 4dp`) and logical edge-pair radii (`radius_start`, `radius_end`, `radius_top`, `radius_bottom`) instead of hand-subtracting nested corner radii. `.concentric` computes `max(0, parent_corner - min(border_h + pad_h, border_v + pad_v))` per corner in a `16 B` preorder paint stack without touching Taffy layout. For joined strips (`ButtonGroup`, `ToggleGroup`), attach pure `@item_group` to drive `.first_item` and `.last_item` corners with zero implicit negative margins or z-index mutations.

### RTL Logical Edges & Single-Pass `@portal` / `@anchor_to`
- Default to logical edges (`pad_start`/`pad_end`, `text_align: .start`, logical radii). Packages declaring RTL locales can enable `physical_edge_in_rtl_project` in `fret.toml [lints]` to catch accidental physical left/right offsets.
- Explicitly pin `direction: .ltr` on **physical-order islands** that must never mirror in RTL: time digits (`HH : MM : SS`), numeric coordinates, code/file paths, and physical gamepad clusters (`LT`/`RT`, `X`/`B`).
- Never flip an RTL icon twice: pick either automatic RTL mirroring or an explicit `when .rtl` rule, never both.
- For panel-scoped modals, popovers, or split-screen HUD layers, pair `@portal_host(space: .local, clip: .panel, modal: .local)` on the host surface with `@portal(to: &host)` and `@anchor_to(&trigger, placement: .bottom_start, collision: .flip_shift)`. Assign `@input_seat(.hud)` on seat-scoped hosts so disconnecting a seat retires only that seat's layers.

### Runnable Layout Exemplar (`split_scope` + `rem`/`1.4x` + RTL Physical Island)

```fret
@fret(1)

tokens InspectorCardTokens as card {
    surface {
        panel: Color = #181c24
        badge: Color = #243045
        field: Color = #212733
    }
    border {
        axis_x: Color = #ef4444
    }
    text {
        primary: Color = #f1f5f9
        secondary: Color = #94a3b8
        value: Color = #e2e8f0
        badge: Color = #93c5fd
    }
    radius {
        sm: Length = 4dp
        md: Length = 8dp
    }
    font {
        sm: Length = 0.75rem
        body: Length = 0.875rem
    }
}

export component InspectorCard() {
    state lead_ratio: Ratio = 0.36

    col(
        w: 360dp,
        h: 240dp,
        pad: 12dp,
        gap: 8dp,
        bg: $card.surface.panel,
        radius: $card.radius.md,
        color: $card.text.primary,
        font_size: $card.font.body,
        line_height: 1.4x,
    ) {
        row(w: 1fr, pad_bottom: 6dp, gap: 8dp, align_y: .center, align_x: .space_between) {
            text("Transform", w: 1fr, truncate: true)
            frame(
                h: clamp(20dp, .fit, 36dp),
                pad_x: 6dp,
                bg: $card.surface.badge,
                radius: $card.radius.sm,
                color: $card.text.badge,
                font_size: $card.font.sm,
                line_height: 1.3x,
            ) {
                text("LOCAL")
            }
        }

        col(
            w: 1fr,
            h: 1fr,
            gap: 6dp,
            split_scope: { ratio: lead_ratio, min: 96dp, max: 180dp },
        ) {
            row(w: 1fr, gap: 8dp, align_y: .center) {
                text(
                    "Position X",
                    w: .split_lead,
                    color: $card.text.secondary,
                    truncate: true,
                )
                row(
                    w: 1fr,
                    h: clamp(24dp, .fit, 48dp),
                    pad_x: 8dp,
                    align_y: .center,
                    bg: $card.surface.field,
                    radius: .concentric,
                    border: { width: 1dp, color: $card.border.axis_x },
                    direction: .ltr,
                ) {
                    text("-4.182 m", w: 1fr, color: $card.text.value, selectable: true)
                }
            }
        }
    }
}
```

---

## 2. CVA `match` Skins, 3-Tier Cascade, `state_scope`, `@theme(patch:)` & Motion Discipline

### Pure-Static Skins, CVA `match` & 3-Tier Layer 3 Precedence
Fret has **zero CSS selectors, zero cascade layers, and zero `@style-facts`**. Every visual rule evaluates in `O(1)` against one node:

- Factor reusable visual styles into `export skin Name(variant: MyEnum = .Default) { ... }` using exhaustive CVA `match` (including tuple variants like `match (tone, size) { ... }`, `E213` on missing arms) and `when` / `else when` / `else` ladders compiled into flat static ROM LUTs (`<= 64` discrete variants, `<= 512` specialized entries after constant-false pruning).
- Express state changes over the **widened 24-bit `u32` `PseudoStateMask`** (including `.first_item` / `.last_item` from `@item_group`) plus `.rtl`, `.high_contrast`, and `.reduced_motion`:
  - **Tier 3.1**: Regular model and transient interactive states (`.hover`, `.pressed`, `.focused`, `.focus_visible`, `.dragging`, `.drop_target`, etc.) — automatically gated with `auto_disabled_gate` (`&& !.disabled`) whenever `.disabled` is not named, while structural `.rtl`/`.first_item`/`.last_item` rules stay ungated;
  - **Tier 3.2**: Explicit `.disabled` rules (including `when .disabled && .focus_visible` for focusable `aria-disabled` controls such as loading buttons or roving disabled items);
  - **Tier 3.3**: Accessibility preference overrides (`.high_contrast`, `.reduced_motion`).
- Read parent/enclosing states explicitly with intra-component `&handle.<state>` or cross-component same-tree `state_scope <name>` (`when scope::<name>.hover`) without collapsing parent hover and self hover; crossing `@portal` emits `E310`.
- Never mirror transient visual state (`hovered`, `focused`, animation progress) into `extern` / `DataStore`.

### State-Indicator Preservation, Focus-Ring Integrity & Tactile Motion
- **State-indicator preservation**: `.hover` must never overwrite `.focus_visible`, `.selected`, `.checked`, or `.dragging` cues. Guard or layer selection explicitly (`when chosen { ... }` after `.hover`, or use `else when` ladders) so every active state stays legible across Light, Dark, and High Contrast.
- **Instant tactile press**: because `@transition` deduplicates per `prop:`, apply `@transition(prop: <changed_prop>, duration: 0ms, curve: .linear)` in `when .pressed` (placed before `else when .hover` so pointer press wins over hover) to each animated property that actually changes on press (e.g., `.bg`, `.border_color`, or `.transform`); keep hover/border/thumb micro-transitions at `80ms`–`120ms` `.ease_out`.
- **Focus-ring contrast**:
  - In `@fret_ui/app`, prefer outward focus rings with >= 3:1 contrast against both surface and accent fills so `clip_children` never slices them.
  - In `@fret_ui/studio`, use physically snapped inset borders inside dense rows; for opaque canvas widgets (`NodeGraph`, `TimelineEditor`), place the focus indicator as a sibling overlay *after* the canvas in a `stack`.
- **`@theme(apply: ...)` and pure-static `@theme(patch: { ... })`**: define one canonical `export tokens ...` schema and derive `export theme light for ...`, `export theme high_contrast for ... @high_contrast` overrides. Apply `@theme(apply: ...)` and/or pure-static `@theme(patch: { $Ui.surface.panel: #1b2029 })` (`ConstExpr` and static user `$Token` RHS only -> `E413`; deduplicated in `0x11 ThemePatchTable`, `0 B/node` runtime cost; rejected in Mods -> `E507`). Keep high-frequency subtrees on paint/color token overrides so `@theme` stays layout-free (`theme_geom_invalidation_hotspot`).
- **120 Hz HUD motion & exiting snapshots**:
  - Drive enter/exit overlays with `keyframes` / `choreography` `phase: .enter` / `phase: .exit` (paint/transform/composite only on exit; layout animation on exit is a compile error `E212`).
  - Keep `phase: .exit` animations brisk (`<= 260ms` UX target) so detached exiting snapshots release exclusive pool slots promptly; the compiler lint `exit_snapshot_long_duration` warns when total exit duration (including `delay`, `iterations`, or choreography offset) exceeds `500ms`.
  - Honor `$env.prefers_reduced_motion` (automatic engine fast-forward); reserve `reduced_motion: .keep` strictly for first-party gameplay readouts (e.g., cast bars, QTE rings) — `@mod override` always obeys reduced motion.
  - Avoid building dynamic gradients inside repeated `for` loops (`hot_list_dynamic_gradient`); prefer static token inks or shared skin gradients.

---

## 3. 50-Controller `@wire`, Three-State `inout`, Symmetric Forwarding, `Secret<T>` & Mod/ABI Hygiene

### Headless Controllers, `@wire` Separation & Typed Prelude Enums
- **Single source of truth & nominal `@wire` separation**: bind headless controller roots with `wraps headless::<Controller>`, exported compound sub-primitives with `wraps headless::<Controller>::<Role>`, and internal nodes with `@wire(headless::<Controller>::<Role>)` (`2 B` ROM `WireAttachment` across all 50 built-in controllers, `0 B/node` RAM). Reserve `as [export] part` strictly for visual skinning and `@mod override` — runtime controllers never inspect visual `part` names. When a caller overrides a slot fallback that carried `@wire` (for example `fill viewport` in `ScrollArea`), re-attach explicit `@wire(headless::ScrollArea::Viewport)` on the replacement node; cross-component `slot_controllers` checks reject mismatched wires inside slot fills with `E205`.
- **Typed Prelude enums**: pass closed Prelude dot-enums (`.horizontal`, `.vertical`, `.always`, `.hover`, `.scrolling`, `.push`, `.manual`, `.automatic`, `.keep`, `.release`, `.destroy`, `.single`, `.multiple`, `.modal`, `.inline`, `.embedded`, etc.) to built-in headless controller props; legacy string literals emit `E205`.
- **Three-state `inout` ownership**:
  - `inout x: T` — required controlled port (`<=> PlaceExpr` only; `= expr` emits `E414`);
  - `inout? x: T` — zero-slot optional pure relay (`<=>?`; `= expr` emits `E414`; `Bool?` does not coerce to `Bool`; guard reads with `is_provided(x)` -> `E415`);
  - `inout x: T = state(expr)` — explicit local uncontrolled backing slot (bare `inout x: T = expr` emits `E414`; static initializer only -> `E413`; preserves `using .change | .blur | .enter` commit policies).
- **Symmetric forwarding & disjoint `...root<...>` partitions**: forward public visual parts, slots, and events explicitly with `export part { a, b = c }`, `export slot` / `export slot { a, b = c }`, `export on { e, a = b }` (wildcard `*` forbidden), and `fill [inner] => slot [outer]`. Use standard capability aliases `Props<Surface>` (`Layout | Paint | Composite | Typography | Transform | Motion`) and `Props<Control>` (`Surface | A11y | Hit`), and partition caller capabilities cleanly across multiple sites via disjoint, path-complete `...root<Layout - pad, Paint, Motion>` + `...root<Typography, A11y>` spreads (`E411` on missing/overlapping caps).
- **Stable retained identity**: key eager dynamic loops with stable `RowKey` (`for item in items key item.id`); never bake selection state or list index into `key ...`, or toggling selection destroys focus, IME sessions, and active transitions. Virtualized `@virtual(...)` loops obtain stable keys directly from their `VirtualAdapter<T>` and do not take a `key` clause.
- **Pure helpers**: move formatting, clamping, and derived labels into pure module `fn` / `const` / `let` bindings (`f"{value:.2}"` — `:.N` precision `0..=18` is valid only on `Number | Ratio` and their `Secret` wraps, `E210`).

### Two-Level `Secret<T>` Firewall
- **Wrap sensitive fields, not whole structs**: prefer `struct Credentials { username: String, password: Secret<String> }` over `Secret<Credentials>` (`overbroad_secret_struct`). Nested `Secret<Secret<T>>` is forbidden (`E506`).
- **Never branch on or leak `Secret<U>`**: outer-secret values (including `Secret<T?>`) cannot drive `if`, `match`, `when`, `??`, public `emit`, or writes to public `extern` state (`E501`). Use branchless `?.` projection on `Secret<T?>` (`sec_opt?.field`), and reserve `??` (with automatic secret promotion of public fallbacks) for **public outer optionals** such as `Secret<String>?`.
- **Lock secret text geometry & dual-axis clipping**: any `text`, `rich_text`, or `wraps` secret input bound to `Secret<...>` must statically prove extrinsic `w`, satisfy a constant-height bound (`truncate: true`, `max_lines: 1`, constant single-line input height, or explicit extrinsic `h` — mandatory for multi-line `max_lines >= 2`), and enforce dual-axis clipping so secret length or line count can never leak through sibling layout or overflow bounds.

### Runnable Controlled-Port & `Secret<T>` Exemplar

```fret
@fret(1)

export enum PillTone { Neutral, Accent }

export struct OptionItem {
    id: RowKey
    label: String
    disabled: Bool
}

export struct AccountDraft {
    username: String
    api_token: Secret<String>
}

tokens OptionStackTokens as opt {
    surface {
        panel: Color = #0f172a
        row: Color = #1e293b
        hover: Color = #273449
        selected: Color = #1d4ed8
        pressed: Color = #1e40af
    }
    border {
        subtle: Color = #334155
        accent: Color = #3b82f6
        selected: Color = #60a5fa
        focus: Color = #93c5fd
    }
    text {
        primary: Color = #f8fafc
    }
    radius {
        sm: Length = 6dp
    }
    font {
        body: Length = 0.875rem
    }
    motion {
        fast: Duration = 80ms
    }
}

export skin OptionRowSkin(tone: PillTone = .Neutral, chosen: Bool = false) {
    h: clamp(28dp, .fit, 56dp)
    pad_x: 10dp
    gap: 8dp
    radius: $opt.radius.sm
    border: { width: 1dp, color: $opt.border.subtle }
    bg: $opt.surface.row
    match tone {
        .Neutral => {},
        .Accent => { border_color: $opt.border.accent },
    }
    @transition(prop: .bg, duration: $opt.motion.fast, curve: .ease_out)
    when .hover {
        bg: $opt.surface.hover
    }
    when chosen {
        bg: $opt.surface.selected
        border_color: $opt.border.selected
        when .hover {
            bg: $opt.surface.selected
        }
    }
    when .pressed {
        bg: $opt.surface.pressed
        @transition(prop: .bg, duration: 0ms, curve: .linear)
    }
    when .focus_visible {
        border_color: $opt.border.focus
    }
    when .disabled {
        opacity: 0.45
    }
}

fn option_aria(label: String, chosen: Bool) -> String {
    chosen ? f"{label} (selected)" : label
}

component OptionButton(item: OptionItem, tone: PillTone, chosen: Bool) wraps headless::Button {
    event choose()
    row(
        w: .fill,
        align_y: .center,
        skin: OptionRowSkin(tone: tone, chosen: chosen),
        disabled: item.disabled,
        a11y_label: option_aria(item.label, chosen),
    ) @wire(headless::Button::Trigger) as export part trigger: Skin<Paint> {
        on press => emit self::choose()
        text(item.label, w: 1fr, truncate: true)
    }
}

export component OptionStackDemo() {
    state active_key: RowKey = 1u64
    state draft: AccountDraft = { username: "ada", api_token: "tok-demo" }
    OptionStack(
        items: [
            { id: 1u64, label: "Primary", disabled: false },
            { id: 2u64, label: "Archive", disabled: true },
            { id: 3u64, label: "Secondary", disabled: false },
        ],
        draft: draft,
        active_key <=> active_key,
        tone: .Accent,
    )
}

export component OptionStack(
    items: List<OptionItem>,
    draft: AccountDraft,
    inout active_key: RowKey,
    tone: PillTone = .Neutral,
) {
    col(
        w: 320dp,
        pad: 8dp,
        gap: 6dp,
        bg: $opt.surface.panel,
        color: $opt.text.primary,
        font_size: $opt.font.body,
        line_height: 1.4x,
    ) {
        row(w: 1fr, gap: 8dp, align_y: .center) {
            text(draft.username, w: 100dp, truncate: true, selectable: true)
            // Extrinsic fixed box + clipping prevents secret length from affecting sibling layout.
            row(w: 180dp, h: 1.75rem, align_y: .center) {
                text(draft.api_token, w: 100%, truncate: true)
            }
        }
        for item in items key item.id {
            OptionButton(item: item, tone: tone, chosen: active_key == item.id) {
                on choose => emit write_intent(active_key, item.id)
            }
        }
    }
}
```

### Package Manifests (`fret.toml`), `[lints]` & Mod Compatibility
- Root every package with exact lowercase `fret.toml` (`role = "library" | "app" | "mod"`). Libraries cannot export public `extern`/`action` bindings (`E109`); Mods cannot declare `Secret` types, `@wire`, `state_scope`, `@item_group`, `@theme(patch:)`, `0x0F..=0x11` sections, or escape `MountProfile` budgets (`E507` / `E610`).
- Configure team-wide rules via `[workspace.lints]` and per-package overrides in `[lints]` (`allow | warn | deny | forbid`, optional `priority`). Hard errors `E1xx`–`E6xx` can never be weakened.
- Treat `as export part <name>: Skin<...>` and exported `tokens` (including `DiscreteEnum` token schemas) as public Mod ABI, checked before release by `fret_compiler::diff_app_abi` (`fret semver-check`):
  - `mod_breaking_part_removed`: removing or renaming an `export part` (at mount, any Mod that actually overrides that removed part degrades via `W601` graceful skip).
  - `mod_breaking_cap_narrowed`: narrowing a part's capability mask (at mount, any Mod whose override requires a removed capability triggers `W602` whole-Mod rollback).
  - `mod_breaking_token_abi`: removing or retyping an exported token or its `DiscreteEnum` token ABI (at mount, any Mod importing that token triggers `E612` whole-Mod rollback).

---

## 4. Fret ≠ CSS/HTML Hard Divergences (Top Traps to Avoid)

| Trap | Why it breaks in `@fret(1)` | Required pattern | Guard |
| --- | --- | --- | --- |
| Writing CSS selectors, `style (.cls)`, `layer`, or `@style-facts` | Legacy CSS syntax does not exist in `@fret(1)` | Use pure-static `skin` with CVA `match` + 3-tier `when`/`else when` + `@theme` | `E101` |
| Relying on `as part` for headless controller wiring or passing string headless enums | Controller behavior is strictly decoupled from visual `as export part`; built-in headless enums are typed Prelude dot-enums | Use `@wire(headless::<Controller>::<Role>)` / `wraps headless::<Controller>::<Role>` and Prelude dot-enums (`.horizontal`, `.automatic`, `.always`) | `E205` |
| Writing bare `inout x: T = default` or initializing `inout?` | Bare `inout = expr` is forbidden; `inout?` is a zero-slot pure relay | Use `inout x: T` (required `<=>`), `inout? x: T` (zero-slot relay `<=>?`), or `inout x: T = state(expr)` (explicit local state) | `E414` |
| Crossing `@portal` with `state_scope` or reading peer handles | `state_scope` and `&handle.<state>` bind in `O(1)` strictly within the same non-portal ancestor tree | Declare `state_scope <name>` on a non-portal ancestor inside the same tree | `E310` |
| Using `visible: false` / `display: .none` when only hiding from screen readers (or vice versa) | `visible: false` hides painting; screen-reader hiding is orthogonal | Use `a11y: .decorative` (default on `icon` without `a11y_label`) for visible chrome; use `visible: false` / `display: .none` to hide visuals | Spec §3.2 |
| Combining `min-width` / `width` / `max-width` or `flex-direction` | `@fret(1)` has single-slot `w`/`h` and explicit topology primitives | Pick `row`/`col`/`flow`/`grid`/`grid_lanes`/`stack`/`frame` and single-slot `w: clamp(min, val, max)` or `w: 1fr` | `E101`, `layout` lints |
| Putting `1fr`/`.fill` or `scroll_view` directly inside `.fit` | Unconstrained parent collapses or yields zero scroll range | Give the parent a definite or clamped axis (`h: clamp(0dp, .fit, 320dp)` or `h: 1fr`) | `empty_stretch_in_fit`, `unbounded_scroll_viewport` |
| Leaving `Secret<String>` text/rich_text with intrinsic `.fit` sizing | Secret length or line count leaks through layout geometry | Prove extrinsic `w`, use single-line `truncate: true` or explicit extrinsic `h` (for multi-line), with dual-axis clipping | `E501` |
| Publishing duplicate interactive roles on wrapper + wrapped control | Causes double announcements and duplicate Tab stops | Use `wraps headless::<Control>` + `@wire(...)`, avoid redundant `role`, and keep one focus owner | `redundant_accessible_role` |
| Dynamic gradients inside `for` loops or long `phase: .exit` animations | Exhausts `dynamic_gradient_slots` or holds detached exiting snapshots too long | Hoist static token/skin gradients and keep exit tracks brisk (`<= 260ms` UX target; lint warns `> 500ms` total) | `hot_list_dynamic_gradient`, `exit_snapshot_long_duration` |
| Formatting integers/strings with `:.2` in `f"..."` | Precision specifiers `:.N` (`0..=18`) apply strictly to `Number \| Ratio` (and their `Secret` wraps) | Pass `Number` or `Ratio` to `:.N`, or omit precision for `Int`/`u64`/`String` | `E210` |
| Narrowing `export part` caps or retyping exported `tokens` in an App minor release | Breaks loaded Mods that target the narrowed part or import the changed token (`W602` / `E612`) | Diff App ABI before release via `diff_app_abi` (`fret semver-check`) | `mod_compat` lints |

---

## 5. Pre-Ship Verification Checklist for Component Rewrites

1. **Format, lint & compile**: run `fret fmt <file>`, `fret check <file> --deny-warnings`, and `fret-compiler` package/ABI verification (`fret build` and `fret semver-check`).
2. **Preview & visual matrix**: `fret preview <file> --entry <Comp> --builtin --check --backend cpu --format json` across Light, Dark, High Contrast, RTL, and 2× text scale.
3. **Official registry parity & GPU goldens**: mirror every `registries/` edit byte-for-byte into `kits/fret-ui-assets/assets/` and pass `parity`, behavioral `registries` tests, and affected Metal GPU goldens (`pixel_goldens` / `dynamic_state_goldens`) with visual PNG inspection.

## Typed route stacks

Keep one `RouteHost` per stack and use `RouteBranches` for independent tabs. Project
`entry`, `route` and `can_back` together. The host supplies a fresh entry ID even for
a repeated push of the same payload. This standalone preview uses a default record.
In the app pass the projection from `extern readonly nav: Navigation = "settings.nav"`.

```fret
@fret(1)
export enum Route { Home, Profile(u64) }

export struct Navigation {
    entry: u64
    route: Route
    can_back: Bool
}

export component PageTitle(nav: Navigation = { entry: 1u64, route: .Home, can_back: false }) {
    col {
        for page in [nav] key page.entry {
            match page.route {
                .Home => { text("Home") }
                .Profile(id) => { text(f"Profile {id}", selectable: true) }
            }
        }
    }
}
```

Use `BackPolicy::Pop` for destructive Back and `History` for Forward support.
Advance `DraftRevision` even while dirty and keep guard receipts host-only. In a game,
bind `PauseMenuShell(dismiss_on_escape: !nav.can_back)` and dispatch Cancel once.
The [Pages recipe](recipes.md#4-typed-route-stack) shows typed actions and a shared
`@flip` key. Keep both endpoints in the same component instance and use a `Duration` token.

## Live surfaces

- Check `fret check --list-lints` and `fret check --explain fixed_height_text_leaf`. Deny `-D dead_press_on_primitive` in CI. Put fixed art geometry on a centered row and keep the text intrinsic.
- Use `corner_smoothing` for rounded silhouettes and `text_gradient` or `border_gradient` for local accents. Measure isolated `mask: .clip` and `mask: .invert` layers, `filter_blur` and `drop_shadow` at target resolution.
- Bound sibling fades with `@scroll_scope`. Read `scroll.can_scroll_x` / `scroll.can_scroll_y` before using `scroll.progress_x` / `scroll.progress_y` for paint. Null `scroll_bounce` restores defaults. For a hard stop use a complete record with `enabled: false`.
- Attach `@flip(duration: 140ms, mode: .redraw)` to a node outside `skin`. Keep enter, exit, keep, infinite and choreography off that node. With reduced motion the element snaps into place.
- Extract `t("option-label")` with `fret l10n extract src/main.fret --format json`. Route by package `domain` in `Localizer::format`. For generated interfaces coalesce `StreamingCompiler` snapshots, preserve handles across `reload_bundle_streaming` and require `finish()` before shipping.
