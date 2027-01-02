# Fret Examples & Showcases

Run these commands from the repository root. Examples that read shared showcase assets load this
directory by default; set `FRET_EXAMPLES_DIR` to point to another copy.

All showcase sources declare `export component` entries under `@fret(1)`. Skins use single-node
`when` predicates for control state, and palettes use typed `tokens` and `theme` declarations.
Run the compiler integration test to validate the shared modules ([example source test](../crates/fret-compiler/tests/registries/examples_v1.rs)):

```sh
cargo nextest run -p fret-compiler --test registries examples_v1::
```

---

## Tier 0 — 60-Second Starters

Minimal single-file entry points (`< 100 LOC`, zero test-harness clutter) plus a standalone
multi-file Cargo project template:

| Starter | Entry Point | What It Shows | Command |
| --- | --- | --- | --- |
| **Hello Counter** | [`crates/fret/examples/hello_counter.rs`](../crates/fret/examples/hello_counter.rs) | Minimal desktop window via the `fret` umbrella crate (`HostSession` + `HostApp` + inline `@fret(1)`). | `cargo run -p fret --example hello_counter --features base,source,host` |
| **Hostless Session** | [`crates/fret/examples/hostless_session.rs`](../crates/fret/examples/hostless_session.rs) | Zero-windowing engine loop via `UiSession::publish_bundle` + `CpuUiRenderer` offscreen RGBA rasterization. | `cargo run -p fret --features base,source,cpu --example hostless_session` |
| **Settings Starter** | [`examples/settings-starter/`](./settings-starter/) | Standalone settings app with `RouteHost`, typed bindings and hot reload. A `LeaveGuard` opens an in-app `.fret` dialog to keep or discard unsaved proxy changes. | `cargo run --manifest-path examples/settings-starter/Cargo.toml` |

---

## Tier 1 — Flagship Showcases (App · Studio · Game)

### App Flagships

#### Enterprise Workbench (`enterprise_dashboard`)

Monochrome `shadcn/ui Zinc` + Linear-inspired desktop workbench on `AppHost` with `RouteHost`
multi-page navigation (Tasks, Analytics, Settings with dirty-draft `LeaveGuard`), a 1,000-row
virtualized task list, filters, nested `Dialog` + `Select`, `cmdk`-style `Ctrl/Cmd+K`
`CommandPalette`, Dark/Light/High-Contrast palettes, and live LTR/RTL switching.

[![Enterprise Workbench in pure monochrome Zinc Dark](../docs/media/enterprise_dashboard_showcase.png)](../crates/fret-host/examples/enterprise_dashboard/)

```sh
cargo run --release -p fret-host --example enterprise_dashboard
cargo run -p fret-host --example enterprise_dashboard -- --capture "$FRET_CAPTURE_DIR"
```

#### Pixel Art Water Tracker (`water_tracker`)

