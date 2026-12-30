---
name: fret-component-craft
description: Audit, rewrite, or polish a Fret component's interaction state machine, semantics, visual geometry, layout, motion, or focus, and turn recurring defects into DSL lints and preview oracles.
---

# Fret Component Craft & Polish Playbook

Pair this skill with `fret-authoring` (`.agents/skills/fret-authoring/SKILL.md`) whenever designing, auditing, rewriting, or polishing `@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, `@fret_ui/hud`, or custom `@fret(1)` components.

## Reference Library (Read Before Editing)

Load only the reference sheets that apply to the component family you are touching:

- **[craft-checklist.md](references/craft-checklist.md)**: Cross-registry benchmark stack, default interaction contracts (safe leaf defaults, `@wire` separation, rendered-host typography), geometry/clipping/`.concentric`/`@item_group`/focus/RTL/2× scale rules, single-turn live presentation, motion timings, and `hir_lint` ratchet escalation workflow.
- **[compound-design-traps.md](references/compound-design-traps.md)**: Complete `T1`–`T20` failure-mode catalog (`inout`/`inout?`/`= state(...)` ownership, `export on` event relays, `export slot` / `fill => slot`, `hit: .opaque` hover blocking, `.concentric` & `@item_group` corners, 50-controller `@wire` vs visual `as export part` & same-kind nesting isolation, `Display::Contents` refresh, gesture credentials, `0 B` continuous hot paths, `PointerLease::claim_pressed`, single-turn live presentation, Dark/Light pill polarity, `border_start` clearance, resting handle discoverability, `fill viewport` explicit `@wire` & cross-component `slot_controllers`, and `...root<Layout - pad>` scroll shells).
- **[app-nova-polish.md](references/app-nova-polish.md)**: `@fret_ui/app` visual and interaction constitution aligned with **`shadcn/ui` Nova** (density scale, horizontal padding restraint, banned mechanical pressed/selected chrome, modern `Command` anatomy, translucent scrims, `ring-1` elevation, `.concentric` radii, `@item_group` strips, and High Contrast fallbacks).
- **[studio-game-polish.md](references/studio-game-polish.md)**: `@fret_ui/studio` DCC workbench craft (tabular numerals, unbroken 1px gutter dividers, `fill viewport` explicit `@wire`, scrub/gizmo precision, resting resize handles, OKLCH/HDR color seam) and `@fret_ui/game` 120/240 Hz AAA HUD craft (`0 B` retained projection, multi-seat gamepad/touch isolation, noisy-3D legibility, zero-trust Mod masks).

## Before authoring or polishing

Record the five-layer wiring ledger for each interaction. Trace Host/DataStore → headless controller → .fret topology, skin and `brand::*` → core layout, paint, clip and stacking order → host runtime, wake demand and hot path. Name the owner and observable result at every handoff.

Use the [craft checklist](references/craft-checklist.md) for the four mandatory probes and interactive endpoint captures. Reject visual shortcuts that only work at rest. Keep compile and asset caches on identical live and test paths.

## 6-Step Component Polish & Rewrite Loop

1. **Identify the Aesthetic Tier & Sibling Scope.** Classify the target into `@fret_ui/app` (Nova), `@fret_ui/studio` (Precision Workbench), or `@fret_ui/game` (120/240 Hz HUD). Never mix aesthetic idioms across tiers (for example, do not stamp DCC heavy borders onto App Nova controls, or slow popups onto 120 Hz HUD readouts). List every sibling component that shares the same skin, token, or interaction pattern so defects are swept horizontally in one pass.
2. **Pre-Flight `T1`–`T20` & Product Subtraction Check.** Before editing, check applicable traps in [compound-design-traps.md](references/compound-design-traps.md) and subtract defensive chrome rather than layering patches: remove redundant indicators, unrequested footers, harsh resting borders, and mechanical pressed/selected clutter that fight the benchmark design language.
3. **Run a 3-Perspective Audit Against Upstream Source.**
   - *Headless behavior & semantics* (`fret-base`, `fret-a11y`): 50-controller `@wire` / `wraps headless::<Controller>::<Role>` bindings, keyboard matrix, focus trap/return, controlled receipts/veto (`inout`/`inout?`/`= state(...)`), typed Prelude enums, dismissal, ARIA roles/relations, safe leaf defaults (`text` `selectable: false`, `icon` `a11y: .decorative` + `HitMode::Auto -> .none`), and `secret: true` editor redaction across clipboard, accessibility and Inspector.
   - *Skin craft, geometry & motion* (`.fret`): exact upstream proportions (height, horizontal padding, font weight, paint-domain `.concentric` radii, `@item_group` strips, elevation rings, scrim opacity), flat `row`/`col`/`flow`/`grid`/`grid_lanes`/`stack`/`frame` topology, single-slot `w`/`h`, pure-static `skin` with CVA `match` + 3-tier `when`/`else when` (`auto_disabled_gate`, Tier 3.2 `when .disabled && .focus_visible`), `&handle.<state>` / same-tree `state_scope`, rendered-host typography + `.inherit`/`.transparent` + `SlotSurfaceContract`, pure-static `@theme(patch:)`, `rem` + `RatioScale` 2× scaling, logical RTL edges + physical `.ltr` islands, 3-tier zero-thrash motion selection (16 non-layout `@transition` channels in `skin` -> component-node `@flip(mode: .redraw)` for target-layout box shifts -> controller natural-extent clip-reveal for sibling-pushing collapses with zero text re-wrapping), and appearance-snap safety (no crossfade FOWT on theme/route switches).
   - *Engine & chaos edges* (`fret-core`, `fret-host`, kits): `PointerLease::claim_pressed`, single-turn live redraw with `0ms` artificial advance, window-blur/capture recovery, multi-seat isolation, ancestor-clipped local portals (`@portal_host(space: .local)`), `IS_EXITING_SNAPSHOT` stripping, `AttachmentCompatibility` hot reload, `0 B` continuous interaction/render allocs, and `WakeDemand::Parked` idle quiescence.
4. **Rewrite Cleanly onto Canonical Primitives.** Collapse duplicated skins and monolithic facades onto shared compound primitives (`export(package)` helpers + typed `skin`s + `Props<Control>`/`Props<Surface>` + disjoint `...root<...>`), keep `@wire` strictly decoupled from visual/Mod `as export part ...: Skin<...>` capability masks (verified by `fret api-check`), and keep trees flat.
5. **Verify Visually & Behaviorally on Real GPU Hardware.**
   - Run `fret fmt --check`, `fret check <pkg> --deny-warnings`, `fret api-check` (against baseline), `python3 tools/sync_registries.py` + `--check`, and `cargo test --manifest-path kits/Cargo.toml -p fret-ui-assets --test parity`.
   - Run real single-turn interaction tests, `craft_oracle`, `completeness_matrix`, and real GPU pixel/golden tests (`gpu_goldens`).
   - **Mandatory visual inspection**: capture and inspect rendered PNGs via `read_file` across Light, Dark, High Contrast, RTL, 2× text scale, narrow viewports, and zoomed corner/divider crops — never sign off on visual polish from test exit codes alone.
6. **Fix Once, Ratchet Forever.** Record every systemic authoring, styling, layout, or Mod-compatibility trap in `docs/component-craft-standards.md` Section 5 and lock it permanently into post-LUT `hir_lint` (`crates/fret-compiler/src/hir_lint/`), `fret fmt`, `fret preview --check`, `tools/check_boundaries.py`, or `craft_oracle` / `gpu_goldens` in the same change.
