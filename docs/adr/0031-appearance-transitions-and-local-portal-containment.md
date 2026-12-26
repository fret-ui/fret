# ADR-0031: Appearance Transition Snapping and Local Portal Containment

- **Status**: Accepted
- **Date**: 2026-12-26

## Context & Decision Drivers

- Switching light/dark/accent themes or revealing previously hidden tabs, dock panes, and overlays triggered ambient `@transition` interpolation from stale cached colors or hidden-state values (producing visible white-to-dark flashes across surfaces).
- In-host overlays mounted with `@portal_host(space: .local)` inside scrolled or transformed containers could bleed translucent modal scrims, backdrop blurs, hit regions, and AccessKit nodes outside enclosing ancestor clip bounds (including rounded or rotated clips).
- Naive recursive portal-clip traversal degraded exponentially ($O(2^N)$) on nested local portals and risked heap spills on deep (>32) ancestor chains, violating Fret's `0 B` steady-state frame budget ([ADR-0020](./0020-data-driven-motion.md), [ADR-0021](./0021-shared-drawlist.md)).
- Under [ADR-0007](./0007-lexical-themes.md), [ADR-0013](./0013-retained-lifecycle.md), and [ADR-0017](./0017-semantic-projection.md), appearance snapping and portal containment must hold identically across `fret-core`, `fret-data`, `fret-a11y`, and `fret-host` without per-component workarounds.

## Decision Outcome

1. **Outermost Style-Reconciliation Transactions & Frame-Zero Snapping**:
   - `UiTree` / `MotionState` tracks an explicit `reconciliation_depth` (`begin_style_reconciliation` / `end_style_reconciliation` / `end_frame_style_reconciliation`) spanning controller re-projection, `container.w` layout feedback, cold mounts, reloads, and shared-`UiTree` multi-mount batches before advancing motion.
   - Appearance mutations (`Environment` color-scheme/high-contrast changes including `None <-> Some`, `set_themes`, `@theme` scope mount/unmount walked along `ThemeScopes` lexical ancestry across portals and reparented slots) and hidden-to-visible reveals (effective `Display::None -> visible`, `set_control_hidden(false)`, and dock/tab `A -> B -> A` re-reveal across native and headless hosts) arm subtree or surface snap barriers so updated styles settle immediately on frame 0 without cross-fading stale visuals.
   - Explicit `STARTING` enter transitions stamped with `from_starting_tick` survive same-tick reveal snaps, while `set_control_hidden(true)` commits in-flight transition targets onto retained styles before clearing active tracks; settlement reuses preallocated `MotionState` scratch buffers (`0 B` warmed allocations).

2. **Symmetric, Linear, Zero-Alloc Local Portal Containment**:
   - Unified route-clip replay (`visit_route_clips`, `RouteClip`, `push_portal_ancestor_clips`) applies non-axis-aligned ancestor contours (rounded `ClipBox`, rotated/projective `ClipBox`, `ClipPolygon`) in exact `world.matrix()` identically across `DrawList` paint, modal scrims, `BackdropBlur`, `FocusClip`, hit-testing, and `fret-a11y` clipped bounds, while preserving `PortalClip::Surface` escape and `PortalClip::Surface + PortalModal::Local` panel-scoped modal occlusion.
   - Fixed-size 32-node stack-chunked `walk_ancestors_rev` and `walk_portal_links_rev` (depth-guarded by `layers.len() + 1`) guarantee $O(N)$ linear traversal and `0 B` steady-state heap allocations across arbitrary ancestor and nested-portal depths.
   - `FrozenLayer` snapshots exiting portal space, modal space, and ancestor clips together so live and exiting content, scrims, and blurs remain geometrically synchronized.
   - Offscreen panel-clipped local portals cull rotated/blurred descendants (`0` `DrawCmd`s) and unpublish from `SemanticPresentation` in `fret-a11y` (lifting modal occlusion and rejecting stale accessibility targets) until scrolled back into view.

## Consequences & Trade-offs

- **Gains**: Eliminates theme-switch flashes and scrolled overlay/scrim bleeds engine-wide across every registry and host; keeps nested local portals $O(N)$ and steady-state `0 B` across paint, hit-testing, motion, and AccessKit.
- **Costs**: Host and data-layer flush entry points must pair style reconciliation transactions cleanly (including error paths), and `FrozenLayer` retains an immutable clip snapshot for the duration of an overlay's exit track.

## Considered Options

- **Engine-Level Reconciliation Snap Barriers & Unified Route-Clip Replay (Chosen)**: Selected because it matches modern compositor/CSS-transition-suppression practice, eliminates per-component hacks, and guarantees paint/hit/a11y geometric symmetry.
- **Component-Level `@transition` Opt-Outs and AABB-Only Portal Rects**: Rejected because every component author would have to re-implement flash suppression manually and AABB clipping mismatches rounded/rotated paint contours and leaks offscreen modal scrims/AccessKit nodes.
