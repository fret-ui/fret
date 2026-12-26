# ADR-0029: Pre-v0.1.0 `@fret(1)` Ergonomics and Controller/Mod Structural Decoupling

- **Status**: Accepted
- **Date**: 2026-12-26

## Context & Decision Drivers

- Dogfooding `@fret(1)` across 150+ official components in `@fret_ui/app`, `@fret_ui/studio`, and
  `@fret_ui/game` demonstrated high clarity for application page authoring, while exposing seven
  recurring authoring and maintenance traps for reusable component library authors and AI agents:
  1. Writing `inout x: T? = null` implicitly allocated a local backing slot that silently shadowed
     headless `default_*` props (`T1`), while wrapper event relays (`T2`), slot fallback relays
     (`T3`), and single-site `...root` expansion forced verbose prop/event duplication.
  2. Flat nested `when` blocks in `skin` caused combinatorial boilerplate (`&& !.disabled` repeated
     dozens of times) and cross-skin state clobbering, while `@visual_from` could not distinguish
     parent hover from child self-hover.
  3. Joined strips (`ButtonGroup`, `ToggleGroup`) lacked structural `.first_item`/`.last_item`
     states, and nested surfaces hand-computed concentric corner radius subtractions.
  4. Sharing `as export part` between headless controller behavior wiring and third-party `@mod`
     visual skinning caused nested display components (`Card` exporting `part panel`) to collide
     with enclosing controllers (`Tabs`, `Menu`, `ItemSlot`, `T8`).
  5. Coupling slot typography inheritance to the caller's lexical theme parent caused caller
     `text(...)` passed into inverted surfaces (`Tooltip`, High Contrast pills) to inherit invisible
     ink (`T7`), while `text` and `icon` defaults required repetitive `selectable: false`,
     `a11y: .decorative`, and `hit: .none` boilerplate (`T15`).
  6. Headless controls accepted stringly-typed enum props (`"manual"`, `"keep"`) and lacked
     low-ceremony static local token overrides (`@theme(patch: { ... })`).
- Fret has not yet released `v0.1.0`; resolving these structural couplings before first public
  release avoids locking permanent compatibility baggage into `@fret(1)` and `.fretb`.

## Decision Outcome

Amend the pre-`v0.1.0` `@fret(1)` language, `.fretb` ROM tables, and runtime contracts
(refining specific clauses of [ADR-0004](./0004-single-node-cascade.md),
[ADR-0006](./0006-reactive-state.md), [ADR-0012](./0012-skin-agnostic-controls.md), and
[ADR-0027](./0027-compound-primitives-over-frozen-v1.md) while preserving all eight physical
invariants in `docs/fret-language-spec.md` §0):

1. **Orthogonal Compound Forwarding & Typed Headless Contracts**:
   - Split `inout` ownership into three unambiguous forms: `inout x: T` (required controlled port),
     `inout? x: T` (zero-slot pure relay; `= Expr` is a hard error `E414`, and `Bool?` does not
     silently coerce to `Bool`), and `inout x: T = state(Expr)` (explicit local uncontrolled slot).
   - Add symmetric explicit forwarding `export slot [ { a, b = c } ]` and multi-branch `export on`
     (wildcard `*` forwarding remains permanently forbidden so public ABI and Mod surfaces stay
     explicit).
   - Add standard capability aliases (`Props<Control>`, `Props<Surface>`) and disjoint, path-complete
     root partitioning (`...root<Layout, Paint, Motion>` + `...root<Typography, A11y>`).
   - Type built-in `headless::*` configuration props with Prelude enums rather than raw strings.
2. **CVA `match` Skins, Fixed 3-Tier Layer 3 Precedence, and Explicit Child State Subscriptions**:
   - Support exhaustive `match` (including tuple variants) and `else when` ladders inside `skin`
     and node rule blocks, compiled into the bounded static ROM LUT (`<= 64` variants, `<= 512`
     specialized entries after unreachable-state pruning).
   - Lock Layer 3 dynamic precedence into three fixed semantic tiers (never CSS predicate-count
     specificity):
     - **Tier 3.1**: Regular model and transient interactive states (`.hover`, `.pressed`,
       `.focused`, `.focus_visible`, `.dragging`, `.drop_target`), automatically gated with
       `&& !.disabled` when `.disabled` is not named.
     - **Tier 3.2**: Explicit `.disabled` rules (including `when .disabled && .focus_visible` for
       focusable `aria-disabled` controls such as loading buttons or roving disabled tabs/items).
     - **Tier 3.3**: Accessibility preference overrides (`.high_contrast`, `.reduced_motion`).
   - Allow direct intra-component `when &handle.<pseudo_state>` reads (preserving distinct parent
     vs self pseudo-states) and cross-component nominal `state_scope <name>` strictly within the
     same non-portal descendant tree (`O(1)` mount-cursor binding; crossing `@portal` is a compile
     error).
