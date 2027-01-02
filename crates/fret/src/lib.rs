//! Fret is a hostless retained UI engine in pure Rust for game HUDs, 3D workbenches,
//! and desktop tools. Author components in `.fret` and update retained UI from your
//! application state. Your host supplies input, assets, and frame time. Present the
//! same draw list in a caller-owned GPU pass or rasterize it into a CPU buffer.
//!
//! # Quickstart
//!
//! Add the `base` and `source` features to try this in a Rust application.
//!
//! ```toml
//! [dependencies]
//! fret = { version = "0.1", features = ["base", "source"] }
//! ```
//!
//! This example compiles a small HUD, mounts it once, and steps three frames.
//! In an application, supply the viewport, scale, and elapsed seconds from your
//! frame loop. Send the session's draw list to your renderer after each step.
//!
//! ```
//! # #[cfg(all(feature = "base", feature = "core", feature = "source"))]
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     use fret::data::{frame::SurfaceFrameInput, runtime::FretBundle};
//!     use fret::{core::layout::ViewportMetrics, prelude::UiSession};
//!
//!     let source = r##"@fret(1)
//! tokens HudColors {
//!     track: Color = #202938
//!     bar: Color = #58d8bc
//! }
//! export component Hud() {
//!     row(w: .fill, h: .fill, pad: 2dp, bg: $HudColors.track) {
//!         frame(w: 72%, h: .fill, bg: $HudColors.bar)
//!     }
//! }
//! "##;
//!     let mut ui = UiSession::new();
//!     let bundle = FretBundle::compile_single_module(source)?;
//!     let mut hud = ui.mount_bundle(&bundle, "Hud", Default::default())?;
//!     for dt in [1.0 / 60.0; 3] {
//!         let input = SurfaceFrameInput::new(hud.root(), ViewportMetrics::new([160.0, 16.0]), 1.0, dt);
//!         ui.step_bundle(&mut hud, input)?;
//!         assert!(!ui.draw_list().commands().is_empty());
//!     }
//!     Ok(())
//! }
//! # #[cfg(not(all(feature = "base", feature = "core", feature = "source")))]
//! # fn main() {}
//! ```
//!
//! For a shipped app, compile assets ahead of time and load the verified bytes
//! with `FretBundle::from_fretb`. Keep one [`UiSession`] per independently laid-out
//! surface. Engines that already own those resources can borrow them directly
//! with [`SurfaceFrame`] and [`UiSurfaceRuntime`].
//!
//! # Architecture and crate map
//!
//! The compiler emits a `.fretb` bundle. The loader verifies it, the data layer
//! mounts it into a retained tree, and a frame settles controls and bindings
//! before layout and paint extraction.
//!
//! | Module or workspace | Responsibility |
//! | --- | --- |
//! | [`core`](https://docs.rs/fret-core) | Retained tree, layout, input, motion, text shaping, and semantics. |
//! | [`data`](https://docs.rs/fret-data) | Reactive store, bundle mounts, bindings, and in-place reload. |
//! | [`base`](https://docs.rs/fret-base) | Headless controls and the owning and split-borrow surface APIs. |
//! | [`render`](https://docs.rs/fret-render) | Backend-independent draw commands, surface geometry, and damage. |
//! | [`wgpu`](https://docs.rs/fret-wgpu) | Records UI into the host's GPU render pass. |
//! | [`cpu`](https://docs.rs/fret-cpu) | Rasterizes UI into caller-owned pixel buffers. |
//! | [`host`](https://docs.rs/fret-host) | Native windowing, event loop, and platform services. |
//! | [`compiler`](https://docs.rs/fret-compiler) | Links, type-checks, and compiles `@fret(1)` packages. |
//! | [`loader`](https://docs.rs/fret-loader) | Verifies compiled bundles and package archives. |
//! | [`kits/`](https://github.com/fret-ui/fret/tree/main/kits) | Companion widgets, UI assets, CLI, language server, binding generator, and test tools. |
//!
//! # Feature flags
//!
//! Cargo enables `core` and `render` by default. Enable the modules your application
//! imports, or set `default-features = false` and choose each module explicitly.
//!
//! | Feature | Enables |
//! | --- | --- |
//! | `core`, `render` | The default retained runtime and draw types. |
//! | `base` | Headless controls, `UiSession`, and `UiSurfaceRuntime`. |
//! | `data` | Data binding, frame inputs, and mounting with verified bundles. |
//! | `source` | Parses and compiles source through `data` (and `host*` when enabled). |
//! | `complex-scripts`, `system-fonts`, `bundled-fonts` | Text shaping, OS font discovery, and bundled Noto Sans for `core` (and `host*` when enabled). |
//! | `wgpu`, `cpu` | GPU and software rendering backends, respectively. |
//! | `host` | The native `winit` shell with automatic WGPU + CPU fallback (`host-wgpu` + `host-cpu`). |
//! | `host-cpu` | CPU-only native `winit` shell (zero `wgpu`/`naga` dependency). |
//! | `host-wgpu` | GPU-only native `winit` shell (omits the CPU fallback). |
//! | `host-dev` | Development hot reload and F12 DevTools for `host`. |
//! | `vello` | Vector layers for the `wgpu` backend (and `host-wgpu` when enabled). |
//! | `devtools` | Runtime inspection and diagnostics (and the F12 host overlay when `host*` is enabled). |
//! | `a11y` | AccessKit semantics projection. |
//! | `canvas`, `inspector`, `driver` | Canvas interaction, property inspection, and automation. |
//! | `syntax`, `compiler`, `loader` | Direct access to parsing, compilation, and binary verification. |
//!
//! # Guides
//!
//! - [Best practices](https://github.com/fret-ui/fret/blob/main/docs/best-practices.md)
//! - [Language specification](https://github.com/fret-ui/fret/blob/main/docs/fret-language-spec.md)
//! - [Engine integration](https://github.com/fret-ui/fret/blob/main/docs/engine-integration.md)
//! - [Embedded Linux](https://github.com/fret-ui/fret/blob/main/docs/embedded-linux.md)
//! - [Architecture](https://github.com/fret-ui/fret/blob/main/docs/architecture.md)
//!
//! [`UiSession`]: https://docs.rs/fret-base/latest/fret_base/struct.UiSession.html
//! [`SurfaceFrame`]: https://docs.rs/fret-data/latest/fret_data/frame/struct.SurfaceFrame.html
//! [`UiSurfaceRuntime`]: https://docs.rs/fret-base/latest/fret_base/struct.UiSurfaceRuntime.html

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[doc(hidden)]
mod semver_doctests;

