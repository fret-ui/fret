# <img src="assets/fret-icon.svg" width="36" align="absmiddle" alt="Fret logo"> Fret

**Hostless retained UI in pure Rust for game HUDs, 3D workbenches, and desktop tools.**

[Visit fret-ui.dev](https://fret-ui.dev) · [Open the live WebGPU Safe Game UI Mod Playground](https://fret-ui.dev/demos/playground/) to edit a HUD in place and see how Fret handles invalid mods while preserving the live UI.

Fret gives engines a retained UI layer in the vein of NoesisGUI, Unity UI Toolkit, and Unreal Slate. Author UI in `.fret` and supply state, time, input, and assets from your host. Record into an existing `wgpu::RenderPass`, rasterize into your own pixels with `fret-cpu`, or translate the C99 render packet in another engine. [C and C++ integration](ffi/fret-ffi/README.md) · [Bevy integration](bridges/fret-bevy/README.md)

### Quickstart in your Rust frame loop

Run `cargo add fret --features base,source`. Keep one `UiSession` and its mount
handle across frames. The session attaches the bundle's controls when you mount it.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use fret::data::frame::SurfaceFrameInput;
    use fret::data::runtime::{BundleMountOptions, FretBundle};
    use fret::{core::layout::ViewportMetrics, prelude::UiSession};

    let source = r##"@fret(1)
extern readonly hp: Ratio = "hud.hp"
tokens HudColors {
    track: Color = #202938
    bar: Color = #58d8bc
}
export component Hud() {
    row(w: 1fr, h: 1fr, pad: 2dp, bg: $HudColors.track) {
        frame(w: 100% * hp, h: 1fr, bg: $HudColors.bar)
    }
}
"##;
    let mut ui = UiSession::new();
    let bundle = FretBundle::compile_single_module(source)?;
    let hp = ui.store_mut().path("hud.hp");
    assert!(ui.store_mut().set(hp, 1.0.into()));
    let paths = [hp];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut hud = ui.mount_bundle(&bundle, "Hud", options)?;
    let dt = 1.0 / 60.0;
    for health in [0.9, 0.72, 0.5] {
        let _ = ui.store_mut().set(hp, health.into());
        let input = SurfaceFrameInput::new(hud.root(), ViewportMetrics::new([160.0, 16.0]), 1.0, dt);
        ui.step_bundle(&mut hud, input)?;
        assert!(!ui.draw_list().commands().is_empty());
    }
    Ok(())
}
```

When `HostSchemaHash` stays the same, you can hot-reload HUD layout and styling without rebuilding the Rust host.

Use your engine's viewport, scale, and elapsed time in the loop. With `fret-wgpu`, pass
`ui.draw_list()` and `ui.text()` to `prepare_with_resolver` and record into your active render pass.
[3D sandbox](crates/fret-wgpu/examples/embedded_3d_sandbox.rs) · [Downstream integration receipt](docs/downstream-integration-receipt.md)

ECS and multi-window engines can borrow their existing state directly with the
zero-overhead `SurfaceFrame` and `UiSurfaceRuntime` APIs. [Engine integration](docs/engine-integration.md)

### Commercial use and stability

The Fret stack is **MIT OR Apache-2.0**, so you can ship it in closed-source console games and commercial VST3 plugins. The native runtime evaluates verified `.fretb` data with zero scripting VM and zero JIT. On iOS, data-only OTA updates can change UI within the behavior shipped in the App Store binary. [MIT](LICENSE-MIT) · [Apache-2.0](LICENSE-APACHE)

| Tier | Contract |
| --- | --- |
| **Tier 1 · Frozen** | The `@fret(1)` syntax envelope, the `.fretb` zero-trust verification contract, and the C99 `DrawList` packet POD layout in `fret.h` for ABI version 1. |
| **Tier 2 · `0.x` Evolving** | Rust host ergonomics in `fret-host`, Studio registry components, and integration APIs in `fret-graph` and `fret-bevy`. |

---

## Showcases

### Tahoe Liquid Glass (`liquid_glass`)

Real-time GPU optical refraction on `fret-wgpu` implementing `circleMap` meniscus lensing, 7-band corner-weighted spectral dispersion, live `smin` metaball morphing with damped spring physics, and scrollable full-bleed photography behind floating glass chrome — also available declaratively in `.fret` via `@material("@fret/liquid-glass")`.

[![Tahoe Liquid Glass real-time GPU refraction and morphing showcase](docs/media/liquid_glass_showcase.png)](crates/fret-host/examples/liquid_glass/)

[Run Tahoe Liquid Glass (WebGPU)](https://fret-ui.dev/demos/liquid-glass/)

### Enterprise Workbench (`enterprise_dashboard`)

Monochrome `shadcn/ui Zinc` desktop workbench built on `AppHost`, `RouteHost`, `SidebarProvider(variant: .Inset)`, `WorkspaceTabBar`, and `MetricTile` sparklines, featuring multi-page history with dirty-draft `LeaveGuard`, a 1,000-row virtualized task list, nested `Dialog` + `Select`, a `cmdk`-style `Ctrl/Cmd+K` `CommandPalette`, and live Dark/Light/High-Contrast + LTR/RTL switching.

[![Enterprise Workbench in pure monochrome Zinc Dark](docs/media/enterprise_dashboard_showcase.png)](crates/fret-host/examples/enterprise_dashboard/)

### Shader Studio Node Graph (`node_graph`)

Interactive Studio shader node-graph workbench powered by `kits/fret-graph` and `jellyflow 0.17` (`JellyflowFretBridge`), with two-tone cast-gradient shader noodles, backdrop groups, crossing-gap routing, smooth pan/zoom, minimap, keyboard traversal, and transactional Undo/Redo.

[![Shader Studio Node Graph with two-tone cast-gradient noodles](docs/media/node_graph_showcase.png)](crates/fret-host/examples/node_graph/)

### Pixel Art Water Tracker

Pour a glass, stir the surface or shake the window. Two masked copies of the volume readout follow the waterline. Reach two liters to see the koi leap, then undo a glass to start a vortex. Inspired by [Aadi Chowdhury](https://x.com/AadiChowdhury7/status/2134355586468684206).

[![Water Tracker v2 with a tilted 1.50 L readout](docs/media/water_tracker_showcase.png)](crates/fret-host/examples/water_tracker/)

### Move Planner — Streaming Native UI

Drag the budget slider as the calculator streams in. The draft, pointer capture and focus survive new controls arriving. Inspired by [OpenAI Engineering’s Intelligent UI article](https://openai.com/index/how-we-built-intelligent-ui/).

[![Move Planner with live mortgage estimates for three cities](docs/media/streaming_ui_showcase.png)](crates/fret-host/examples/streaming_ui/)

### Stylized RPG Menu — Three Kingdoms (`three_kingdoms_menu`)

Declarative diagonal masks, opening glass-shatter choreography, sprite-masked swallowtail banners, multi-character state switching, and CJK typography — authored in `.fret` and rendered in one GPU pass.

![Three Kingdoms stylized RPG menu showcase](docs/media/three_kingdoms_showcase.gif)

[Play Three Kingdoms](https://fret-ui.dev/demos/three-kingdoms/)

### Phantom // Rift — Stylized 3D Game HUD

`RenderSlot` interleaves a live Reverse-Z 3D arena between background HUD paint and foreground overlays inside a single caller-owned `wgpu::RenderPass`. Combines tilted 2.5D panels, `DstIn` alpha cut-ins over `BackdropBlur`, radial cooldown fills, pixel-accurate `AlphaHitMask` hit-testing, and eight-way gamepad navigation (`SpatialNav`, `RadialMenu`, `HoldButton`).

![Phantom // Rift stylized 3D game HUD showcase](docs/media/phantom_hud_showcase.gif)

[Run Phantom // Rift in your browser](https://fret-ui.dev/demos/phantom-hud/) | [HUD source](examples/phantom_hud.fret) | [Pass integration](crates/fret-host/examples/phantom_hud/gpu.rs) | [Frame measurements](docs/why-fret.md#phantom--rift)

### Studio — 3D / GPU Workbench

The `editor` example pairs the Studio registry with a live 3D viewport. It provides split panes, tabs, and floating panels via `dockspace`, a virtualized outliner and 100,000-row log console, reflected multi-selection editing with transactional Undo, interactive 1D curve and gradient ramp editors, and on-demand DevTools.

![Studio 3D and GPU workbench showcase](docs/media/studio_workbench_showcase.gif)

[Open the Studio browser workbench](https://fret-ui.dev/demos/studio/) | [Editor source](crates/fret-host/examples/editor) | [Studio registry](registries/fret-ui-studio) | [Frame measurements](docs/why-fret.md#3d-and-gpu-studio-workbench)

---

## Why Fret?

- **You own the loop, clock & render graph (Hostless by default):** Inject frame time, inputs, assets, and locales from your host. Record one shared `DrawList` ABI into your existing `wgpu::RenderPass` across `ScreenOverlay`, `Offscreen` render textures, or depth-tested, ray-picked `WorldSpace3D` panels (`RenderSlot` / `ExternalTexture`), or rasterize dirty rectangles with `fret-cpu`.
- **Enforced runtime budgets, not hype:**
  - **Retained memory:** `<= 8.35 MB` pre-layout (`8.32 MB` measured) and `<= 8.60 MB` post-layout (`8.49 MB` measured) for 10,000 authored nodes on 64-bit in a compact SoA `UiTree`.
  - **Warmed hot path:** `0 B` heap allocations and `0 B` GPU instance/atlas uploads on settled or no-op frames after warmup.
  - **Compact shared ABI:** `DrawCmd <= 64 B`, `QuadInstance <= 64 B`, `GlyphInstance <= 48 B`, `GpuClip == 112 B`; `fret-wgpu` stays capped at 5 built-in WGSL files.
  - **Bounded complexity:** `O(1)` single-node skin predicates and `O(W)` 1D/2D windowed virtualization with frozen headers.
- **Undo-ready host transactions & multi-selection (progressive complexity):** Local UI state stays a one-liner (`open <=> options_open`). When edits cross into your authoritative host model or a multi-select inspector — whether in a 3D editor, CAD/design tool, DAW, or workbench — native `Begin / Live / Commit / Cancel` edit leases and 4-state `Consensus<T>` (`Same`, `SameNull`, `Mixed`, `Unavailable`) keep your Undo stack as the single source of truth. Pairs with linear HDR & OKLCH colors, multi-seat gamepad/KBM routing (`@input_seat(.hud)`), and translator-ordered inline controller glyphs (`rich_text` + `input_prompt` via Parley `InlineBox`).
- **Safe, stateful hot-reload & zero-trust `.fretb` mounting:** Declarative `@fret(1)` assets link statically without a script VM or closures, computing an auditable **Survivor Map** (`PatchImpactReport`) that preserves focus, scroll anchors, edit drafts, and active IME preedit across structural edits (with atomic rollback on failure). Production builds can mount span-free `.fretb` binaries with **zero source parsing and zero `fret-syntax` dependency**, re-verifying types, write routes, and physical `GpuAdmissionLimits` (offscreen megapixels, backdrop blurs, isolated layers) under active host grants before publishing a frame.
- **Sensitive inputs and Mod isolation** — Set `secret: true` on a text editor to block clipboard copy and cut and redact its value in accessibility and inspection tools. Mark its physical `DataStore` path `PathPrivacy::Secret` to prevent sandboxed Mods from binding, reading, writing, or importing it, even through an allowlist.

---

## Quick Taste: `.fret` + Rust Host

**1. Author the HUD in `src/hud.fret`.** Create a `fret.toml` in the app directory. [Package specification](docs/fret-pkg-abi-spec.md)

```toml
[package]
name = "quick_taste"
version = "0.1.0"
role = "app"
entry = "src/hud.fret"
```

The cast button wraps a headless controller and exposes a paint part for reskinning.

```fret
@fret(1)

