---
name: fret-authoring
description: Author, rewrite, format, and validate @fret(1) modules, fret.toml manifests, typed skins, layouts, tokens/themes, Secret fields, and Mod overrides against Fret's frozen v1 specifications and pinned control contracts.
---

# Fret `@fret(1)` Authoring & Best Practices

Start every module with `@fret(1)` as its first non-trivia line, rooted by an exact lowercase `fret.toml` (`E601`). Use `fret docs <symbol>` for live properties, ports, events, parts, and control contracts; use `fret check panel.fret --schema-json` for the pinned schema; pass `--builtin` when resolving official built-in UI packages (`@fret_ui/*`).

## Reference Map

- **[Layout & DSL best practices](references/best-practices.md)** — authoritative playbook for the 7 layout topologies (`row`/`col`/`flow`/`grid`/`grid_lanes`/`stack`/`frame`), single-slot `Size` algebra, `.concentric` / `.parent_radius`, `@item_group`, `split_scope`, `@container`, `@anchor_to`, 2× scaling, RTL, CVA `match` + 3-tier `when` skins, `&handle.<state>` / `state_scope`, `@theme(apply:, patch:)`, 50-controller `@wire`, `inout`/`inout?`/`= state(...)`, `Props<Control>`/`Props<Surface>` + disjoint `...root<...>`, rendered-host typography + `.inherit`/`.transparent`, two-level `Secret<T>` firewall, 120 Hz HUD motion, and Mod/SemVer boundaries.
- **[Frozen `@fret(1)` EBNF & manifest quick reference](references/ebnf-quickref.md)** — closed reserved words, 16 numeric units, built-in `@` directives, Prelude headless enums, built-in types, and `fret.toml` `[lints]`.
- **[Complete App, Studio & Game HUD recipes](references/recipes.md)** — end-to-end runnable Freeze B `@fret(1)` modules.
- **[Visual comparison workflow](references/figma-mcp-workflow.md)** — comparing design references with `fret preview --check` and `fret mcp`.

## Modern `@fret(1)` Idiomatic Exemplar

