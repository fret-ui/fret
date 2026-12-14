# ADR-0014: Separate Item Identity from Reused Slots

- **Status**: Accepted
- **Date**: 2026-12-04

## Context & Decision Drivers

- A large collection needs retained nodes for a bounded working window.
- Scrolling and reordering can move items or assign an existing slot to a
  different item while input or a deferred edit is still in flight.

## Decision Outcome

Identify collection items by stable logical keys and use reusable retained slots
to present the active window. Base supplies the shared primitives in
[`virtual_axis.rs`](../../crates/fret-base/src/virtual_axis.rs). `VirtualAxis`
merges visible bands, overscan, and pins within the slot budget and appends
variable-height bands incrementally. `ReadingAnchor` preserves a keyed reading
position across geometry changes. Table and Grid pin active editor cells;
`TreeView` pins a row during rename.

A viewport and a windowed `for` select the same `@virtual` adapter and revision.
A row window budgets `capacity` including overscan. A cell window budgets both
axes and their checked product, including frozen bands. Focused and composing
occupants have separate reservations per seat. The mount releases a reservation
when its edit owner retires. The measurement cache keeps a bounded set of keyed
row heights and evicts the farthest unmounted rows as the viewport moves. Absolute
offsets use double precision. A viewport owned by a single virtual window lays
out its rows relative to a nearby scene origin.
A `VirtualCell<T>` uses its ordered row and column keys across reorder.
[Windowed collections](../contracts.md#hostless-seams-retained-mounts-and-virtualization)

`NodePool` can refresh a surviving key's projection while retaining its slot
generation and semantic identity. Component row pools preserve local state for
surviving keys and reset it and its controller sessions on reassignment. Parking
or reassigning a slot retires its occupancy and interaction state. Deferred work
carries the occupancy generation, so a Grid cell that leaves and then returns
under the same key receives a distinct lease.

Resolve virtual focus in two phases: request a logical key for a seat and reveal
it, then focus or publish the active descendant after its current slot has been
bound and laid out. A superseding request, focus ownership change, or surface
presentation change cancels stale work for the affected seat.

Rotate the subtree's external accessibility identity when its slot leaves the
window. Consumers see the old row retire and the next occupant appear as a
distinct row. [Core Contracts](../contracts.md) defines the observable slot and
semantic identity rules.

## Consequences & Trade-offs

- **Gains**: Live presentation cost follows the active window, and a delayed
  action cannot target a different item merely because it uses the same slot.
- **Costs**: Collections need stable keys; reusable slots require explicit reset,
  publication, and liveness checks as occupancy changes.

## Considered Options

- **Key items and reuse generation-checked slots (Chosen)**: Logical identity
  remains stable while presentation storage can be reused.
- **Retain a node for every item (Rejected)**: Presentation memory grows with the
  entire collection even when only a small portion is visible.
- **Identify items by visible row index (Rejected)**: A scroll or reorder can
  silently redirect a pending edit to a different item.