extern readonly mana: Int = "player.mana"
action cast(u64) = "hud.cast"

export tokens HudTokens as hud {
    button: Color = #244986
    hover: Color = #2e5da6
    on_button: Color = #fff
    focus: Color = #a6caff
    radius: Length = 6dp
}

export theme high_contrast for HudTokens {
    button = #000
    hover = #292929
    on_button = #fff
    focus = #ffdf6b
}

skin CastButtonSkin {
    h: clamp(44dp, .fit, 72dp)
    pad_x: 14dp
    radius: $hud.radius
    bg: $hud.button
    color: $hud.on_button
    when .hover && !.disabled { bg: $hud.hover }
    when .focus_visible {
        outline: { width: 2dp, color: $hud.focus }
    }
    when .disabled { opacity: 0.5 }
}

component CastButton(label: String, disabled: Bool)
wraps headless::Button {
    event press()

    row(
        skin: CastButtonSkin,
        disabled: disabled,
        align_y: .center,
        a11y_label: label,
    ) as export part trigger: Skin<Paint> {
        text(label, selectable: false)
    }
}

export component SkillBar() {
    row @theme(
        apply: $env.prefers_high_contrast ?
            high_contrast : HudTokens,
    ) {
        CastButton &rift(
            label: f"Cast Rift ({mana} MP)",
            disabled: mana < 25,
        ) {
            export part cast_trigger = trigger
            on press => emit cast(1u64)
        }
    }
}
```

**2. Build and bind the HUD.** Run `fret build src/hud.fret -o src/hud.fretb` and
`fret bindgen src/hud.fret -o src/hud_ui.rs`. Add `mod hud_ui;` to your Rust app.
Enable `core`, `base`, and `data` on `fret`. The generated module also needs direct dependencies on `fret-core`, `fret-data`, and `fret-render`.
Register your host's font bytes, bind the host paths, and mount once.

```rust
use fret::data::runtime::{BundleMountOptions, FretBundle};
use fret::prelude::UiSession;
use hud_ui::{Bindings, Entries, HOST_ACTION_NAMES, HOST_SCHEMA_HASH, ViewModel};

