# Plan 64: `fret-graph` Thin `jellyflow` Consolidation & Retained `.fret` Node Card Mounting

- **Status**: In Progress (Un-deferred — targeting `jellyflow 0.19.0`)
- **Prerequisite**: Plan 63 (Tiered Examples & `node_graph` initial showcase)
- **Goal**: Upgrade `kits/fret-graph` to `jellyflow 0.19.0`, fearlessly delete the ~7,900-line legacy pre-Jellyflow graph engine inside `kits/fret-graph`, turn `kits/fret-graph` into a pure, minimal, idiomatic Fret adapter over `jellyflow 0.19.0`'s zero-allocation two-phase frame loop (on par with `fret-dopesheet` over `dopesheet` and `fret-dockspace` over `dockspace`), add **Retained `.fret` Node Card Mounting** (`MountPlan` -> real `.fret` node subtrees -> measured `NodeMeasurement` & `PortMeasurement::Measured`), and rebuild both Studio `NodeGraph` and `crates/fret-host/examples/node_graph/` to true `jellyflow` Shader Studio visual and interactive craft.

---

## Root-Cause Audit Summary

1. **78.4% Legacy Duplication in `kits/fret-graph`**:
   - Out of 10,118 lines in `kits/fret-graph/src/`, ~7,911 lines belong to the pre-Jellyflow hand-rolled graph engine (`interaction.rs` 3,173 LOC, `render.rs` 1,323 LOC, `geometry.rs` 1,170 LOC, `placement.rs` 663 LOC, `model.rs`/`mount.rs`/`bridge.rs`/`layout.rs`/`minimap.rs`/`lod.rs`/`transaction.rs` 1,582 LOC).
   - Zero production crates under `crates/` and zero examples depend on legacy `GraphController`; only 3 test files (`kits/fret-ui-assets/tests/registries/studio_canvas.rs`, `kits/fret-ui-assets/tests/skins/skin_studio_canvas.rs`, `kits/fret-test/tests/suite/stress_pie_chaos.rs`) and `docs/engine-integration.md` still reference it.
2. **Why Raw `DrawList` Card Painting Looked Boxy & Amateur**:
   - Reference `jellyflow-gpui-kit` mounts real retained UI widget trees for foreground nodes (Flexbox layout, real hover/focus rings, real inline sliders/inputs/color ramps, crisp typography truncation, and layout-measured socket anchors).
   - `JellyflowFretBridge` previously only offered a raw `DrawList` `PaintOverlay` callback, forcing callers to hand-plot pixel coordinates (`x + 11.0 * z`) without real Fret layout, skins, or interactive controls inside cards.
   - Canvas chrome also needed dot-matrix background grid, whisper-quiet translucent comment frames, thin 1.8–2.0px smooth shader noodles with two-tone cast gradients and zero arrowheads, and a single-row studio header bar.

---

## Execution Waves

| Wave | Scope | Key Deliverables |
| --- | --- | --- |
| **W1** | **Retained `.fret` Node Card Mounter & Dot-Grid Canvas (`kits/fret-graph`)** | Build a zero-alloc retained card mounting seam inside `JellyflowFretBridge` (mapping Jellyflow `MountPlan` foreground/measure-only nodes to retained `.fret` component mounts positioned by `NodeLayoutItem`, reading Taffy bounds + `[part="port"]` sockets back into `NodeMeasurement` + `PortMeasurement::Measured`, supporting LOD switching `Full`/`Compact`/`Overview`, port compatibility projection, and live interactive controls inside cards). Upgrade canvas underlay to subtle dot-grid, quiet dark comment frames, and sleek 1.8–2.0px two-tone shader noodles + colored minimap. |
| **W2** | **Fearless Legacy Engine Deletion (`kits/fret-graph` + 3 tests)** | Migrate `studio_canvas.rs`, `skin_studio_canvas.rs`, `stress_pie_chaos.rs`, and `docs/engine-integration.md` to `JellyflowFretBridge`; delete all ~7,900 lines of obsolete `GraphController`, `GraphGeometry`, `GraphPlacement`, `GraphRender`, `GraphLayoutSolver`, `GraphMount`, and legacy `stroke.wgsl` shader/tests. Keep `kits/fret-graph` lean (~2,500–3,000 LOC) with full `jellyflow` re-export and zero duplicate engine code. |
| **W3** | **Studio `NodeGraph` & Shader Studio `node_graph` Rebuild & Visual Verification** | Rebuild Studio `NodeGraph` (`registries/fret-ui-studio/src/components/node_graph*.fret` + mirror) and `crates/fret-host/examples/node_graph/` using real `.fret` node card components (compact headers, typed sockets with hover/compatibility states, live inline `DragNumber`/ColorRamp/Plasma swatch widgets, Reroute knots, single-row Studio topbar, live PBR sphere preview + live WGSL preview in Inspector, Dark/Light/HC themes). Verify 0-alloc warmed projection, `WakeDemand::Parked`, RTX 4090 Dark/Light/HC visual parity against Jellyflow Shader Studio, update `docs/media/node_graph_showcase.png`, and check off `[x] NodeGraph` in `docs/studio-visual-checklist.md`. |

---

## Acceptance Criteria

1. `kits/fret-graph/src/` net reduction of `>= 6,000` LOC with zero legacy `GraphController` duplication remaining.
2. Node cards in `node_graph` are real `.fret` components laid out by Fret (`UiTree` + Taffy) with live interactive controls inside nodes and measured port sockets (zero hand-plotted card text/quad math).
3. All `kits/fret-graph`, `fret-ui-assets`, `fret-test`, and `fret-host --example node_graph` suites pass, warmed draw allocates `0 B`, `WakeDemand::Parked` holds at rest, and RTX 4090 Dark/Light captures pass high-resolution `read_file` visual inspection.
