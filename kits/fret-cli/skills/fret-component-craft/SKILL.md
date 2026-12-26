---
name: fret-component-craft
description: Audit, rewrite, or polish a Fret component's interaction state machine, semantics, visual geometry, layout, motion, or focus, and turn recurring defects into DSL lints and preview oracles.
---

# Fret Component Craft & Polish Playbook

Pair this skill with `fret-authoring` (`.agents/skills/fret-authoring/SKILL.md`) whenever designing, auditing, rewriting, or polishing `@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, `@fret_ui/hud`, or custom `@fret(1)` components.

## Reference Library (Read Before Editing)

Load only the reference sheets that apply to the component family you are touching:

- **[craft-checklist.md](references/craft-checklist.md)**: Cross-registry benchmark stack, default interaction contracts, geometry/clipping/focus/RTL/2× scale rules, single-turn live presentation, motion timings, and ratchet escalation workflow.
- **[compound-design-traps.md](references/compound-design-traps.md)**: Complete `T1`–`T18` failure-mode catalog (`inout` shadowing, missing event relays, `fill => slot`, `hit: .opaque` hover blocking, outer-corner clipping, nested part isolation, `Display::Contents` refresh, gesture credentials, `0 B` continuous hot paths, `PointerLease::claim_pressed`, single-turn live presentation, Dark/Light pill polarity, `border_start` clearance, and resting handle discoverability).
- **[app-nova-polish.md](references/app-nova-polish.md)**: `@fret_ui/app` visual and interaction constitution aligned with **`shadcn/ui` Nova** (density scale, horizontal padding restraint, banned mechanical pressed/selected chrome, modern `Command` anatomy, translucent scrims, `ring-1` elevation, concentric radii, and High Contrast fallbacks).
- **[studio-game-polish.md](references/studio-game-polish.md)**: `@fret_ui/studio` DCC workbench craft (tabular numerals, unbroken 1px gutter dividers, scrub/gizmo precision, resting resize handles, OKLCH/HDR color seam) and `@fret_ui/game` 120/240 Hz AAA HUD craft (`0 B` retained projection, multi-seat gamepad/touch isolation, noisy-3D legibility, zero-trust Mod masks).

## 6-Step Component Polish & Rewrite Loop

1. **Identify the Aesthetic Tier & Sibling Scope.** Classify the target into `@fret_ui/app` (Nova), `@fret_ui/studio` (Precision Workbench), or `@fret_ui/game` (120/240 Hz HUD). Never mix aesthetic idioms across tiers (for example, do not stamp DCC heavy borders onto App Nova controls, or slow popups onto 120 Hz HUD readouts). List every sibling component that shares the same skin, token, or interaction pattern so defects are swept horizontally in one pass.
2. **Pre-Flight `T1`–`T18` & Product Subtraction Check.** Before editing, check applicable traps in [compound-design-traps.md](references/compound-design-traps.md) and subtract defensive chrome rather than layering patches: remove redundant indicators, unrequested footers, harsh resting borders, and mechanical pressed/selected clutter that fight the benchmark design language.
3. **Run a 3-Perspective Audit Against Upstream Source.**
   - *Headless behavior & semantics* (`fret-base`, `fret-a11y`): keyboard matrix, focus trap/return, controlled receipts/veto, dismissal, ARIA roles/relations, `a11y: .decorative` vs `visible: false`, and `Secret<T>` redaction.
   - *Skin craft, geometry & motion* (`.fret`): exact upstream proportions (height, horizontal padding, font weight, concentric radii, elevation rings, scrim opacity), flat `row`/`col`/`flow`/`grid`/`stack`/`frame` topology, single-slot `w`/`h`, pure-static `skin` + `O(1)` `when` rules, `rem` + `RatioScale` 2× scaling, logical RTL edges + physical `.ltr` islands, and appearance-snap safety (no crossfade FOWT on theme/route switches).
   - *Engine & chaos edges* (`fret-core`, `fret-host`, kits): `PointerLease::claim_pressed`, single-turn live redraw with `0ms` artificial advance, window-blur/capture recovery, multi-seat isolation, ancestor-clipped local portals (`@portal_host(space: .local)`), `IS_EXITING_SNAPSHOT` stripping, `0 B` continuous interaction/render allocs, and `WakeDemand::Parked` idle quiescence.
4. **Rewrite Cleanly onto Canonical Primitives.** Collapse duplicated skins and monolithic facades onto shared compound primitives (`export(package)` helpers + typed `skin`s), preserve exact `as export part ...: Skin<...>` Mod capability masks (verified by `fret api-check`), and keep trees flat.
5. **Verify Visually & Behaviorally on Real GPU Hardware.**
   - Run `fret fmt --check`, `fret check <pkg> --deny-warnings`, `fret api-check` (against baseline), `python3 tools/sync_registries.py` + `--check`, and `cargo test --manifest-path kits/Cargo.toml -p fret-ui-assets --test parity`.
   - Run real single-turn interaction tests, `craft_oracle`, `completeness_matrix`, and real GPU pixel/golden tests (`gpu_goldens`).
   - **Mandatory visual inspection**: capture and inspect rendered PNGs via `read_file` across Light, Dark, High Contrast, RTL, 2× text scale, narrow viewports, and zoomed corner/divider crops — never sign off on visual polish from test exit codes alone.
6. **Fix Once, Ratchet Forever.** Record every systemic authoring, styling, layout, or Mod-compatibility trap in `docs/component-craft-standards.md` Section 5 and lock it permanently into `fret check` lints, `fret fmt`, `fret preview --check`, `tools/check_boundaries.py`, or `craft_oracle` / `gpu_goldens` in the same change.
