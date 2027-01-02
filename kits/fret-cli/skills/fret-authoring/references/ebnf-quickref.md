# Frozen `@fret(1)` Quick Reference

Authoritative source: `docs/fret-language-spec.md` (`v1.0-final`) and `docs/fret-pkg-abi-spec.md` (`v1.0-final`).

The first non-trivia line of every module is exclusively `@fret(1)` (optional UTF-8 BOM, blank lines, and comments may precede it). Packages are rooted by exact lowercase `fret.toml` (`E601`).

## Lexical & Type Rules

- **Closed 22 reserved words** (disjoint from `SymId`, per §1.2): `true`, `false`, `null`, `let`, `if`, `else`, `match`, `for`, `in`, `when`, `as`, `part`, `export`, `override`, `slot`, `fill`, `on`, `set`, `emit`, `provide`, `consume`, `command_context`. Declaration headers (`import`, `enum`, `struct`, `type`, `const`, `context`, `fn`, `tokens`, `theme`, `extern`, `action`, `state`, `computed`, `skin`, `component`, `keyframes`, `choreography`, `wraps`, `key`, `using`, `write_intent`, etc.) are positional contextual keywords.
- **16 closed numeric unit suffixes**: `%` plus 15 alphanumeric suffixes `px`, `dp`, `rem`, `vw`, `vh`, `vmin`, `vmax`, `fr`, `x`, `ms`, `s`, `deg`, `rad`, `turn`, `u64` (unknown suffix or decimal `u64` -> `E104`; note `em` is not a Fret unit).
- **Color literals & sentinels**: `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA` (invalid -> `E103`), plus `.inherit` (rendered-host typography ink) and `.transparent` (canonical zero-alpha ink).
- **Format strings**: `f"HP: {hp}/{max_hp} ({pct:.1}%)"` — `:.N` (`0..=18`) valid only on `Number | Ratio` (`E210`).
- **Operators**: `?.` optional chain, `??` null-coalesce, `<=>` required writable binding, `<=>?` optional forwarded binding, `...` spread, `.Variant` dot-shorthand.
- **Built-in types & Prelude enums**: `Bool`, `Int`, `u64` (`RowKey`), `Number`, `Ratio`, `RatioScale`, `Length`, `Angle`, `Duration`, `Color`, `Gradient`, `String`, `RichSpan`, `RichText`, `AssetRef<Icon | Image | Cue | Font | Cursor>`, `Size`, `TrackSize`, `List<T>`, `T?`. Sensitive editors use `String` with `secret: true` on `text_input` or `text_area`. Named Prelude & built-in headless enums: `Orientation`, `AnchorSide`, `AnchorAlign`, `Placement`, `ColorScheme`, `Activation`, `Visibility`, `Collision`, `ValueUnit`, `Pattern`, `SelectionFallback`, `KeepLifecycle`, `IndicatorSpace`, `CueHaptic`, `SwipeDirection`, `SelectionMode`, `CollisionDetection`, `Displacement`, `Presentation` (legacy string literals on built-in headless controls -> `E205`).

## Core Declarations