let mut ui = UiSession::new();
ui.text_mut().register_font_bytes(font_bytes);
let bundle = FretBundle::from_fretb(include_bytes!("hud.fretb"), &Default::default())?;
let bindings = Bindings::bind(&bundle, ui.store_mut())?;
let mut view_model = ViewModel::bind(&bundle, ui.store_mut())?;
view_model.set_player_mana(player.mana);
view_model.sync_to_store(ui.store_mut())?;

let mut mount = ui.mount_bundle(
    &bundle,
    Entries::SKILLBAR,
    BundleMountOptions::default()
        .with_extern_paths(&bindings.paths.extern_paths())
        .with_actions(HOST_ACTION_NAMES)
        .with(|options| options.host_schema_hash = Some(HOST_SCHEMA_HASH)),
)?;
```

**3. Update and draw one frame.** The generated `ViewModel` projects the host's `extern readonly` mana into the store. Send surface-local input through `ui.dispatch`, then step the bundle with the host's viewport, pixel scale, and elapsed seconds. Publish queued actions to get the committed effects for your game.

```rust
use fret::core::layout::ViewportMetrics;
use fret::data::frame::SurfaceFrameInput;
use hud_ui::Action;

view_model.set_player_mana(player.mana);
view_model.sync_to_store(ui.store_mut())?;

