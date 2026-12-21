# Plan 58: Official Component Infrastructure Adoption, Declarative `@flip` & Craft Oracle Closure

- **Priority**: P1
- **Status**: In Progress (Queued directly after Plan 57)
- **Execution Mode**: Tier A (`P58-W1` || `P58-W2`) -> Tier B (`P58-W3`) -> Independent Adversarial Audit & Closure -> Full CI-Parity Gates, strictly capped at `<= 2` concurrent Cargo builds
- **Authoritative Specs**: [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [Language Spec](../fret-language-spec.md), [Package & Binary ABI Spec](../fret-pkg-abi-spec.md), [Design System](../design-system.md), [UI Semantics Matrix](../ui-semantics-matrix.md)

## Motivation

Plans 51–57 delivered mature headless controllers, 25 `deny`-level compiler craft lints, full registry `[i18n]` + runtime `Localizer` interception, and orthogonal Plan 55 rendering primitives (`corner_smoothing`, `mask: .clip/.invert`, `LayerEffect`, `border_gradient`, `text_gradient`, `scroll.progress_x/y`). A full-repository adoption survey across all 145 official App/Studio/Game/HUD component files and `docs/component-craft-standards.md` Section 5 reveals three high-leverage gaps keeping the official component libraries from utilizing 100% of Fret's underlying infrastructure:

1. **Plan 55 & Core Infra Adoption Gaps Across Official Registries**:
   - `corner_smoothing`, `border_gradient`, alpha-contour `drop_shadow`, `@scroll_scope` scroll-edge fade masks, and `ScrollBounceConfig` currently have `0` adoption in `@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, and `recipes/hud`.
   - Before rolling out scroll-edge fades broadly, two engine edge cases must close cleanly: `scroll.progress` returns `0.0` both when non-overflowing and when scrolled to start (requiring read-only `scroll.can_scroll_x/y: Bool`), and `@scroll_scope` needs strict nearest-scope lookup boundaries so nested scrollers never read outer scroll hosts.
   - `ScrollBounceConfig` exists in `fret-core` (`crates/fret-core/src/behaviors/mod.rs`) without a `.fret` DSL projection; `Kbd` lacks unified platform-native chord formatting shared with Studio `ToolStrip` and `ContextMenu`.
2. **Declarative `@fret(1)` Hero FLIP (`SharedElementKey`) Lift**:
   - `fret-core` already implements `SharedElementKey` Hero FLIP (`crates/fret-core/src/behaviors/motion/flip.rs`) with `FlipMode::Redraw`/`Scale`, 256-departure cap, and `reduced_motion` instant snap, but has no `@fret(1)` declarative binding. Lifting `@flip(...)` onto the existing 52 B ROM motion record (zero new sections, `NodeKind <= 48 B`, `DrawCmd <= 64 B`) lets `Tabs` and `SegmentedControl` deliver smooth layout-transition selection indicators without double-transform glue.
3. **Remaining `Proposed` Craft Oracles & Component Edge-Case Bugs**:
   - Closing all 9 `Proposed` entries in [Component Craft Standards](../component-craft-standards.md) Section 5 resolves verified real bugs in `Button` (`selected` + `.focus_visible`), `InstantPress` (non-`bg` press transitions), `Sheet`/`Drawer` (read-only `open` content `Dismiss` forwarding), and `TagInput` (trailing locked chip blocking empty-editor Backspace on earlier removable chips).

## Non-Goals (Guardrails)

- Preserve `size_of::<DrawCmd>() <= 64`, `size_of::<NodeKind>() <= 48`, `BUILTIN_WGSL_MANIFEST` (`<= 5` `.wgsl` files), `unsafe_code = "forbid"`, zero steady-state frame allocations, `10k`-node heap budgets (`8,350,000 B` pre-layout / `8,600,000 B` post-layout), and `WakeDemand::Parked` after settle.
- Never silently relax golden tolerances or blindly re-record goldens: visually inspect EVERY changed/new GPU golden PNG via `read_file`.
- Never treat High Contrast as a zero-radius sharp theme, never apply offscreen `drop_shadow` blanket-wide to large opaque panels or whole pools, and never drop contrast below WCAG thresholds.

## Wave Plan

### Tier A (Strictly Disjoint Parallel Waves)

#### `P58-W1`: Engine, DSL & Controller Foundations (`crates/**`, `docs/{fret-language-spec,fret-pkg-abi-spec,contracts}.md`)
- Add read-only paint-only `scroll.can_scroll_x: Bool` and `scroll.can_scroll_y: Bool` across `fret-loader`, `fret-compiler`, `fret-data`, and `fret-core`; tighten `@scroll_scope` nearest-scope boundary resolution so nested scopes never fall through to outer scrollers; update `docs/contracts.md`.
- Expose nullable typed `scroll_bounce` record (`enabled: Bool`, `resistance: Ratio`, `max_overscroll: Length`, `response: Number`, `damping: Number`) through schema, compiler, and `fret-data` sparse projection onto `fret-core`'s `ScrollBounceConfig` (clearing/omitting/reloading restores exact defaults).
- Lift Core Hero FLIP into canonical `@fret(1)` directive `@flip(key: "selection", duration: 160ms, curve: .ease_out, mode: .redraw)` reusing the existing 52 B ROM motion record (`bit10 = FLIP`, `bit11 = FLIP_SCALE`), instance-scoped key namespacing, admission track budget, `reduced_motion` instant snap, zero first-frame fly-in, and clean `Tabs` indicator playback convergence in `crates/fret-base/src/controls/tabs.rs`.
- Fix `TagInput` empty-editor Backspace candidate selection (`crates/fret-base/src/controls/collection/{input,editor}.rs`) so trailing locked chips do not block removal of earlier removable mounted chips while preserving filtered-out invisible keys and explicit Delete semantics.

#### `P58-W2`: Registry Infra Adoption Part 1, Component Bug Fixes & Craft Oracles (`registries/**`, `kits/fret-ui-assets/**`, `kits/fret-test/**`, `docs/component-craft-standards.md`)
- Add `radius.smoothing: Ratio` (`0.6` rounded themes including High Contrast, `0.0` sharp themes) to App and Studio tokens (+ `app_bridge.fret`) and sibling smoothing token to Game tokens (preserving scalar `radius`), wiring shared `PanelSkin`, `OverlaySurfaceSkin`, `Button`, Studio panel skins, and Game primitives.
- Adopt single-pass static-skin `border_gradient` on Game/HUD `Hotbar` active slot, `Inventory` rarity/selected frame, and `AuraStrip` badge (solid fallback in HC), plus selective alpha-contour `drop_shadow` on small `RadialWheel` active glyphs and `WorldMarkers` directional arrows (zeroed in HC / reduced-transparency), with dedicated real-GPU showcase goldens.
- Ship unified pure platform-native shortcut chord formatting in `@fret_ui/app::Kbd` (preserving `label` pass-through and spoken accessible names) and delegate Studio `ToolStrip` / `ContextMenu` to it.
- Fix `Button` `selected` + `.focus_visible` cue preservation, `InstantPress` full press-property coverage, and `Sheet`/`Drawer` read-only `open` content `Dismiss` forwarding; close 7 of 9 `Proposed` craft oracles in `kits/fret-ui-assets/tests/craft_oracle/` and mirror all registry changes byte-for-byte into `kits/fret-ui-assets/assets/`.

### Tier B (After Tier A Merges)

#### `P58-W3`: Scroll-Edge Fade, `scroll_bounce`, Declarative `@flip` Registry Wiring & Final Oracle Closure (`registries/**`, `kits/**`, `docs/component-craft-standards.md`)
- Wire `@scroll_scope` + `scroll.can_scroll_x/y` + `scroll.progress_x/y` + `mask: .clip` auto-hiding edge fades (disabled in HC; scrollbar & focus rings outside isolation) and optional `scroll_bounce` pass-through into App `ScrollArea`, Studio `ScrollArea`, App `TabList`, and HUD `ChatOverlay`.
- Wire `@flip(key: "selection", ...)` into `@fret_ui/app::Tabs` (crisp visible selection indicator) and `@fret_ui/app::SegmentedControl` (per-item decorative marker driven by `.checked` projection), and sync `fret-tooling`/`fret-lsp` formatting & highlighting for `@flip`, `scroll_bounce`, and `scroll.can_scroll_*`.
- Close the remaining 2 `Proposed` craft oracles (`Filtered tag removal` `[free, locked]` Backspace + `Collection reorder and scroll feedback` with in-flight FLIP indicator), mark all 9 oracles implemented in `docs/component-craft-standards.md`, mirror assets, visually inspect every changed/new GPU golden PNG via `read_file`, and close independent adversarial audit before push.

## Acceptance Gates
- `size_of::<DrawCmd>() <= 64`, `size_of::<NodeKind>() <= 48`, `BUILTIN_WGSL_MANIFEST <= 5`, `unsafe_code = "forbid"`, 10k-node `heap_gate` and zero-alloc steady-state budgets preserved.
- All 9 `Proposed` craft oracles implemented and passing; `parity`, `official_l10n`, `completeness_matrix`, `craft_oracle`, and all real-GPU `gpu_goldens` green with visual inspection of every changed/new PNG via `read_file`.
- Independent fresh-context Codex adversarial audit closed and full CI-parity gates (`fmt`, `clippy`, `rustdoc`, `nextest`, `wasm32`, `ffi`/`bevy`/`wasm-demos`, `fuzz`, `check_boundaries.py`, `check_docs.py`, privacy scan) green before push.