#[cfg(feature = "a11y")]
pub use fret_a11y as a11y;
#[cfg(feature = "base")]
pub use fret_base as base;
#[cfg(feature = "canvas")]
pub use fret_canvas as canvas;
#[cfg(feature = "compiler")]
pub use fret_compiler as compiler;
#[cfg(feature = "core")]
pub use fret_core as core;
#[cfg(feature = "cpu")]
pub use fret_cpu as cpu;
#[cfg(feature = "data")]
pub use fret_data as data;
#[cfg(feature = "devtools")]
pub use fret_devtools as devtools;
#[cfg(feature = "driver")]
pub use fret_driver as driver;
#[cfg(any(
    feature = "host",
    feature = "host-cpu",
    feature = "host-wgpu",
    feature = "host-dev"
))]
pub use fret_host as host;
#[cfg(feature = "inspector")]
pub use fret_inspector as inspector;
#[cfg(feature = "loader")]
pub use fret_loader as loader;
#[cfg(feature = "render")]
pub use fret_render as render;
#[cfg(feature = "syntax")]
pub use fret_syntax as syntax;
#[cfg(feature = "wgpu")]
pub use fret_wgpu as wgpu;

/// Common types from explicitly enabled modules.
pub mod prelude {
    #[cfg(feature = "base")]
    pub use fret_base::{BaseRuntime, UiSession};
    #[cfg(feature = "core")]
    pub use fret_core::{
        NodeId, SeatId, UiScalePolicy, UiScaleSnap, UiTree, UiValue, layout::ViewportMetrics,
    };
    #[cfg(feature = "cpu")]
    pub use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer, scroll_pixels};
    #[cfg(feature = "data")]
    pub use fret_data::{
        DataStore, MountProfile, SurfaceEnvironment,
        frame::{SurfaceFrameInput, SurfaceFrameResult},
        runtime::FretBundle,
    };
    #[cfg(feature = "render")]
    pub use fret_render::{
        Color, DamageHistory, DamageRegion, DrawList, Rect, SurfaceMapping, UiSurface,
    };
    #[cfg(feature = "wgpu")]
    pub use fret_wgpu::WgpuUiRenderer;
}