let input =
    SurfaceFrameInput::new(mount.root(), ViewportMetrics::new(logical_size), scale, dt);
ui.step_bundle(&mut mount, input)?;

let published = ui.publish_bundle(&mut mount)?;
for raw in published.into_actions() {
    if let Some(Action::HudCast(slot_id)) = bindings.decode_action(&raw) {
        game_world.try_cast(slot_id);
    }
}
```

With `fret-wgpu`, prepare from `ui.draw_list()` and `ui.text()`. Wrap the host's active `wgpu::RenderPass` with `UiRenderPass::new` and record with `WgpuUiRenderer::render_screen`. [Renderer integration](crates/fret-wgpu/README.md)

---

## When NOT to Use Fret

- **10-line debug overlays or throwaway engine utilities:** If you want immediate-mode Rust directly reading and mutating `&mut state` with zero data-projection boundary, [`egui`](https://github.com/emilk/egui) is faster to write.
- **Window-first Rust desktop app frameworks:** If you want a batteries-included framework that owns native windows and application dispatch out of the box, look at [`GPUI`](https://www.gpui.rs/) or [`Iced`](https://iced.rs/).
- **Consumer mobile apps chasing platform-native chrome:** Fret does not attempt to mimic iOS Liquid Glass or Android system scroll physics. Use SwiftUI/UIKit or Jetpack Compose with a shared Rust core.
- **Arbitrary HTML/CSS web documents or Turing-complete frontend scripts:** Fret intentionally omits tree combinators, `:has()`, and embedded JS/Lua VMs to guarantee `O(1)` styling, bounded frame costs, and safe untrusted `.fretb` mounting. Use Blitz or a WebView when you need full web semantics.

---

## FAQ

**Why invent `.fret` instead of writing UI in Rust closures or embedding Lua?**
Three concrete requirements that Rust closures and dynamic scripts cannot satisfy together:
1. **Millisecond in-place hot-reload without `rustc` waits** — writable by artists, designers, and Coding Agents while preserving live focus, scroll, and IME state.
2. **Pre-mount verification and sandboxing** — The parser-free `.fretb` loader checks types, write routes, and GPU and layout budgets before mounting. At runtime, [sensitive editors redact their values and the host isolates protected paths from Mods](docs/adr/0033-sensitive-control-redaction-and-physical-mod-isolation.md).
3. **Statically analyzable reactivity** — explicit dependency paths and single-node styling prevent accidental whole-tree relayouts and cascade storms.

**Do I have to use `fret-host` (`winit`)?**
No. `fret-host` is an optional shell. Engines embed `fret-core` + `fret-data` + `fret-wgpu` (or `fret-cpu`) directly inside an existing window, event loop, and render pass.

---

## Native Desktop & Software Rendering

Use the App registry with `fret-host` for launchers, settings and account dialogs, crash reporters, and companion utilities. The App registry shares the binding model and headless controls used by the HUD and Studio workbench. `fret-host` enables both `backend-wgpu` and `backend-cpu` by default (`HostBackend::Auto` prefers WGPU and falls back to `fret-cpu` — native `IOSurface`/Win32 DIB/X11 SHM/`softbuffer` on desktop, or Canvas2D on the web). For a CPU-only build with zero `wgpu`/`naga` dependency, enable `fret`'s `host-cpu` feature (or `fret-host` with `default-features = false` and `features = ["backend-cpu", "complex-scripts", "system-fonts"]`).

[App and Studio registries](registries/README.md) | [Software backend](crates/fret-cpu/README.md) | [CPU host setup](crates/fret-host/README.md#software-rendering)

![App Project Settings dialog over the Studio workspace in the dual-registry fixture](kits/fret-test/tests/goldens/dual-dark.png)

---

## Architecture & Crate Topology

The root workspace enforces `unsafe_code = "forbid"`. The standalone C ABI crate owns pointer validation outside that workspace. Mounting `.fretb` in a runtime-only build needs zero `fret-syntax` dependency. `tools/check_boundaries.py` checks crate layering and the prohibition on `chrono`.

| Layer | Crates / Packages | Role |
| --- | --- | --- |
| **Hostless Kernel** | `fret-core`, `fret-data`, `fret-render` | Compact SoA `UiTree`, incremental `taffy` layout & `parley` text, 2PC `DataStore`, `.fretb` verifier, backend-neutral `DrawList` & `DamageRegion`. |
| **Controls & Workbench** | `fret-base`, `fret-inspector`, `fret-canvas`, `fret-devtools`, `fret-dockspace` | Skin-agnostic headless controls, `Consensus<T>` reflected property editors, 2D vector canvas, on-demand cascade/frame inspector, hostless `dockspace` adapter. |
| **Backends & A11y** | `fret-wgpu`, `fret-cpu`, `fret-a11y` | Caller-owned `wgpu` pass integration (optional `vello`), pure-Rust dirty-rect software rasterizer, incremental `AccessKit` projection. |
| **Optional Shell** | `fret-host` | Standalone `winit` desktop windowing, native accessibility, multi-MIME clipboard, Airspace Firewall, and live hot-reload watcher. |
| **External Bridges** | `fret-ffi`, `fret-bevy` | C99 packet recording for non-`wgpu` engines, and shared-device `wgpu` integration for Bevy. |
| **Language & ABI** | `fret-syntax`, `fret-compiler`, `fret-loader` | Lossless `@fret(1)` parsing, formatting, type checking, package compilation, and binary verification. |
| **Tooling & Kits** | `fret-lsp`, `fret-bindgen`, `fret-cli`, `fret-test` | IDE language server, static Rust codegen, conformance CLI, and stateful/golden harness. |
| **Open Registries** | App, Studio, Icons | `.fret` skins for desktop apps and dense 3D workbenches, plus shared icons. |

---

## Try It

[Browse the interactive Component Library](https://fret-ui.dev/components/) (25 live guides covering 100+ App, Studio, and Game HUD components with copy-ready `@fret(1)` snippets and extracted API tables), explore [14 live WASM showcases](https://fret-ui.dev/demos/), or jump straight into the [Live Playground](https://fret-ui.dev/demos/playground/?story=primitives).

Run from a checkout with Rust 1.100+ and a native `wgpu` adapter:

| Example | Command |
| --- | --- |
| Hello Counter (Tier 0 starter) | `cargo run -p fret --features base,source,host --example hello_counter` |
| Hostless Session (Tier 0 engine loop) | `cargo run -p fret --features base,source,cpu --example hostless_session` |
| Tahoe Liquid Glass (GPU optical showcase) | `cargo run --release -p fret-host --example liquid_glass` |
| Enterprise Workbench (App flagship) | `cargo run --release -p fret-host --example enterprise_dashboard` |
| Shader Studio Node Graph (Studio flagship) | `cargo run --release -p fret-host --example node_graph` |
| Pixel Art Water Tracker | `cargo run --release -p fret-host --example water_tracker` |
| Move Planner — Streaming Native UI | `cargo run --release -p fret-host --example streaming_ui` |
| [Resource producers](crates/fret-host/examples/resource_producers/) | `cargo run -p fret-host --example resource_producers` |
| Phantom // Rift 3D HUD | `cargo run --release -p fret-host --example phantom_hud` |
| Studio 3D workbench | `cargo run --release -p fret-host --features dev --example editor` |
| App & Studio component gallery | `cargo run --release -p fret-host --features dev --example gallery` |

See the full tiered showcase catalog in [examples/README.md](examples/README.md). Layouts, themes, and bindings live in `.fret` assets and reload in place while the application runs.

---

## Verification & Documentation

Every control family is tested across three orthogonal layers: **L1** dual-skin headless interaction tests (proving controls are skin-agnostic), **L2** live `accesskit_consumer::Tree` incremental accessibility & focus audits, and **L3** `ddmin`-shrunk stateful property fuzzing (comparing retained layout against clean-cache Taffy passes on every step), backed by exact CPU pixel baselines and real-adapter GPU goldens.

```bash
cargo fmt --all -- --check
cargo test --workspace
cargo test --manifest-path kits/Cargo.toml --workspace
cargo test --manifest-path fuzz/Cargo.toml --locked --test corpus
cargo clippy --workspace --all-targets -- -D warnings
python3 tools/check_boundaries.py
```

[Architecture Overview](docs/architecture.md) | [Core Runtime Contracts & Budgets](docs/contracts.md) | [The `.fret` Language Specification](docs/fret-language-spec.md) | [Engine Integration Guide](docs/engine-integration.md) | [Why Fret & Peer Comparison](docs/why-fret.md) | [Benchmark Results](benches/fret-bench/RESULTS.md) | [Implementation Plans](docs/plans/README.md) | [Changelog](CHANGELOG.md)

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
