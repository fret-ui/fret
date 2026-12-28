# ADR-0027: Compose Skin Primitives Without New Language Syntax

- **Status**: Accepted (amended by [ADR-0029](./0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md))
- **Date**: 2026-12-25

## Context & Decision Drivers

- Callers across `@fret_ui/app`, `@fret_ui/studio`, and `@fret_ui/game` need composable building
  blocks (for example `SelectRoot`/`SelectTrigger`/`SelectItem`, `DialogRoot`/`DialogContent`/
  `DialogFooter`, `DrawerRoot`/`DrawerContent`/`DrawerHandle`) so application layouts can insert
  icons, badges, media headers, custom triggers, and bespoke footers without prop explosion or
  reimplementing headless interaction state machines.
- The `@fret(1)` language and binary ABI specifications (`v1.0-final`) are frozen; adding bespoke
  compound-component keywords would split official and third-party authoring models and increase
  compiler complexity.
- Existing config-driven facades (`Select`, `Combobox`, `Dialog`, `ConfirmDialog`, `AlertDialog`,
  `Sheet`, `Drawer`), `@virtual` list windows, Mod `export part` surfaces, and `0 B` steady-state
  frame allocation budgets must remain intact.
- Container overlays (`Dialog`, `AlertDialog`, `Sheet`, `Drawer`, `Popover`) host arbitrary nested
  display components (`Card`, `SettingsRow`, `Alert`, `Field`, `PageHeader`) that already export
  generic Mod skinning parts (`title`, `description`, `header`, `footer`, `body`).

## Decision Outcome

Author compound UI primitives as ordinary `@fret(1)` components layered directly over the frozen
v1 language and existing headless `BaseRuntime` controllers ([ADR-0012](./0012-skin-agnostic-controls.md),
[ADR-0025](./0025-source-registries.md)):

1. **Zero-boilerplate composition over four orthogonal v1 primitives**:
   - A compound root declares `wraps headless::*` (generic over `<K>` for keyed value ports such as
     `inout value: K?`) and owns interaction state, focus management, dismissal, and accessibility.
   - Child primitives omit `wraps` and declare `as export part <role>: Skin<...>` so semantic parts
     propagate transparently up to the enclosing controller without manual call-site `as part`
     wiring.
   - Cross-primitive layout and configuration state (`side`, `swipe`, `size`, close-button
     clearance) flows exclusively through typed lexical `provide`/`consume` contexts rooted at the
     owner, keeping controller behavior and presentation single-source-of-truth.
   - Thin wrapper primitives relay slots via `fill name => slot name` (and `fill => slot`) so inner
     default fallbacks survive omission.
2. **Coexisting two-tier public API**:
   - Official registries export both composable primitives (`*Root`, `*Trigger`, `*Content`,
     `*Header`, `*Title`, `*Description`, `*Footer`, `*Close`, `*Item`, ...) and backwards-compatible
     config facades (`Select`, `Combobox`, `Dialog`, `ConfirmDialog`, `AlertDialog`, `Sheet`,
     `Drawer`) built on the same `UiTree` nodes and headless controllers.
   - Standard forms, high-volume `@virtual` lists, and static Mod `export part` contracts stay on
     the config facades while bespoke layouts compose primitives directly.
3. **Controller-scoped part IDs for container controls**:
   - Container controllers use controller-scoped semantic part names (such as `overlay_title`,
     `overlay_description`, `safe_action`, `authored_close`) rather than generic Mod skinning part
     names (`title`, `description`, `header`, `footer`, `body`), preventing bubbling cardinality
     collisions when display components are nested inside overlays.
   - Descendant ARIA linking (`labelled_by` / `described_by`) runs only when the authored content
     node supplies no explicit relation, checks semantic eligibility across ancestors up to
     `content`, and refreshes whenever ancestor visibility or eligibility changes.
4. **Transparent `Display::Contents` wrappers (`asChild` equivalent) and `0 B` traversal**:
   - `fret-base` recognizes `Display::Contents` `trigger` and `close` part wrappers automatically,
     projecting popup semantics and AccessKit `ACTIVATE` onto the wrapped focusable `Button` or
     `HoldButton` (firing `on press` / hold completion alongside overlay open/close across pointer,
     `Enter`, `Space`, and semantic `ACTIVATE`, while honoring `loading`, `disabled`, `read_only`,
     `delegate_open`, and `delegate_close`).
   - Descendant discovery and modal-exit (`has_exit`) verification share one iterative zero-allocation
     DFS tree cursor bounded at nested layer roots so wide wrappers maintain `0 B` steady-state
     allocations and `WakeDemand::Parked`.

Rollout across `@fret_ui/app`, `@fret_ui/studio`, and `@fret_ui/game` is tracked in the
[Compound Primitives & Flagship Depth Tracker](../compound-primitives-roadmap.md) and validated by
Plan 73 ([Select & Combobox](../plans/73-compound-primitives-vertical-spike-select-and-combobox.md))
and Plan 74 ([Modal & Edge Overlays](../plans/74-compound-primitives-wave-a-modal-and-edge-overlays.md)).

## Consequences & Trade-offs

- **Gains**: Third-party package authors get the exact same composition model as official
  registries with zero language-spec expansion, zero VDOM wrapper overhead, preserved `0 B`
  steady-state budgets, preserved Mod compatibility, and familiar `shadcn/ui` v4 / Radix ergonomics.
- **Costs**: Container headless controllers must curate scoped part IDs and enforce zero-allocation
  ancestry scans; boundary and craft oracles (`tools/check_boundaries.py`, `craft_oracle`) maintain
  the closed set of upward-propagating headless activation parts (`trigger`, `close`, `safe_action`,
  `authored_close`) alongside bidirectional catalog/story coverage.

## Considered Options

- **Compose over frozen `@fret(1)` primitives + scoped headless parts (Chosen)**: Preserves the
  frozen v1 language and binary ABI while giving official and external libraries identical
  zero-boilerplate ergonomics and retained-tree performance.
- **Add a dedicated `compound` DSL keyword or implicit parent-child binding syntax (Rejected)**:
  Breaks the frozen `v1.0-final` specification, widens compiler/LSP/ABI maintenance, and privileges
  syntax over ordinary composable components.
- **Keep config-only monolithic components and expand prop lists (Rejected)**: Leads to unbounded
  prop surfaces, forces callers who need custom badges/headers/triggers to abandon headless
  controllers, and breaks `shadcn/ui` v4 authoring parity.