| Construct | `@fret(1)` Spelling |
|---|---|
| Imports & visibility | `import { A, B as C } from "./mod.fret"`, `import { Button } from "@fret_ui/app"`, `export`, `export(package)` (`E109` on public `extern`/`action` in libraries) |
| Data types | `export enum Tone { Quiet, Strong }`, `export struct Item { id: RowKey, label: String }`, `type Items = List<Item>` |
| Pure functions & constants | `const max_rows: Int = 1_024`, `fn ratio_pct(v: Number) -> String { f"{v * 100.0:.1}%" }` |
| Tokens, themes & static patches | `export tokens AppTokens as app { surface { bg: Color = #111622 } }`, `export theme light for AppTokens { surface { bg = #f5f7fb } }`, `@theme(apply: light, patch: { $app.surface.bg: #182030 })` (`ConstExpr`/static user `$Token` only -> `E413`, Mod -> `E507`) |
| Host bus | `export(package) bus Game { extern readonly player: PlayerData; action cast(id: u64) }`, `extern readonly player: PlayerData = "game.player"`, `action cast(id: u64) = "game.cast"` |
| Pure-static skin (CVA `match` + 3-tier `when`) | `export skin CardSkin(tone: Tone = .Quiet) { match tone { .Quiet => { bg: $app.surface.bg }, .Strong => { bg: #2563eb } }; when .pressed { bg: #141a26 } else when .hover { bg: #1d2638 }; when .disabled && .focus_visible { outline: { width: 2dp, color: #93c5fd } } }` (`auto_disabled_gate` gates transient atoms per source; structural `.rtl`/`.first_item`/`.last_item` stay ungated) |
| Direct `&handle` & same-tree `@state_scope` | `row &card @state_scope(panel) { col { when &card.hover && !.selected { ... }; when scope::panel.focused { ... } } }` (`E310` if crossing `@portal`) |
| Mod override | `@mod override Card { part surface { bg: #181420; when .hover { bg: #261e34 } } }` (`role = "mod"` only -> `E507`; forbids `@wire`, `@state_scope`, `@item_group`, `@theme(patch:)`, `0x0F..=0x11`) |
| Keyframes & component choreography | `keyframes fade_in { from { opacity: 0 } to { opacity: 1.0 } }` (top-level); `choreography panel_phase(phase) { from .Hidden -> .Open { &panel { play fade_in duration: 180ms curve: .ease_out phase: .enter } } }` (inside `component`) |
| Three-state `inout` ownership | `inout x: T` (required controlled `<=>`, `= expr` -> `E414`), `inout? x: T` (zero-slot optional relay `<=>?`, `= expr` -> `E414`, `Bool?` never coerces to `Bool`), `inout x: T = state(expr)` (explicit local backing slot; bare `inout x: T = expr` -> `E414`) |
| 50-controller `@wire` & compound wrap | `export component Btn(label: String, ...root: Props<Control>) wraps headless::Button { event press(); row &r(...root<Layout, Paint, Motion>) @wire(headless::Button::Trigger) as export part bg: Skin<Paint> { text(label, ...root<Typography, A11y>) } }`; sub-primitives declare `wraps headless::<Controller>::<Role>` |
| Symmetric forwarding & slots | `export slot`, `export slot { a, outer = inner }`, `export on { press, change = updated }`, `export part { surface, caption = label }` (wildcard `*` forbidden); `fill [inner] => slot [outer]`; non-relaying fills omit binders (`fill control { ... }`) or bind a named subset (`fill control(id: my_id) { ... }`), while positional fills require full payload arity (empty `fill control()` -> `E410`) |
| Ordered skin composition | `skin: [Base, Variant]` and local `...Accent(tone: .Strong)` in a part or guard. Use only discrete parameters and constants as spread arguments. |
| Wired and guarded slots | `slot viewport(wire: headless::ScrollArea::Viewport) { col }`, `fill viewport when visible => slot body`. False restores the fallback. Active empty content suppresses it. |
| Layout slices | `Props<Placement>` for size and margins, `Props<BoxLayout>` for `pad` and gap, `Props<LayoutShared>` for direction and overflow. |
| Logical placement | `offset_inline` and `offset_block`. Use `offset_x` and `offset_y` inside shadow records. `line_height` accepts Length or RatioScale. |

## Seven Layout Topologies & Single-Slot `Size`

| Primitive | Layout Semantics |
|---|---|
| `row` | Horizontal flex container (native RTL reversal) |
| `col` | Vertical flex container |
| `flow` | Wrapping horizontal/vertical flow container |
| `grid` | Explicit track grid (`cols: [240dp, 1fr]`, `rows: [...]`) |
| `grid_lanes` | Masonry tracks with `dense` and `fit_tolerance` |
| `stack` | 1×1 overlaid grid container (`anchor: .center | .top | ...`) |
| `frame` | Single-child styled/clipping 1×1 grid frame |

