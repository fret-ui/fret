---
name: fret-component-craft
description: Audit, rewrite, or polish a Fret component's interaction state machine, semantics, visual geometry, layout, motion, or focus, and turn recurring defects into DSL lints and preview oracles.
---

# Fret Component Craft & Polish Playbook

Pair this skill with `fret-authoring` (`.agents/skills/fret-authoring/SKILL.md`) whenever designing, auditing, rewriting, or polishing `@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, `@fret_ui/hud`, or custom `@fret(1)` components.

Every official component module is a **public best-practice exemplar** of idiomatic `@fret(1)` — clean enough that application authors can read and copy it the way web developers read `shadcn/ui` source. Never paper over compiler, runtime, or headless controller defects with `.fret` workarounds: surface and fix the underlying infrastructure bug and lock a regression ratchet.

## v0.1.0 component review

- Exercise omitted, guard-false, explicitly empty and populated fills. Declare a required role with `slot viewport(wire: headless::ScrollArea::Viewport)` and verify every projected root. For a custom `ControllerProtocol`, check role counts and accepted root types against the host registration.
- Compose `skin: [Base, Variant]` and acyclic local `...Base` spreads in `part`, `when` or `match`. Keep spread arguments static and match arms uniform. Test mixed disabled and selected states per source. Scope ancestor reads with `@state_scope(panel)` and `scope::panel.hover`. Require a guaranteed-once peer in the same component and portal for `&sibling.hover`.
- Forward `Props<Placement>` to the outer node, `Props<BoxLayout>` to the content container and `LayoutShared` exactly once. Inspect `pad`, `offset_inline` and `offset_block` in RTL. Physical shadow offsets stay fixed. Check both Length and RatioScale line heights. Treat `W_READONLY_INOUT_BINDING` as an interaction bug unless a locked value is intentional.

## Reference Library (Read Before Editing)

Load only the reference sheets that apply to the component family you are touching:

- **[infra-capabilities.md](references/infra-capabilities.md)**: Symptom-to-capability cheat-sheet of Fret's native engine, rendering, layout, 3-tier motion, 50-controller `@wire` catalog, zero-recompile GPU preview tooling, and intentional CSS Firewall boundaries (read before writing any workaround!).
- **[dsl-patterns.md](references/dsl-patterns.md)**: Effective `@fret(1)` architectural design patterns — shadcn-style compound primitives + zero-duplication facades, replacing CSS `:has()` with `context`/named `slot`s/`@item_group`, orthogonal CVA skins, `inout?` + `T20` scroll-shell partitioning, `rem` `pad_y` 2× scaling, and 3-tier motion recipes.
- **[craft-checklist.md](references/craft-checklist.md)**: Cross-registry benchmark stack, default interaction contracts, geometry/focus/RTL/2× rules, motion timings, zero-recompile real-GPU preview recipe, and `hir_lint` ratchet escalation workflow.
- **[compound-design-traps.md](references/compound-design-traps.md)**: Complete `T1`–`T20` failure-mode catalog with a top-of-file symptom quick-index.
- **[app-nova-polish.md](references/app-nova-polish.md)**: `@fret_ui/app` visual, wiring, motion, and exemplar-code constitution aligned with **`shadcn/ui` v4 Nova** (exact `style-nova.css` + Base UI anatomy, density scale, `ring-1` elevation, muted footers, soft `Destructive` tint, `.concentric` radii, `@item_group` strips, High Contrast fallbacks, and the 6-Axis Single-Component Audit Protocol).
- **[studio-game-polish.md](references/studio-game-polish.md)**: `@fret_ui/studio` DCC workbench craft (tabular numerals, unbroken 1px gutter dividers, `fill viewport` explicit `@wire`, scrub/gizmo precision, resting resize handles, OKLCH/HDR color seam) and `@fret_ui/game` 120/240 Hz AAA HUD craft (`0 B` retained projection, multi-seat gamepad/touch isolation, noisy-3D legibility, zero-trust Mod masks).

## Before Authoring or Polishing

Record the five-layer wiring ledger for each interaction. Trace Host/DataStore → headless controller (`crates/fret-base`, `wire_table.rs`) → `.fret` topology, skin and `brand::*` → core layout, paint, clip and stacking order → host runtime, wake demand and hot path. Name the owner and observable result at every handoff.

Use the [craft checklist](references/craft-checklist.md) for the four mandatory probes and interactive endpoint captures. Reject visual shortcuts that only work at rest. Keep compile and asset caches on identical live and test paths.

## 6-Step Single-Component Exemplar Polish Loop

1. **Identify the Aesthetic Tier & Upstream Ground Truth.** Classify the target into `@fret_ui/app` (`shadcn/ui` v4 Nova), `@fret_ui/studio` (Precision Workbench), or `@fret_ui/game` (120/240 Hz HUD). Never mix aesthetic idioms across tiers. For `@fret_ui/app`, inspect upstream `shadcn/ui` `apps/v4/registry/styles/style-nova.css` (`/* MARK: <Component> */`) and `apps/v4/registry/bases/base/ui/<component>.tsx` (plus `radix/ui/<component>.tsx` for edge behavior) before changing a single line.
2. **Pre-Flight `T1`–`T20` & Product Subtraction Check.** Check applicable traps in [compound-design-traps.md](references/compound-design-traps.md) and subtract defensive chrome rather than layering patches: remove redundant indicators, unrequested footers, legacy New York resting `box_shadow`s, negative-margin `-1px` clip hacks, harsh resting borders, and mechanical pressed/selected clutter.
3. **Run the 6-Axis Audit (Wiring, Visuals, UX, Motion, Exemplar DSL, Infra Escalation).**
   - *Axis 1 — Full Wiring & Semantics* (`fret-base`, `wire_table.rs`, `fret-a11y`): every headless controller role bound explicitly via `wraps headless::<Controller>[::<Role>]` / `@wire(...)`; compound Roots supporting `default_*` use zero-slot `inout?` (`<=>?`, never `inout = state(...)`, `T1`); every semantic event forwarded via `export on` (`T2`); every default-bearing slot forwarded via `export slot` / `fill => slot` (`T3`); disjoint `...root<Layout - pad, ...>` on scroll shells (`T20`); typed Prelude dot-enums; safe leaf defaults (`text` `selectable: false`, `icon` `a11y: .decorative` + `HitMode::Auto -> .none`); and `secret: true` editor redaction across clipboard, accessibility, and Inspector where applicable.
   - *Axis 2 — Visual Geometry & Theme Parity* (`.fret`): exact upstream proportions (height, padding, gaps, font size, `font_weight: 500` vs `600`, `ring-1` elevation, `bg-muted/50` footers, soft `Destructive` tint, translucent scrims), flat `row`/`col`/`flow`/`grid`/`grid_lanes`/`stack`/`frame` topology, single-slot `w`/`h`, paint-domain `radius: .concentric` / `.parent_radius`, pure `@item_group` (`.first_item`/`.last_item`), rendered-host typography + `.inherit`/`.transparent` + `SlotSurfaceContract`, `rem` + `RatioScale` 2× scaling, logical RTL edges + physical `.ltr` islands, and WCAG AA/AAA High Contrast (`>= 7:1` text / `>= 3:1` non-text).
   - *Axis 3 — Interaction, Focus & Chaos UX* (`fret-core`, `fret-base`, `fret-host`): desktop arrow vs link pointer cursor, `SingleFocusOracle` (`<= 1` focus ring across all layers), `PointerLease::claim_pressed` (`T15`), single-turn Frame-1 live redraw (`T16`), window-blur/capture recovery, multi-seat isolation, ancestor-clipped local portals, `aria-disabled` focusable cue (`when .disabled && .focus_visible`), and `IS_EXITING_SNAPSHOT` stripping.
   - *Axis 4 — 3-Tier Zero-Thrash Motion*: Tier 1 16-channel paint/composite `@transition` (`0ms` instant press, `80ms–120ms` hover/border/focus, `100ms–120ms` indicator micro-motion, opaque `>= 0.99` enter overlays) → Tier 2 `@flip(mode: .redraw)` spring glide for active indicators/reorders → Tier 3 unified controller `Reveal` clip-reveal (`reveal_duration`, `collapsed_extent`, RTL-safe) for sibling-pushing collapses. Snap at `0ms` under `$env.prefers_reduced_motion` and `.high_contrast`, with `WakeDemand::Parked` and `0 B` steady-state allocations after settle.
   - *Axis 5 — Idiomatic v0.1.0 Exemplar Code*: CVA `match` + 3-tier `when`/`else when` skins (`auto_disabled_gate`), `&handle.<state>` / `@state_scope` where cleaner than verbose `@visual_from`, pure-static `@theme(patch:)` for local token overrides, `Props<Control>`/`Props<Surface>`, zero copy-pasted skin/layout blocks, strictly decoupled `@wire` vs visual `as export part ...: Skin<...>`.
   - *Axis 6 — Infra Escalation*: if a v0.1.0 feature (`.concentric`, `@item_group`, `&handle.<state>`, `Reveal`, `@flip`, controller wire/focus/paint) fails or forces an ugly `.fret` workaround, stop and file/fix the engine or compiler root cause instead of shipping a hack.
4. **Rewrite Cleanly onto Canonical Primitives.** Collapse duplicated skins and monolithic facades onto shared compound primitives, keep trees flat, and align component exports and defaults cleanly.
5. **Verify Visually & Behaviorally on Real GPU Hardware.**
   - Fast single-component loop (zero Rust recompile when editing `.fret`):
     `fret fmt <file>`, `fret check <pkg> --deny-warnings`, and `fret preview <scene.fret> --package @fret_ui/app=<path> --backend gpu --check --oracle --theme light|dark|high-contrast [--rtl] [--text-scale 2.0] --out <png>`.
   - Full integration gates: `python3 tools/sync_registries.py` (`--check`), `cargo test --manifest-path kits/Cargo.toml -p fret-ui-assets --test parity`, targeted `craft_oracle`, `completeness_matrix`, `gpu_goldens`, `universal_ux_sweep`, and `fret api-check`.
   - **Mandatory visual inspection**: capture and inspect real-GPU rendered PNGs via `read_file` across Light, Dark, High Contrast, RTL, 2× text scale, narrow viewports, interactive states (rest/hover/pressed/focused/open/disabled), and zoomed corner/divider crops — never sign off from test exit codes alone.
6. **Fix Once, Ratchet Forever.** Record every systemic authoring, styling, layout, or Mod-compatibility trap in `docs/component-craft-standards.md` Section 5 and lock it permanently into post-LUT `hir_lint` (`crates/fret-compiler/src/hir_lint/`), `fret fmt`, `fret preview --check`, `tools/check_boundaries.py`, or `craft_oracle` / `gpu_goldens` in the same change. Update `docs/shadcn-visual-checklist.md` only after GPU screenshot inspection passes.