3. **Pure `@item_group` Boundary States and Single-Pass `.concentric` Radii**:
   - `@item_group` maintains `.first_item` and `.last_item` (`PseudoStateMask` widened to `u32`,
     `O(1)` boundary updates on structural changes) with zero implicit negative margins or hidden
     z-index mutations.
   - Add logical edge-pair radii (`radius_start`, `radius_end`, `radius_top`, `radius_bottom`) and
     paint-domain `radius: .concentric` / `.parent_radius`, resolved in a `16 B` preorder paint
     stack frame using `min(border_h + pad_h, border_v + pad_v)` per corner so wide horizontal
     padding never collapses circular corner arcs and Taffy layout remains completely untouched.
4. **Decouple Headless Controller Wiring (`@wire`) from Visual Mod Skinning (`as export part`)**:
   - Bind headless controller structural roles via nominal `wraps headless::<Controller>::<Role>`
     (on exported compound primitives) and `@wire(headless::<Controller>::<Role>)` (on internal
     nodes), lowered into a fixed `2 B` ROM field `(ControllerTypeId(u8), SubRoleId(u8))` across
     all 50 built-in controllers (`0 B/node` RAM; sparse verified edge metadata only for complex
     multi-role kit bindings).
   - Reserve `as [export] part` exclusively for visual skinning and `@mod` overrides. Runtime
     controllers never inspect visual `part` names, eliminating cross-component visual collisions,
     while retaining unified structural ownership checks for nested same-kind controllers (`Tabs`
     inside `Tabs`) and `Display::Contents` trigger delegation (`T9`).
   - Third-party `@mod` packages are forbidden by both compiler and `fret-loader` from declaring
     `@wire`, `state_scope`, or `@theme(patch:)` records.
5. **Rendered-Host Slot Typography Inheritance, `SlotSurfaceContract`, and Safe Leaf Defaults**:
   - Separate `NodeTypographySlots` (`8 B/node`, propagated from the rendered slot host parent,
     resetting to `theme_baseline` at `@portal` roots) from lexical `ThemeScopePool(u16)`,
     `context`, and `Secret<U>` scopes (which remain strictly lexical).
   - Add `.inherit` and `.transparent` color sentinels and compile-time `SlotSurfaceContract`
     summaries on component DAG edges so caller slot fills inherit inverted host ink and are
     contrast-checked against the real host backdrop while maintaining independent `Secret<U>`
     information-flow checks.
   - Standardize safe leaf defaults: `text` / `rich_text` default to `selectable: false` (opt in via
     `selectable: true` for copyable diagnostics/documents), `icon` defaults to `a11y: .decorative`
     when `a11y_label` is omitted, and `icon` / `image` without pointer `on` handlers resolve
     `HitMode::Auto` to `.none`.
6. **Pure-Static Inline `@theme(patch: { ... })`**:
   - Allow pure-static token patches (`ConstExpr` and static user `$Token` right-hand sides only;
     zero dynamic `state`/`extern`/`$view`/`$env`) baked at link time into deduplicated static
     `ThemeContextId` tables (`0 B/node` steady-state runtime cost).
7. **Co-Shipped Specification and Authoring Skills**:
   - Freeze B updates `docs/fret-language-spec.md`, `docs/fret-pkg-abi-spec.md`,
     `.agents/skills/fret-authoring/`, and `.agents/skills/fret-component-craft/` in the same
     cutover so specifications and best-practice skills never drift apart.

## Consequences & Trade-offs

- **Gains**: Eliminates `T1`/`T2`/`T3`/`T7`/`T15` and visual-part `T8` footguns at the language
  boundary, cuts reusable skin boilerplate roughly in half, maximizes both human readability and
  first-shot LLM accuracy, and preserves `O(1)` style matching, `0 B` steady-state allocations,
  `#![forbid(unsafe_code)]`, and zero-trust `@mod` isolation.
- **Costs**: One-time breaking pre-`v0.1.0` migration across official registries, stories, inline
  Rust `.fret` fixtures, CLI/LSP/bindgen/editor tokenizer, and `.fretb` loader decoders (mitigated
  by Freeze A -> Freeze B staging and a semantics-verified codemod in
  [Plan 91](../plans/91-arena-ir-compiler-and-pre-v1-dsl-upgrade.md)).

## Considered Options

- **Keep existing `@fret(1)` syntax untouched and patch with lints only**: Rejected because lints
  cannot fix `as export part` controller/Mod namespace coupling, lexical slot ink inversion,
  multi-layer `when` explosion, or `inout = null` ownership ambiguity before public `v0.1.0`
  freeze.
- **Adopt CSS-style descendant selectors, predicate-count specificity, or runtime dynamic theme
  patches**: Rejected because they violate Fret's `O(1)` single-node matching, `0 B` steady-state
  budget, and local reasoning guarantees.