- **Display mode**: `display: .auto | .none | .contents` (never `.flex`/`.grid`).
- **Single-slot sizing, paint-domain radii & text decoration**: `w: 240dp`, `w: .fit`, `w: 1fr`, `w: 50%`, `w: .split_lead`, `w: clamp(180dp, 24%, 420dp)`, `w: 100% - 16dp` (cross-unit `Length` expressions compile directly into `CalcPool`; there is no `calc(...)` function). Corner radii support logical edge pairs (`radius_start`, `radius_end`, `radius_top`, `radius_bottom`) and paint-domain `radius: .concentric` / `.parent_radius` (automatically inheriting enclosing `corner_smoothing` unless explicitly overridden, and combinable with mixed per-corner overrides like `radius: .concentric, radius_start: 4dp`). Native text decoration (`text_decoration: .none | .underline | .line_through | .overline`, `text_decoration_style: .solid | .wavy | .dotted | .dashed`, `text_decoration_color`, `text_decoration_thickness`, `text_underline_offset`) inherits sparsely from containers to child `text` leaves (stopping at `typography_boundary: .reset`).
- **Capability aliases, root partitions & slot presence**: `Props<Surface>` (`Layout | Paint | Composite | Typography | Transform | Motion`), `Props<Control>` (`Surface | A11y | Hit`), property exclusions (`Layout - pad` excludes all 10 `pad*` keys; `pad_x: pad`/`pad_y: pad` satisfy the excluded partition), disjoint path-complete `...root<...>` spreads (`E411`), and `has_slot()` / `has_slot(name) -> Bool` (`AppComponent`-only structural non-empty caller fill check across `fill ... => slot ...` relays).
- **19 `@` directives** (core node, motion, portal & tooling directives; unknown `@foo` -> `E108`; `@fret(1)` is the module header and `@mod override` is a top-level declaration): `@virtual`, `@container`, `@scroll_scope`, `@flip`, `@portal_host`, `@portal`, `@anchor_to`, `@attach_to`, `@visual_from`, `@theme`, `@transition`, `@animation`, `@focus`, `@input_seat`, `@material`, `@shortcut`, `@bounded`, `@deprecated`, `@story` (see Appendix A in `docs/fret-language-spec.md`).
- **5 additional v0.1.0 / header `@` directives**: `@state_scope(name)` (ancestor watch), `@wire` (50-controller structural endpoint), `@item_group` (pure structural `.first_item`/`.last_item`), `@high_contrast` (theme header), and `@max_depth` (bounded recursion component header).

`@scroll_scope` accepts optional empty parentheses and bounds scroll queries. `@item_group` maintains `.first_item` / `.last_item` (`u32` `PseudoStateMask` bits 22/23) on direct visible children. `@wire(headless::<Controller>::<Role>)` binds structural controller endpoints across all 50 built-in controllers (`2 B` ROM, `0x0F`). `@flip` requires a duration on a node outside `skin`, excludes enter/exit/keep/infinite and choreography, and snaps under reduced motion.

## `fret.toml`, `.fretb` & `[lints]`

- Package roles: `role = "library" | "app" | "mod"`; `mod` requires `[mod] target` & `target_version = ">=1.0, <2.0"` and forbids `0x0A..=0x0C` & `0x0F..=0x11` (`E507`/`E610`).
- `[lints]` and `[workspace.lints]` configure `manifest`, `layout`, `craft`, `rtl`, `perf`, `security`, `a11y`, `mod_compat`, and `api_compat` lint groups or individual rules (executed by the fused post-LUT `hir_lint` engine) with `allow | warn | deny | forbid` and optional `priority`. Hard error codes `E1xx`–`E6xx` can never be weakened.

- Under `[lints]`, `a11y = "allow"` and `rtl = "allow"` suppress diagnostics only. Root direction defaults to LTR. Keep high-contrast adjustments mild and preserve visible focus. Host preference overrides belong in `HostApp::environment`.

[Complete recipes](recipes.md)
