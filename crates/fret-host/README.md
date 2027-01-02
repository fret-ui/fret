# fret-host

`fret-host` is Fret's optional desktop host for applications that want a native `winit` event loop. It handles windows, input and rendering integration, native accessibility, clipboard access, and file-watched `.fret` reloading.

Create a `HostedSurface` and start it with `AppHost::new(config, surface).on_action(handler).run(())`.
`AppHost` defaults to `FontPolicy::SystemFallback` and `PresentGear::ReactiveDemand`. Use
`FontPolicy::BundledOnly` with the `bundled-fonts` feature for deterministic bundled fonts.
Implement `HostApp` to provide an application model. Use `HostSession` for a multi-pane
workspace or `HostSession::with_gpu` to supply an engine-owned device and its recovery hooks.

If you already own the event loop and render passes, use `fret-core`, `fret-base`, and `fret-wgpu` directly. See the [engine integration guide](https://github.com/fret-ui/fret/blob/main/docs/engine-integration.md) for that route.

## Docking

Use `HostSession::set_dockspace(layout)` with a `dockspace::DockLayout` to present tabs, splits,
grids, edge drawers, and contained floating panes in the primary window. Docking uses
`dockspace::Dockspace` and the hostless `fret-dockspace` kit. Both `fret-host` and
`fret-dockspace` follow the workspace MSRV (Rust 1.100).

`HostCommand::FloatPane` floats a pane inside the primary window. `HostCommand::TearOutPane`
opens a pane in its own `winit` 0.31 window. With desktop pointer coordinates available,
dragging a pane tab off the workspace also opens a window. `HostCommand::DockPane` brings
the pane back. Escape cancels a docking drag and consumes its matching release. The app
approves close requests through `HostApp::on_close`.

Save the upstream dockspace document with stable external item keys to restore the workspace,
including native pane placement hints, at startup. If a pop-out cannot be opened, or its
layout contains several panes, the host recovers its contents into the primary workspace.

## Controls and DevTools

`HostedSurface::controls` is the surface's `fret_base::BaseRuntime`. Create authored controls with
`BaseRuntime::mount`, or compile a module with `fret_base::CONTROL_TAGS`, mount it with
`MountOptions::track_changes`, and call `controls.attach` once before handing the mount to the
host. Return the live mounts from `HostApp::frame_mounts` so that the host can reconcile changes
before layout and input. `fret_host::session::UiSurfaceRuntime` is the Base frame helper used by
`HostApp::flush_surface_mounts`.

`HostApp::ready` receives a `HostEventProxy` that can wake the native event loop
with a `HostEvent` from a worker thread, such as after a watched file changes.

Enable `HostConfig::visual_inspector` to open DevTools with F12 when the `devtools` feature is
enabled. The built-in F12 panel is precompiled (`devtools.fretb`), so `devtools` works
independently of `source` without pulling in the `.fret` parser or compiler. Pick a mounted element
(with live hover box-model highlights and reveal-on-select) to inspect its hierarchy, lazy `.fretb`
style cascade, pseudo-state previews, and mount-local state reset. The Store view edits writable
public paths. Events exposes `Events -> Routing` traces alongside Why-Not diagnostics (input
routing trace, layout blame, wake demand/leases, and node dependencies). Perf renders live
`perf_plot` sparklines and renderer counters, and the Batches control enables GPU batch tracing
(including docked pane-local clipping and translation). Closing the panel restores the surface's
previous observer and releases style captures.

## Native desktop services

`PlatformServices::default()` keeps file dialogs disabled. Call
`install_native_file_dialogs` with a callback that wakes the host, submit a
`FileDialogRequest` through `file_dialog().open(...)`, and collect results by
request ID with `poll_outcomes()`. Windows and Linux serialize dialogs on a
worker. On macOS, call from the main thread because AppKit runs a modal loop.
Cancelling revokes the result on every platform and requests closure on Linux.

Use `ClipboardService::available_formats` to check candidate types before calling
`read_preferred`. A `ClipboardOffer` can carry plain text, HTML, an image, and one
custom binary representation. Submit the offer in one `write_offer` call to keep
fallbacks available to other applications. For external drops, probe
`UiTree::accepts_external_mime` before reading the payload. File delivery still
checks the live target, paths, and size policy.

## Feature flags and rendering backends

`fret-host`'s default feature set is `["backend-wgpu", "backend-cpu", "complex-scripts", "system-fonts"]`:
it ships production-clean (no `.fret` parser/compiler, `notify`, or `fret-devtools`) while honoring
`HostConfig`'s default `HostBackend::Auto` (prefer hardware WGPU and fall back to CPU at startup
when no GPU adapter is available).

- Enable `dev` (or individually `devtools`, `hot-reload`, `source`) during development: `devtools`
  enables the precompiled F12 Visual UI Inspector independently of `source`, while `hot-reload`
  enables `source` and file-watched `.fret` reloading.
- Use `default-features = false` with `features = ["backend-cpu", "complex-scripts", "system-fonts"]`
  (or `fret = { features = ["host-cpu"] }`) for a CPU-only build with zero `wgpu`/`naga` dependency.
- Use `default-features = false` with `features = ["backend-wgpu", "complex-scripts", "system-fonts"]`
  (or `fret = { features = ["host-wgpu"] }`) for a GPU-only build without the software fallback.
- With neither backend enabled, starting a native session returns `HostError::BackendUnavailable`.
  `HostSession::with_gpu` uses the application's GPU and device recovery hooks.

## Software rendering

Use `HostApp::before_cpu_frame` to update software resources through
`SharedCpuContext::renderer_mut()`, and `HostApp::cpu_presented` to read software
frame statistics. Mutating the shared renderer refreshes each window on its next frame.
Include affected surfaces in `FrameRequests::siblings` to schedule those frames.

Desktop software windows present through native persistent buffers (`IOSurface` on macOS,
Win32 DIB on Windows, X11 MIT-SHM on Linux) with automatic `softbuffer` fallback on Wayland or
constrained displays, presenting opaque RGB (translucent pixels are composited over black). In
the browser, await `BrowserPresenter::new(canvas, HostBackend::Auto)`
before acquiring a rendering context for the canvas. Enable `backend-wgpu` for WebGPU or
`backend-cpu` for Canvas2D. With both features enabled, `Auto` tries WebGPU and falls back
to Canvas2D. Select `HostBackend::Cpu` to start directly in Canvas2D. The application drives
the frame loop and configures the WebGPU surface or calls `CpuPresenter::present` with a `DrawList`,
its font resolver, and logical damage.
The canvas backing dimensions are physical pixels, and the Canvas2D output retains alpha.

## Text layout

`HostSession` owns one `TextLayoutCache` and font namespace for all its surfaces. Use
`text_cache_mut()` to register fonts before `run`. If you lay out surfaces during startup, move
the configured cache into the session to keep the same font IDs and cached layouts.

```rust,ignore
use fret_core::text::TextLayoutCache;
use fret_host::session::HostSession;

let mut text = TextLayoutCache::new();
text.register_font_blob(font);
primary.layout(surface, &mut text);
let mut session = HostSession::new(config, primary);
*session.text_cache_mut() = text;
session.run(app)?;
```

`HostApp::before_frame` and `HostApp::on_actions` borrow the session cache. Use the
`SurfaceFrameInput` passed to `before_frame` for layout that respects the window's scale and root
font size. For headless operation, keep one caller-owned cache and pass it to
`HostedSurface::step_with_app` and to the renderer when resolving font IDs from the draw list.

Licensed under either MIT or Apache-2.0, at your option.
