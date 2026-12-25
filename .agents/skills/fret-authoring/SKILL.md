---
name: fret-authoring
description: Author, rewrite, format, and validate @fret(1) modules, fret.toml manifests, typed skins, layouts, tokens/themes, Secret fields, and Mod overrides against Fret's frozen v1 specifications and pinned control contracts.
---

# Fret `@fret(1)` Authoring & Best Practices

Start every module with `@fret(1)` as its first non-trivia line, rooted by an exact lowercase `fret.toml` (`E601`). Use `fret docs <symbol>` for live properties, ports, events, parts, and control contracts; use `fret check panel.fret --schema-json` for the pinned schema; pass `--builtin` when resolving official built-in UI packages (`@fret_ui/*`).

## Reference Map

- **[Layout & DSL best practices](references/best-practices.md)** — authoritative playbook for the 7 layout topologies (`row`/`col`/`flow`/`grid`/`grid_lanes`/`stack`/`frame`), single-slot `Size` algebra, `split_scope`, `@container`, `@anchor_to`, 2× scaling, RTL, pure-static `skin`, `@theme`, two-level `Secret<T>` firewall, `<=>`/`<=>?` ports, 120 Hz HUD motion, and Mod/SemVer boundaries.
- **[Frozen `@fret(1)` EBNF & manifest quick reference](references/ebnf-quickref.md)** — closed reserved words, 16 numeric units, 19 `@` directives, built-in types, and `fret.toml` `[lints]`.
- **[Complete App, Studio & Game HUD recipes](references/recipes.md)** — end-to-end runnable `@fret(1)` modules.
- **[Visual comparison workflow](references/figma-mcp-workflow.md)** — comparing design references with `fret preview --check` and `fret mcp`.

## Modern `@fret(1)` Idiomatic Exemplar

Every new or rewritten component should follow this shape: typed `tokens` + derived `theme for`, pure-static `skin` with `when` pseudo-state blocks (no CSS selectors, no `@style-facts`), 7 explicit layout topologies with single-slot `w`/`h` (`1fr`, `.fit`, `.fill`, `clamp(...)`), inherited typography (`rem` + `RatioScale` `1.4x`), explicit `as export part ...: Skin<...>` capability caps, and `...root: Props<...>`.

```fret
@fret(1)

export enum ActionTone { Quiet, Strong }

export tokens PanelTokens as ui {
    surface {
        panel: Color = #1b2029
        control: Color = #2a3240
        hover: Color = #343e50
        pressed: Color = #222a36
        accent: Color = #2563eb
        accent_hover: Color = #1d4ed8
    }
    border {
        subtle: Color = #2f3847
        control: Color = #3d485c
        accent: Color = #3b82f6
        focus: Color = #60a5fa
    }
    text {
        primary: Color = #f1f4fb
        secondary: Color = #c8d2e3
    }
    space {
        sm: Length = 8dp
        md: Length = 12dp
    }
    radius {
        sm: Length = 6dp
        md: Length = 8dp
    }
    font {
        body: Length = 0.875rem
    }
    motion {
        fast: Duration = 80ms
    }
}

export theme light for PanelTokens {
    surface {
        panel = #f8fafc
        control = #e2e8f0
        hover = #cbd5e1
        pressed = #94a3b8
    }
    border {
        subtle = #cbd5e1
        control = #94a3b8
    }
    text {
        primary = #0f172a
        secondary = #334155
    }
}

action save_panel() = "settings.save"

export skin ActionButtonSkin(tone: ActionTone = .Quiet) {
    h: clamp(32dp, .fit, 48dp)
    pad_x: $ui.space.md
    pad_y: 6dp
    gap: $ui.space.sm
    radius: $ui.radius.sm
    border: { width: 1dp, color: $ui.border.control }
    bg: $ui.surface.control
    when tone == .Strong {
        bg: $ui.surface.accent
        border_color: $ui.border.accent
    }
    @transition(prop: .bg, duration: $ui.motion.fast, curve: .ease_out)
    when .hover && !.disabled {
        bg: $ui.surface.hover
        when tone == .Strong {
            bg: $ui.surface.accent_hover
        }
    }
    when .pressed && !.disabled {
        bg: $ui.surface.pressed
        @transition(prop: .bg, duration: 0ms, curve: .linear)
    }
    when .focus_visible {
        border_color: $ui.border.focus
    }
    when .disabled {
        opacity: 0.5
    }
}

export component ActionButton(
    label: String = "Save",
    tone: ActionTone = .Quiet,
    ...root: Props<Layout, Paint, A11y>,
) wraps headless::Button {
    event activate()

    row &surface(
        ...root,
        skin: ActionButtonSkin(tone: tone),
        align_x: .center,
        align_y: .center,
        a11y_label: label,
    ) as export part trigger: Skin<Paint> {
        on press => emit self::activate()
        text(label, selectable: false) as export part caption: Skin<Paint, Typography>
    }
}

export component SettingsPanel() {
    grid(
        w: 360dp,
        cols: [minmax(120dp, 180dp), 1fr],
        pad: $ui.space.md,
        gap: 10dp,
        align_y: .center,
        bg: $ui.surface.panel,
        radius: $ui.radius.md,
        border: { width: 1dp, color: $ui.border.subtle },
        color: $ui.text.primary,
        font_size: $ui.font.body,
        line_height: 1.4x,
    ) {
        text("Workspace profile", color: $ui.text.secondary, selectable: false)
        ActionButton &save_btn(label: "Save changes", tone: .Strong) {
            on activate => emit save_panel()
        }
    }
}
```

