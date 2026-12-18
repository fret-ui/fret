# `fret-dopesheet`

Hostless nonlinear timeline, dope sheet, F-Curve editor, and NLE adapter for Fret backed by
[`dopesheet`](https://crates.io/crates/dopesheet) (`0.2.0`) and `fret-canvas` (`Painter2D`).

- `#![forbid(unsafe_code)]`, hostless, `wasm32-unknown-unknown` compatible, zero ambient clocks.
- Renders `dopesheet::view::TimelineViewSnapshot` directly into Fret's shared `DrawList` ABI
  through `PaintOverlay` with zero steady-state frame heap allocations.
- Projects playhead readouts, track headers, transport state, and selected-key properties into
  `fret-data::DataStore` for declarative `.fret` studio toolbars and inspectors.
- Optional pass-through Cargo features: `serde`, `gltf`, `otio`, `parallel`.