Built on `AppHost` with live window-move fluid inertia (`HostApp::on_window_moved`). Pour a glass,
stir the surface, or shake the window; two masked copies of the volume readout follow the pixel
waterline cleanly once the falling stream lands. Reach two liters to see the koi leap, then undo a
glass to start a vortex. Inspired by [Aadi Chowdhury](https://x.com/AadiChowdhury7/status/2134355586468684206).

[![Water Tracker v2 with a tilted 1.50 L readout](../docs/media/water_tracker_showcase.png)](../crates/fret-host/examples/water_tracker/)

```sh
cargo run --release -p fret-host --example water_tracker
FRET_REDUCED_MOTION=1 cargo run -p fret-host --example water_tracker
cargo run -p fret-host --example water_tracker -- --capture "$FRET_CAPTURE_DIR"
```

#### Move Planner — Streaming Native UI (`streaming_ui`)

Drag the budget slider as the calculator streams in via progressive `reload_streaming`. Drafts,
pointer capture, and focus survive new controls arriving with zero WebView. Inspired by
[OpenAI Engineering’s Intelligent UI article](https://openai.com/index/how-we-built-intelligent-ui/).

[![Move Planner with live mortgage estimates for three cities](../docs/media/streaming_ui_showcase.png)](../crates/fret-host/examples/streaming_ui/)

```sh
cargo run --release -p fret-host --example streaming_ui
cargo run -p fret-host --example streaming_ui -- --capture "$FRET_CAPTURE_DIR"
```

#### Official Component Gallery (`gallery`)

Switch between App, Studio, and Dual Coexistence (an App 36 px `Dialog` inside a Studio 28 px
workspace), plus every standalone story. Toggle Dark, Light, and High-Contrast palettes and LTR or
RTL layout direction to try controls, overlays, resizable `PropertyRow` dividers, and clipboard
actions. Set `FRET_REGISTRIES_DIR` to point to another copy of `registries/`.
[App catalog](../registries/fret-ui-app/src/index.fret) · [Studio catalog](../registries/fret-ui-studio/src/index.fret)

```sh
cargo run --release -p fret-host --features hot-reload --example gallery
cargo run -p fret-host --features hot-reload --example gallery -- --headless
```

### Studio Flagships

#### Shader Studio Node Graph (`node_graph`)

Interactive Studio shader node-graph workbench on `AppHost`, `kits/fret-graph`, and
`jellyflow 0.17` (`JellyflowFretBridge`). Exercises two-tone cast-gradient shader noodles, backdrop
groups, crossing-gap routing, smooth pan/zoom, minimap, keyboard `TabNavigationPolicy` traversal,
transactional Undo/Redo, and Dark/Light/High-Contrast themes.

[![Shader Studio Node Graph with two-tone cast-gradient noodles](../docs/media/node_graph_showcase.png)](../crates/fret-host/examples/node_graph/)

```sh
cargo run --release -p fret-host --example node_graph
cargo run -p fret-host --example node_graph -- --capture "$FRET_CAPTURE_DIR"
```

#### Zero-Copy 3D Editor (`editor`)

Pairs the Studio registry with a live 3D viewport via `dockspace` split panes, tabs, and tear-out
floating panels, a 10,000-node scene hierarchy, a 100,000-row virtualized log console, reflected
multi-selection editing with transactional Undo, and optional Vello vector curves in one encoder
submission. [Editor layout](./editor.fret) · [Integration guide](../docs/engine-integration.md)

```sh
cargo run --release -p fret-host --features devtools --example editor
cargo run -p fret-host --features devtools --example editor -- --headless
cargo run -p fret-host --features vello,devtools --example editor -- --headless
cargo run -p fret-host --features devtools --example editor -- --smoke
cargo run -p fret-host --features devtools --example editor -- --smoke-drag
```

#### DataTable Workbench (`table_showcase`)

Interactive Studio asset table backed by `fret-table` and `gridloom-core 0.2`: multi-level column
header groups, pinned left/right columns, click and Shift+click multi-column sorting, drag-to-reorder
headers, live divider resizing and double-click auto-fit, TreeGrid disclosure with
`PreserveExpansion`, root grouping with sticky headers and aggregates, live facet filter chips,
variable row heights, 10,000-row dual-axis virtualization, marquee cell selection, and bounded
TSV/CSV clipboard export. [Example source](../crates/fret-host/examples/table_showcase.rs) · [Table kit](../kits/fret-table/README.md)

```sh
cargo run --release -p fret-host --example table_showcase
cargo run -p fret-host --example table_showcase -- --headless
```

#### Dope Sheet Editor (`dopesheet_editor`)

Timeline keyframe and clip editor powered by `kits/fret-timeline` and `dopesheet`.
[Example source](../crates/fret-host/examples/dopesheet_editor/)

```sh
cargo run --release -p fret-host --example dopesheet_editor
```

### Game & 3D HUD Flagships

#### Phantom // Rift (`phantom_hud`)

Stylized game HUD that interleaves a live Reverse-Z 3D arena between HUD layers inside the caller's
main `wgpu::RenderPass` on the shared [custom-pass window host](../crates/fret-host/examples/support/custom_pass_host.rs).
Exercises 2.5D panels, alpha cut-ins, radial cooldowns, alpha hit testing, controller-first
navigation, and zero-allocation warmed updates.
[Example source](../crates/fret-host/examples/phantom_hud.rs) · [HUD asset](./phantom_hud.fret) · [Headless tests](../crates/fret-host/tests/phantom_hud.rs)

```sh
cargo run --release -p fret-host --example phantom_hud
cargo test --release -p fret-host --test phantom_hud warmed_frame_has_no_heap_allocations -- --nocapture
```

#### Three Kingdoms Tactical Menu (`three_kingdoms_menu`)

Persona-inspired RPG menu showcase interleaving an animated WGSL stage shader with `@fret(1)`
staggered spring menus, character portraits, equipment/skill/item/status sub-menus, and
gamepad/keyboard navigation on the shared [custom-pass window host](../crates/fret-host/examples/support/custom_pass_host.rs).
[Example source](../crates/fret-host/examples/three_kingdoms_menu.rs) · [Menu asset](./three_kingdoms_menu.fret)

```sh
cargo run --release -p fret-host --example three_kingdoms_menu
cargo run --release -p fret-host --example three_kingdoms_menu -- --capture "$FRET_CAPTURE_DIR"
```

#### Game HUD & Diegetic 3D UI (`embedded_3d_sandbox`)

Nine-slice HUD frame, cooldown glow, additive particle burst, projected world-space 3D panel with
scene-collider depth occlusion, gamepad navigation, and live English/Hebrew RTL switching.
[HUD layout](./sandbox_hud.fret) · [Cooldown material](./hud_glow.wgsl) · [Particle material](./hud_particles.wgsl)

```sh
cargo run -p fret-wgpu --example embedded_3d_sandbox
cargo run -p fret-wgpu --example embedded_3d_sandbox -- --headless
```

To run the same scene in a WebGPU browser, compile with `wasm32-unknown-unknown` and serve over
localhost using the lockfile's `wasm-bindgen-cli` version (`0.2.130`):

```sh
rustup target add wasm32-unknown-unknown
cargo build --target wasm32-unknown-unknown -p fret-wgpu --example embedded_3d_sandbox
wasm-bindgen --target web --out-dir target/fret-webgpu \
  target/wasm32-unknown-unknown/debug/examples/embedded_3d_sandbox.wasm
python3 -m http.server 8000 --bind 127.0.0.1
```

Open [the canvas page](http://127.0.0.1:8000/examples/embedded_3d_sandbox.html) ([source](./embedded_3d_sandbox.html)),
or run `python3 examples/verify_embedded_3d_sandbox.py` with Playwright + Chromium to verify
Reverse-Z depth, glass over resolved scene, and DPR 1/2 input.

#### Live HUD and Visual UI Inspector

Live hot-reload HUD with F12 Visual UI Inspector (box model picking, batch-break counters,
pseudo-state preview, writable Store editing, and `< 16 ms` save-to-submit latency verification).
[HUD](./hud.fret) · [Theme](./hud_theme.fret) · [Atlas](./hud_assets) · [Cooldown shader](./hud_glow.wgsl)

```sh
cargo run --release -p fret-host --features dev --example live_hud
cargo run --release -p fret-host --features dev --example live_hud -- --headless
cargo run -p fret-host --features dev --example live_hud -- --headless-input
```

---

## Tier 2 — Focused Recipes & Engine Integrations

| Recipe / Bridge | Location | Command / Guide |
| --- | --- | --- |
| **Resource Producers** | [`crates/fret-host/examples/resource_producers/`](../crates/fret-host/examples/resource_producers/README.md) | `cargo run -p fret-host --example resource_producers` (`asset://`, `ninepatch://`, `rt://`, stale async banner discard & retry). |
| **egui Coexistence** | [`examples/egui-coexistence/`](./egui-coexistence/) | Renders Fret and `egui` together in one `wgpu` pass. |
| **Bevy Bridge** | [`bridges/fret-bevy/`](../bridges/fret-bevy/README.md) | Shared `wgpu::Device`/`Queue` + HDR/MSAA Bevy integration. |
| **C99 FFI Bridge** | [`ffi/fret-ffi/`](../ffi/fret-ffi/README.md) | Zero-dependency C99 `DrawList` packet recording for C/C++ engines. |
| **WebGPU & Canvas2D Demos** | [`site/wasm-demos/`](../site/wasm-demos/) | Live browser gallery, sandbox, Studio workbench, Phantom HUD, and Three Kingdoms at [fret-ui.dev](https://fret-ui.dev). |