## Core Rules (Always Apply)

1. **Explicit Topologies & Single-Slot `Size`** — Use `row`, `col`, `flow`, `grid`, `grid_lanes`, `stack`, and `frame` with `display: .auto | .none | .contents` (never CSS `flex-direction`, `box`, or competing `min-width`/`width`/`max-width`). `grid` and `grid_lanes` support `repeat(n | .auto_fill | .auto_fit, track)`, and `grid_lanes` adds masonry packing (`dir: .normal | .row | .col`, `dense: Bool`, `fit_tolerance: Length | .infinite`). `row`/`col`/`flow` accept `wrap: Bool | .nowrap | .wrap | .wrap_reverse | .balance | .balance_reverse` plus `min_lines: Int` (`0..=64`). Express sizing in a single `w`/`h` slot (`120dp`, `50%`, `1fr`, `.fit`, `.fill`, `.split_lead`, `clamp(min, val, max)`, or direct cross-unit `Length` math like `100% - 16dp` — there is no `calc(...)` function). `w: 1fr` shrinks cleanly inside rows and grids; keep fixed-size icons, badges, and dividers at explicit `dp` or `.fit`. Never place an unbounded `scroll_view` inside `.fit` (`unbounded_scroll_viewport`) or an unconstrained `fill`/`1fr` child inside `.fit` (`empty_stretch_in_fit`).
2. **2× Text Scale, Inherited Typography & RTL** — Typography (`color`, `font_size`, `line_height`, `font_family`, `font_weight`, `letter_spacing`, `text_align`, `direction`, `lang`) inherits down the tree (up to 11 bounded properties; set once on containers rather than repeating on every `text`). Use `rem` font sizes with typed `RatioScale` (`line_height: 1.4x`, never `"1.4x"` strings) and elastic `h: clamp(base_dp, .fit, max_dp)` so controls grow cleanly at 2× text scale. Default to logical edges (`pad_start`/`pad_end`, `text_align: .start`) and pin `direction: .ltr` on physical islands (time digits, coordinates, code paths, gamepad clusters).
3. **Pure-Static `skin`, `@theme` & Fast Paths** — Legacy CSS selectors (`style (.cls)`, `layer`, `@style-facts`) are gone. Express reusable styling with `skin Name(...) { ... }` and single-node `when` predicates over the 15 closed canonical pseudo-states (universal: `.hover`, `.pressed`, `.focused`, `.focus_visible`, `.disabled`, `.readonly`, `.rtl`; control projections: `.selected`, `.checked`, `.indeterminate`, `.open`, `.active`, `.dragging`, `.drop_target`, `.invalid`). Keep `.pressed` at `0ms` on the animated property being changed, never let `.hover` override `.focus_visible`/`.selected`/`.checked`, switch palettes with `@theme(apply: light)` (`0 B/node`), and avoid dynamic gradients inside hot `for` loops (`hot_list_dynamic_gradient`).
4. **Headless Ownership, Controlled Ports, Compound Primitives & `a11y: .decorative`** — Headless controllers (`wraps headless::Button`, `wraps headless::Slider`, etc.) own interaction, focus, receipts, and boundary clamping. Bind required writable ports with `inout!` (`<=>`), forward optional bindings with `inout` (`<=>?`) and `using` commit policies (`.change`, `.blur`, `.enter`), key eager loops with stable `RowKey` (`for item in items key item.id`; `@virtual` adapters own keys natively), and use `export(package)` helpers to eliminate duplicated skins. For compound primitives wrapping `headless::*`: (a) omit `= default` on `inout` params whenever the root also exposes `default_*` props (self-backed `inout = default` shadows `default_*` via `<=>?`); (b) re-declare and forward every controller event (`close`, `change`, `dismiss`, etc.) on the compound root; (c) delegate wrapper slots with `fill [inner] => slot [outer]` so omitted fills preserve inner defaults; (d) genericize keyed roots/items with `<K>`; and (e) omit `hit: .opaque` on non-trigger item containers whose ancestor controller observes `.hover`. Non-relaying slot fills may omit binders (`fill control { ... }`) or bind a non-empty named subset (`fill control(field: local) { ... }`), while positional fills and `relay: true` require full payload arity (empty `fill control()` emits `E410`). Use `a11y: .decorative` to hide visual chrome from AccessKit/focus without suppressing painting; use `visible: false` or `display: .none` to hide visuals. Default interactive chrome to `selectable: false` and diagnostic/error/log/ID text to `selectable: true`.
5. **Two-Level `Secret<T>` Firewall** — Mark passwords, API keys, and tokens as `Secret<String>` (never nested `Secret<Secret<T>>`, `E506`). Prefer field-level `Secret<T>` over wrapping whole multi-field structs (`overbroad_secret_struct`). Outer `Secret<U>` (including `Secret<T?>`) cannot control `if`/`match`/`when`/`??`/public actions/public writes (`E501`); use branchless `?.` on `Secret<T?>` and `??` only on public outer `Secret<T>?`. Every secret `text`, `rich_text`, or `wraps` input needs proven extrinsic `w`, a constant-height bound (`truncate: true`, `max_lines: 1`, constant single-line input height, or explicit extrinsic `h` — mandatory for multi-line `max_lines >= 2`), and forced dual-axis clipping.
6. **Package Hygiene, `as export part` & Mod Evolution** — Configure `[lints]` / `[workspace.lints]` in `fret.toml` (`manifest`, `layout`, `perf`, `security`, `a11y`, `mod_compat`). Expose deliberate `as export part <name>: Skin<Paint>` surfaces on skinnable components and diff exported parts, capability bits, per-entry `host_slot` attachments, and exported token / `DiscreteEnum` token ABIs via `fret semver-check` (`mod_breaking_part_removed`, `mod_breaking_cap_narrowed`, `mod_breaking_token_abi`, `app_breaking_host_slot_removed`). At mount time, a loaded Mod hits `W601` if it targets a removed part, `W602` if it requires a narrowed capability, and `E612` if an imported token or `DiscreteEnum` token ABI mismatches.

