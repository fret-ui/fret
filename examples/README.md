# Fret showcases

Run these commands from the repository root. Examples load this directory by default.
Set `FRET_EXAMPLES_DIR` to run with a different copy of the assets.

The showcase sources declare `export component` entries under `@fret(1)`. Skins use `when`
for control state, and the HUD palettes use typed `tokens` and `theme` declarations.
Run the compiler integration test to check the shared modules. [Example source test](../crates/fret-compiler/tests/registries/examples_v1.rs)

```sh
cargo nextest run -p fret-compiler --test registries examples_v1::
```

## Native showcases

### Pixel Art Water Tracker

Pour a glass, stir the surface or shake the window. Two masked copies of the volume readout follow the waterline. Reach two liters to see the koi leap, then undo a glass to start a vortex. Inspired by [Aadi Chowdhury](https://x.com/AadiChowdhury7/status/2134355586468684206).

[![Water Tracker v2 with a tilted 1.50 L readout](../docs/media/water_tracker_showcase.png)](../crates/fret-host/examples/water_tracker/)

### Move Planner — Streaming Native UI

Drag the budget slider as the calculator streams in. The draft, pointer capture and focus survive new controls arriving. Inspired by [OpenAI Engineering’s Intelligent UI article](https://openai.com/index/how-we-built-intelligent-ui/).

[![Move Planner with live mortgage estimates for three cities](../docs/media/streaming_ui_showcase.png)](../crates/fret-host/examples/streaming_ui/)

Run either app interactively or add `-- --capture "$FRET_CAPTURE_DIR"` to write the GPU frames and contact sheet. Set `FRET_REDUCED_MOTION=1` to try Water Tracker’s calm mode.

```sh
cargo run -p fret-host --example water_tracker
cargo run -p fret-host --example streaming_ui
```

## Resource producers and animation editing

The [resource producer example](../crates/fret-host/examples/resource_producers/README.md) registers compressed sprites, a shared nine-patch atlas and two render target aliases. Watch a stale banner completion get discarded before an error and retry. The [dope sheet editor](../crates/fret-host/examples/dopesheet_editor/) demonstrates timeline editing.

```sh
cargo run -p fret-host --example resource_producers
cargo run -p fret-host --example dopesheet_editor
```

## Phantom // Rift

The stylized game HUD interleaves a live Reverse-Z arena between HUD layers in the caller's
main pass. It exercises 2.5D panels, alpha cut-ins, radial cooldowns, alpha hit testing, and
controller-first navigation. The headless test drives combat and dialogue and checks warmed
CPU update and extraction allocations.
[Example source](../crates/fret-host/examples/phantom_hud.rs) · [HUD asset](phantom_hud.fret) ·
[Headless tests](../crates/fret-host/tests/phantom_hud.rs)

```bash
cargo run --release -p fret-host --example phantom_hud
cargo test --release -p fret-host --test phantom_hud warmed_frame_has_no_heap_allocations -- --nocapture
```

## Three Kingdoms Tactical Menu

The Persona-inspired RPG menu showcase interleaves an animated WGSL stage shader with `@fret(1)`
staggered spring menus, character portraits, equipment/skill/item/status sub-menus, and gamepad/keyboard
navigation. Set `FRET_CAPTURE_DIR` to a scratch directory for the capture command.
[Example source](../crates/fret-host/examples/three_kingdoms_menu.rs) · [Menu asset](three_kingdoms_menu.fret)

```bash
cargo run --release -p fret-host --example three_kingdoms_menu
cargo run --release -p fret-host --example three_kingdoms_menu -- --capture "$FRET_CAPTURE_DIR"
```

## Game HUD and diegetic 3D UI

```bash
cargo run -p fret-wgpu --example embedded_3d_sandbox
cargo run -p fret-wgpu --example embedded_3d_sandbox -- --headless
```

The HUD uses a nine-slice frame, a cooldown glow, and one additive draw for the particle burst.
Activate Pulse with the mouse, arrow keys and Enter, or a gamepad D-pad and south face button.
Use Theme and Language to switch palettes and switch English to Hebrew with RTL layout.
Click the projected world-space panel. The scene collider blocks hits where it occludes the panel.

The offscreen command checks the scene, depth and pointer arbitration, the atlas and cooldown
pixels, particle draw count and blending, gamepad cue provenance, and theme and locale updates.
[HUD layout](./sandbox_hud.fret) · [Cooldown material](./hud_glow.wgsl) · [Particle material](./hud_particles.wgsl)

### WebGPU

Use a browser with WebGPU enabled. Build the same scene and renderer code for the canvas, then
serve the checkout over localhost. Use the `wasm-bindgen-cli` version in the lockfile.

```bash
rustup target add wasm32-unknown-unknown
cargo check --target wasm32-unknown-unknown -p fret-wgpu --example embedded_3d_sandbox
cargo build --target wasm32-unknown-unknown -p fret-wgpu --example embedded_3d_sandbox
cargo install wasm-bindgen-cli --version 0.2.130 --locked
wasm-bindgen --target web --out-dir target/fret-webgpu \
  target/wasm32-unknown-unknown/debug/examples/embedded_3d_sandbox.wasm
python3 -m http.server 8000 --bind 127.0.0.1
```

Open the canvas and click it to give it keyboard focus. A standard-mapped browser gamepad uses
the same navigation keys as the native demo. The page handles DPR, resize, and pointer coordinate
conversion and loads the same `.fret`, WGSL, and font assets. [Open the demo](http://127.0.0.1:8000/examples/embedded_3d_sandbox.html) · [Canvas source](./embedded_3d_sandbox.html)

With Python Playwright and Chromium installed, run `python3 examples/verify_embedded_3d_sandbox.py`
against the local server. It reads back Reverse-Z depth, isolated HUD pixels, and glass over the
resolved scene. It also verifies press, release, and capture loss at DPR 1 and 2. Use `--executable`
if Chromium is installed outside Playwright.

## Live HUD and Visual UI Inspector

```bash
cargo run --release -p fret-host --example live_hud
cargo run --release -p fret-host --example live_hud -- --headless
cargo run -p fret-host --example live_hud -- --headless-input
```

Move focus between Shield, Pulse, Scan, and Repair using the D-pad or arrow keys and confirm to
start a cooldown. Press F12 to toggle the Visual UI Inspector. Use Pick and click a HUD node to
see its margins, borders, padding, and content bounds. The inspector shows core counters and
GPU batch breaks. Preview Hover, Focus, or Active and edit a writable public path in the Store
view. Authoring and tooling plans are tracked in the [plan index](../docs/plans/README.md).

While the window is open, save a title or theme change, edit the `HOT_GLOW` RGB values, or replace
the atlas descriptor and page. The live HUD sends the RGB as instance data when the rest of the
shader is unchanged. The 3D demo uses the shader's `HOT_GLOW` default. WGSL code edits compile a
new pipeline. Accepted edits preserve focus, scroll, cooldowns, and drafts. Rejected edits leave
the current frame visible. A paired atlas descriptor and image must agree on the page dimensions
before the new revision becomes visible. [HUD](./hud.fret) · [Theme](./hud_theme.fret) · [Atlas](./hud_assets) · [Cooldown shader](./hud_glow.wgsl)

`--headless-input` drives the HUD through Fret's keyboard, gamepad, and pointer paths and checks
inspector picking, box model, pseudo-state previews, and Store editing. `--headless` uses a temporary asset
directory. It checks the 16 ms save-to-submit threshold for blueprint, theme, atlas, and
`HOT_GLOW` color edits and verifies the submitted ring color after each RGB save. A separate
shader body edit checks the new pixels and reports pipeline compilation and save-to-submit
latency. Window presentation follows the display's refresh and compositor.

## Zero-copy 3D editor

```bash
cargo run --release -p fret-host --example editor
cargo run -p fret-host --example editor -- --headless
cargo run -p fret-host --features vello --example editor -- --headless
cargo run -p fret-host --features vello --example editor
```

Select an object in the 10,000-node scene hierarchy, type in the reflected Size field, press
Enter to commit, and undo once to restore the original. The console virtualizes 100,000 log rows
and keeps the latest entry visible while anchored at the end. Open Console and choose Tear Out.
In the floating console, start a drag on Dock Back and release over the main editor. A click on
Dock Back also works. Enable `vello` to composite two vector curve layers in the scene view from
one encoder submission. [Editor layout](./editor.fret) · [Integration guide](../docs/engine-integration.md)

```bash
cargo run -p fret-host --example editor -- --smoke
cargo run -p fret-host --example editor -- --smoke-drag
```

Both smoke modes exercise real native surfaces. `--smoke` docks programmatically and checks the
presented roster and retained console state. `--smoke-drag` waits for the pointer gesture when
prompted, then verifies the returned console state. The headless modes verify input, Undo,
virtualization and rendering offscreen. The Vello variant also verifies the composed curves.

## Official component gallery (App + Studio + Dual Coexistence)

```bash
cargo run --release -p fret-host --example gallery
cargo run -p fret-host --example gallery -- --headless
```

Switch between App, Studio, and Dual Coexistence (an App 36 px `Dialog` inside a Studio 28 px
workspace). Toggle Dark, Light, and High-Contrast palettes and LTR or RTL layout direction to
try the controls, overlays, resizable `PropertyRow` divider, and clipboard actions. Set
`FRET_REGISTRIES_DIR` to point to a different copy of `registries/`.
[App catalog](../registries/fret-ui-app/src/index.fret) · [Studio catalog](../registries/fret-ui-studio/src/index.fret)

## DataTable workbench (`fret-table` + `gridloom-core`)

```bash
cargo run --release -p fret-host --example table_showcase
cargo run -p fret-host --example table_showcase -- --headless
```

Interactive Studio asset table backed by `fret-table` and `gridloom-core 0.2`. Exercise
multi-level column header groups, pinned left/right columns, click and Shift+click multi-column
sorting, drag-to-reorder headers, live divider resizing and double-click auto-fit, TreeGrid
disclosure with `PreserveExpansion`, root grouping with sticky group headers and collapsed-group
aggregates, live status facet filter chips, variable row heights, 10,000-row dual-axis
virtualization, marquee cell selection, bounded TSV/CSV clipboard export, Dark/Light/High-Contrast
themes, and LTR/RTL mirroring.
[Example source](../crates/fret-host/examples/table_showcase.rs) · [Table kit](../kits/fret-table/README.md)