Every new or rewritten component follows the canonical Freeze B contract: typed `tokens` + derived `theme for` (+ optional pure-static `@theme(patch: { ... })`), pure-static `skin` with CVA `match` and 3-tier `when`/`else when` ladders (`auto_disabled_gate` automatically gates `.hover`/`.pressed`), 7 explicit layout topologies with single-slot `w`/`h` and paint-domain `.concentric` radii, rendered-host inherited typography (`rem` + `RatioScale` `1.4x`), explicit `@wire(headless::<Controller>::<Role>)` separated from visual/Mod `as export part ...: Skin<...>`, and `Props<Control>`/`Props<Surface>` with disjoint `...root<...>` partitioning.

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
    match tone {
        .Quiet => {
            bg: $ui.surface.control
        },
        .Strong => {
            bg: $ui.surface.accent
            border_color: $ui.border.accent
        },
    }
    @transition(prop: .bg, duration: $ui.motion.fast, curve: .ease_out)
    when .pressed {
        bg: $ui.surface.pressed
        @transition(prop: .bg, duration: 0ms, curve: .linear)
    } else when .hover {
        match tone {
            .Quiet => { bg: $ui.surface.hover },
            .Strong => { bg: $ui.surface.accent_hover },
        }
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
        ...root<Layout, Paint, A11y>,
        skin: ActionButtonSkin(tone: tone),
        align_x: .center,
        align_y: .center,
        a11y_label: label,
    ) @wire(headless::Button::Trigger) as export part trigger: Skin<Paint> {
        on press => emit self::activate()
        text(label) as export part caption: Skin<Paint, Typography>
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
        text("Workspace profile", color: $ui.text.secondary)
        ActionButton &save_btn(label: "Save changes", tone: .Strong) {
            on activate => emit save_panel()
        }
    }
}
```

## Core Rules (Always Apply)

1. **Explicit Topologies, Single-Slot `Size`, `.concentric` & `@item_group`** — Use `row`, `col`, `flow`, `grid`, `grid_lanes`, `stack`, and `frame` with `display: .auto | .none | .contents`. Express sizing in a single `w`/`h` slot (`120dp`, `50%`, `1fr`, `.fit`, `.fill`, `.split_lead`, `clamp(min, val, max)`, or direct cross-unit `Length` math like `100% - 16dp` — there is no `calc(...)`). Use paint-domain `radius: .concentric` / `.parent_radius` (with optional mixed edge/corner overrides like `radius_start: 4dp`) and logical edge-pair radii (`radius_start`, `radius_end`, `radius_top`, `radius_bottom`) for nested corners, and pure `@item_group` for `.first_item`/`.last_item` joined strips without negative-margin hacks. Never place an unbounded `scroll_view` inside `.fit` (`unbounded_scroll_viewport`) or an unconstrained `fill`/`1fr` child inside `.fit` (`empty_stretch_in_fit`).
2. **2× Text Scale, Rendered-Host Typography, Safe Leaf Defaults & RTL** — `NodeTypographySlots` (`8 B/node`) propagates along the **rendered slot host parent** (resetting to `theme_baseline` at `@portal` roots), while `@theme`, `context`, and `Secret<U>` stay strictly lexical. Use `.inherit` and `.transparent` ink sentinels inside inverted slots (`Tooltip`, HC pills), `rem` + `RatioScale` (`1.4x`), and elastic `h: clamp(base_dp, .fit, max_dp)`. Safe leaf defaults: `text`/`rich_text` default to `selectable: false` (opt in via `selectable: true` for copyable diagnostics/IDs/code), `icon` defaults to `a11y: .decorative` when `a11y_label` is omitted, and `icon`/`image` without pointer `on` handlers resolve `HitMode::Auto -> .none`. Default to logical edges (`pad_start`/`pad_end`, `text_align: .start`) and pin `direction: .ltr` on physical islands.
3. **CVA `match` Skins, 3-Tier Layer 3 Cascade, `&handle`/`state_scope` & `@theme(patch:)`** — Express reusable styling with `skin Name(...)` using exhaustive CVA `match` (including tuple variants) and `when` / `else when` / `else` ladders over the widened 24-bit `u32` `PseudoStateMask` (`<= 64` variants, `<= 512` LUT entries). Layer 3 precedence has three fixed tiers: **Tier 3.1** interactive/model states automatically gated with `auto_disabled_gate` (`&& !.disabled`, decoupled from structural `.rtl`/`.first_item`/`.last_item`), **Tier 3.2** explicit `.disabled` (including `when .disabled && .focus_visible` for focusable `aria-disabled` controls), and **Tier 3.3** `.high_contrast`/`.reduced_motion`. Read parent/ancestor states explicitly via `&handle.<state>` or same-tree `state_scope <name>` (`scope::<name>.<state>`, crossing `@portal` emits `E310`). Keep `.pressed` at `0ms` on the changed property; switch palettes with `@theme(apply: ...)` and pure-static inline `@theme(patch: { ... })` (`ConstExpr` and static user `$Token` only -> `E413`, forbidden in Mods -> `E507`).
4. **50-Controller `@wire`, Three-State `inout`, Symmetric Forwarding & Typed Headless Enums** — Bind headless controller roles exclusively with `wraps headless::<Controller>`, `wraps headless::<Controller>::<Role>`, and `@wire(headless::<Controller>::<Role>)` (`2 B` ROM, `0 B/node` RAM) — strictly decoupled from visual/Mod `as export part`. Use typed Prelude dot-enums (`.horizontal`, `.vertical`, `.always`, `.hover`, `.push`, `.manual`, `.automatic`, etc.) on built-in headless controls (legacy string literals emit `E205`). Split `inout` ownership into three unambiguous forms: **`inout x: T`** (required controlled, `<=>` only, `= expr` -> `E414`), **`inout? x: T`** (zero-slot optional relay, `<=>?`, `= expr` -> `E414`, `Bool?` never coerces to `Bool`), and **`inout x: T = state(expr)`** (explicit local uncontrolled backing slot; bare `inout x: T = expr` -> `E414`). Use symmetric `export slot` / `export slot { outer = inner }`, `export on { ... }`, `export part { ... }` (wildcard `*` forbidden), `fill [inner] => slot [outer]`, and `Props<Control>` / `Props<Surface>` with disjoint `...root<Layout - pad, ...>` partitions. Remember to re-attach explicit `@wire(...)` whenever overriding a slot fallback that carried `@wire` (such as `fill viewport`).
5. **Two-Level `Secret<T>` Firewall** — Mark passwords, API keys, and tokens as `Secret<String>` (never nested `Secret<Secret<T>>`, `E506`). Prefer field-level `Secret<T>` over wrapping whole multi-field structs (`overbroad_secret_struct`). Outer `Secret<U>` (including `Secret<T?>`) cannot control `if`/`match`/`when`/`??`/public actions/public writes (`E501`); use branchless `?.` on `Secret<T?>` and `??` only on public outer `Secret<T>?`. Every secret `text`, `rich_text`, or `wraps` input needs proven extrinsic `w`, a constant-height bound (`truncate: true`, `max_lines: 1`, constant single-line input height, or explicit extrinsic `h` — mandatory for `max_lines >= 2`), and forced dual-axis clipping.
6. **Package Hygiene, Visual `as export part` & Mod Isolation** — Configure `[lints]` / `[workspace.lints]` in `fret.toml`. Expose deliberate `as export part <name>: Skin<Paint>` visual surfaces (never rely on `part` names for controller wiring) and verify public ABI via `fret semver-check` (`mod_breaking_part_removed`, `mod_breaking_cap_narrowed`, `mod_breaking_token_abi`). Mods (`role = "mod"`) are forbidden by compiler (`E507`) and loader (`E610`) from declaring `@wire`, `state_scope`, `@item_group`, `@theme(patch:)`, `0x0F..=0x11` sections, or remote `OP_LOAD_PSEUDO_STATE` watches (`arg_c != 0`).

## Interaction, effects and live data

- A layout node alone cannot emit a button press. Use `wraps headless::Button` with `@wire(headless::Button::Trigger)`. Keep glyphs intrinsic, centering them inside the target. Place pressed feedback cleanly in Tier 3.1 (`when .pressed` before `else when .hover`) and draw focus independently. Test `when .high_contrast`, `when .reduced_motion`, and `when .disabled && .focus_visible`.
- Use `corner_smoothing`, `radius: .concentric`, `text_gradient`, and `border_gradient` for local paint. Budget layers for `mask: .clip` / `.invert`, `filter_blur`, and `drop_shadow`. Check both renderers.
- Put a bounded scroller and sibling fades in one `@scroll_scope`. Gate paint on `scroll.can_scroll_y` and vary it with `scroll.progress_y`. Omitted or null `scroll_bounce` restores defaults.
- Attach `@flip(duration: 160ms)` once on a node, outside `skin`. Avoid enter, exit, keep, infinite, and choreography on that node. Reduced motion snaps instantly.
- Use `t("save-label")` with a canonical catalog (`Localizer` receives the package name as `domain`). Extract with `fret l10n extract panel.fret --format json`. For generated UI, coalesce `StreamingCompiler` updates before `reload_bundle_streaming` and require strict `finish()` before release.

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