## Interaction, effects and live data

- A layout node alone cannot emit a button press. Use a controller and its `trigger` part. Keep glyphs intrinsic, centering them inside the target. Place pressed feedback after competing fills and draw focus independently. Test `when .high_contrast` and `when .reduced_motion`.
- Use `corner_smoothing`, `text_gradient` and `border_gradient` for local paint. Budget layers for `mask: .clip` / `.invert`, `filter_blur` and `drop_shadow`. Check both renderers.
- Put a bounded scroller and sibling fades in one `@scroll_scope`. Gate paint on `scroll.can_scroll_y` and vary it with `scroll.progress_y`. Omitted or null `scroll_bounce` restores defaults.
- Attach `@flip(duration: 160ms)` once on a node, outside `skin`. Avoid enter, exit, keep, infinite and choreography on that node. Reduced motion snaps instantly.
- Use `t("save-label")` with a canonical catalog. The package name supplies the `Localizer` request `domain`. Extract with `fret l10n extract panel.fret --format json`. For generated UI, coalesce `StreamingCompiler` updates before `reload_bundle_streaming` and require strict `finish()` before release.

## Validate & Edit Workflow

```sh
# Frozen @fret(1) package compile, format, lint & .fretb ABI verification:
cargo nextest run -p fret-compiler --test registries -E 'test(/^skill_examples::/)'
cargo nextest run --manifest-path kits/Cargo.toml -p fret-cli --test skill_sync

# CLI / ABI / preview commands:
fret fmt panel.fret
fret check --list-lints
fret check --explain dead_press_on_primitive
fret check panel.fret -D dead_press_on_primitive --deny-warnings
fret semver-check . --baseline abi-baseline.json --format json
fret preview panel.fret --entry SettingsPanel --builtin --check --backend cpu --format json --out panel.png
```

For official registry edits, mirror `registries/` byte-for-byte into `kits/fret-ui-assets/assets/` and verify `parity`, lints, and affected Metal GPU goldens.
