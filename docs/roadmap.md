# Fret Future Roadmap (Version-Agnostic Backlog)

This roadmap groups product and ecosystem work by strategic track. Completed foundations give
context for what remains. The [implementation plan index](plans/README.md) owns active execution,
dependencies, and delivery status.

Every roadmap item MUST preserve Fret's non-negotiable core invariants ([`AGENTS.md`](../AGENTS.md), [`docs/architecture.md`](./architecture.md), [`docs/contracts.md`](./contracts.md)) and aligns with the living capability & layer-boundary matrix in [`docs/ui-semantics-matrix.md`](./ui-semantics-matrix.md):
- **Engine-First, Asset-Driven, Hostless Forever**: Unidirectional hostless crate layering (the UI kernel, `fret-base`, and the workbench crates are independent of graphics, windowing, and game engine SDKs). There is no artificial crate-count cap or per-crate LOC ceiling — split out focused new crates freely whenever a subsystem justifies clean isolation and register its boundaries in `tools/check_boundaries.py`.
- **Sensitive inputs and Mod isolation**. Preserve `secret: true` editor redaction and host-authorized submit. `PathPrivacy::Secret` excludes sandboxed Mods even when a host path is allowlisted. [ADR-0033](adr/0033-sensitive-control-redaction-and-physical-mod-isolation.md)
- **Safe & Compact**: `unsafe_code = "forbid"`, zero core proc-macros, explicit allowlisted built-in `.wgsl` manifest (zero permutation explosion), zero legacy compatibility shims, and compact SoA arenas (`authored_tree_heap <= 8.35 MB`).
- **Anti-HTML/CSS Firewall**: Single-node selectors only, zero CSS cascade or combinator creep, and styled themes/kits live in external `.fret` assets or modular companion crates.

Status legend: `[DONE]` | `[IN PROGRESS]` | `[NEXT]` | `[PLANNED]` | `[EXPLORATORY]`

---

## Track 0 — Immediate Craft & Real-Window Ergonomics (Pre-Tag Polish)

Driven directly by live interactive desktop testing of `gallery` and `editor`:

- **`[DONE]` Core Scroll, Clip & Font Ergonomics (`fret-core`)**
  - Phased trackpad gesture scroll target locking (`ScrollPhase::Started -> Moved -> Ended/Cancelled`, including macOS momentum continuation, dominant-axis selection, zero-range re-routing, and `WHEEL` capture phase preservation) so nested lists never fling the outer page mid-gesture.
  - Self padding-box clipping for single-line / clipped text nodes and editable inputs via shader `clip_rect` (zero extra scissor breaks, without clipping multi-line `Overflow::Visible` selectable prose).
  - Clean native `system-ui` / `ui-monospace` resolution (`SF Pro`/`SF Mono` on macOS, `Segoe UI`/`Cascadia Mono` on Windows) with deterministic bundled fallback (and regional CJK precedence) in headless/golden tests.
- **`[DONE]` Real-Window Drag & Live-Resize Smoothness (`fret-host`, `editor`)**
  - Coalesce high-frequency `CursorMoved` (preserving drag-slop peak excursion) and locked `DeviceEvent::MouseMotion` bursts per event batch before layout/dispatch; skip redundant Taffy layout in `prepare_input_layout` when layout is clean.
  - Single-window fast path for transferable drags (skip synchronous OS WindowServer `native_drop_target` IPC when only 1 window is live).
  - Fix macOS Retina double-scaling on locked `DeviceEvent::MouseMotion` while honoring custom `SurfaceMapping::scale()`.
  - Coalesce `surface.configure()` during live window drag-resize into `redraw()` and drain post-flush pointer-lock unlocks immediately.
  - Request redraw on `editor` 3D camera orbit/zoom (`scene_dirty -> HostCommand::Redraw(SCENE)`).
- **`[DONE]` Reflection Inspector Skinning and `DragNumber` Range Fill (`fret-inspector`, `fret-base`, `@fret_ui/studio`)**
  - Skin every reflected `FieldKind` (`Bool` instant checkbox, `Int`, `Float`, `String`, `Enum`, `Vec2/3/4`, `Color` 4-channel + swatch, `Asset`, read-only) with real Studio components, smart default precision (`2` for floats), hard clipping, and Blender/ImGui-style inline range fill bars on bounded `ScrubNumber` controls (`fill` updates in place without orphaning locked cursor captures).
  - Replace the floating Inspector divider stub with an integrated draggable `PROPERTY | VALUE` header divider clamped to the 44% layout cap and clean section headers.
- **`[DONE]` `@fret_ui/app` & `@fret_ui/studio` Skin and Interaction Defaults**
  - Refine App's light and dark palettes with subtle card elevation, quiet resting borders, recessed dark inputs, a borderless `5px` slider track, and symmetric `PasswordInput` insets. App skins use instant `0ms` press feedback in `when .pressed`, preserve `.invalid` during `.hover` and `.focus_visible`, and contain nested scrolling with `overscroll: .contain` on scroll nodes. High-contrast themes retain the `>= 3:1` and `>= 7:1` targets.
  - Calibrate Studio's `ScrubNumber`, `Vec3Row`, `PropertyRow`, virtualized `TreeOutliner`, `AssetGrid`, `DockTabBar`, `SplitPanel`, `LogConsole`, and `ColorPickerPopover` for dense editor surfaces. The editor demo uses seamless `#182129` viewport framing and exports captures via `--dump-dir`.

---

## Track 1 — Engine Integration & Downstream Architecture Readiness

Distilled from real downstream 3D engine integration audits and Bevy/wgpu embedding patterns:

- **`[DONE]` Pluggable Inspector Undo Sink (`fret-inspector`)**
  - `InspectorController` submits document edits through `TransactionSink`, so the host can record reflected field edits alongside gizmo transforms and hierarchy changes in one Undo history.
- **`[DONE]` Structured Rejection Reasons & Draft-Preserving Inline Feedback (`fret-data`, `fret-base`, `fret-inspector`)**
  - Reflected writes report structured errors to the inspector skin. A rejected field edit retains the user's draft and exposes the reason for inline feedback.
- **`[DONE]` Downstream Engine Embedding Contract Suite (Multi-Viewport, Reload & Quarantine Fixture)**
  - Exercise the [tree and surface contract](contracts.md#tree-and-surface-ownership) in an
    end-to-end fixture modeled on real 3D engine embedding: shared `wgpu::Device`/`Queue`,
    the same HUD at two interactive sizes alongside a Studio viewport and an independent App
    surface, live hot-reload during active pointer/keyboard input, Mod sandbox quota
    quarantine and rollback, HDR + multi-seat HUD composition, and a rejected save leaving
    its confirmation modal open until the host accepts a later request and writes back
    `extern` state.
- **`[DONE]` Zero-Overhead Frame Profiling Seam (`fret-core`, `fret-data`, `fret-wgpu`, `fret-host`)**
  - Add an optional `profile` feature (or host-injected zero-cost `ProfilerSink` / `tracing`
    spans) instrumenting `flush`, `layout`, `extract`, `prepare`, and `record` so embedding
    engines can project Fret's exact microsecond frame costs into Tracy, Puffin, or
    Superluminal with zero mandatory runtime dependencies when disabled.
- **`[DONE]` Optional `hot-reload` Feature on `fret-host`**
  - The default-enabled feature gates `notify`. Hosts with their own watchers can omit it.
- **`[DONE]` Zero-Upload Static UI Regression Gate on 3D Viewport Refresh**
  - Warm `editor --headless`, then redraw only the scene texture. Assert changed scene pixels,
    no UI re-extraction, and zero `instance_upload_bytes` and `atlas_upload_bytes`. Exercise
    resize and view replacement to show the test sees fresh scene output.
- **`[DONE]` Standalone `fret-bevy` Bridge & Adjacent `wgpu` Compatibility**
  - The bridge exercises a shared device, queue, and HDR/MSAA render pass on locked `wgpu 30.0.2`.
    The matrix maps Bevy releases to shared-device requirements and describes the offscreen boundary
    for other `wgpu` versions. [Compatibility matrix](../bridges/fret-bevy/README.md#compatibility)
- **`[DONE]` Downstream Editor Embedding Ergonomics & Stack-Budget Hardening (`fret-compiler`, `fret-data`, `fret-core`, `fret-host`, `fret-ui-assets`, `@fret_ui/studio`)**
  - **Debug 1 MiB stack-frame audit**: box large recursive compiler/mount/layout frames across `fret-compiler`, `fret-data`, and `fret-core` so unoptimized Windows debug binaries with the default 1 MiB main-thread stack compile and mount full Studio workbenches without requiring custom thread stack sizes.
  - **Window chrome slots & offscreen dock composite helper (`fret-host`)**: add typed `WindowChromeSlots` (top MenuBar/Play Bar + bottom StatusBar surrounding a non-zero dock `work_rect`) and a single-call `HostSession::capture_dock_composite(...)` helper for deterministic multi-pane visual regression tests.
  - **Shared read-only `DataStore` fallback across dock panes (`fret-host`, `fret-data`)**: let docked panes read shared host-published state cleanly without duplicating stores per pane.
  - **Borrowed `PackageSourceProvider` & zero-copy tag compilation (`fret-data`, `kits/fret-ui-assets`)**: add a borrowed `PackageSourceProvider` trait in `fret-data` and a zero-copy `BuiltinAssetProvider::compile_app_with_tags` helper in `kits/fret-ui-assets` to avoid cloning source buffers during multi-pane startup.
  - **`studio::ToolStrip` desktop toolbar ergonomics (`@fret_ui/studio`)**: add platform-native shortcut formatting (`Primary+S` -> `Ctrl+S` / `⌘S`), hover/focus tooltips, compact icon-only mode, and visual group separators.

---

## Track 2 — Pro 3D Editor & Studio Component Depth

Inspired by Blender 4.x, Godot 4 Editor, Dear ImGui, and Rerun:

- **`[DONE]` Studio Inspector & Outliner Ergonomics**
  - Collapsible `PropertyGroup` sections with clean disclosure animation and remembered open state.
  - `TreeOutliner` subtle indentation guide lines, hover row highlights, and crisp drop-zone indicators (above / inside / below).
  - Enhanced `ColorPickerPopover`: saved swatches, HDR linear-vs-sRGB toggle, eyedropper hook, alpha checkerboard preview.
- **`[DONE]` `crates/fret-canvas` (`Painter2D` over `CustomMaterial` / `Viewport`)**
  - Reusable 2D immediate-vector/canvas seam for pro-editor widgets without bloating core primitives: animation curve & easing editors, gradient ramp editors, node-graph wires/minimap, audio waveforms, and performance flamegraphs / timeline scrubbers.
- **`[DONE]` Input & Shortcut Polish**
  - `[DONE]` One-axis discrete perpendicular wheel delta folding (preserving two-axis containers and native 2D trackpad scroll).
  - `[DONE]` Automated WCAG contrast guardrails for custom accent token pairings (`accent.text` across `surface.*`, `text.on_accent` across `accent.primary`/`accent.hover`/`accent.active`) in `fret tokens check`.
  - `[DONE]` `ShortcutCatalog` merges built-in editing and navigation shortcuts, host key bindings, and command hints. `MenuRegistry` projects placement, groups, and submenus from `CommandDescriptor`, with platform-native chord labels. [Plan 35](plans/35-command-menus-drag-springs-and-scalable-selection.md)
  - `[DONE]` `Kbd` resolves platform keycaps from an explicit override, inherited context or `$env.shortcut_uses_command`. `KbdSequence` highlights a pending prefix during two-stroke chords. [Plan 58](plans/58-component-infra-adoption-declarative-flip-and-craft-oracles.md) · [Plan 67](plans/67-shadcn-component-parity-and-app-shell.md) · [Plan 83](plans/83-two-key-chords-and-trackpad-physics.md)
- **`[IN PROGRESS]` Native OS Multi-Viewport Plumbing & Multi-Monitor HiDPI Polish (`fret-host` + `dockspace`)**
  - `[DONE]` Native pane tear-out, pointer passthrough and mixed-DPI popup tests are in place. Win32 keeps redrawing during modal moves and resizes. Cross-monitor IME regressions exercise candidate positioning. [Plan 59](plans/59-live-window-move-inertia-showcase-and-best-practices.md) · [Plan 60](plans/60-typed-route-stack-and-native-desktop-services.md)
  - `[PLANNED]` Verify Wayland fractional-scale synchronization, cross-window occlusion and candidate placement during live moves on real desktops.
- **`[DONE]` Studio Window Chrome, Menu Popups & Compact Workbench Controls**
  - Window chrome uses a full-window overlay portal. `MenuPopupBridge` promotes MenuBar popups to native windows where supported and falls back to the portal. Dock chrome has independent active/inactive tab ink, splitter color, and an active-tab indicator. `AssetTile` supports optional caption ellipsis and `LogConsole` supports an optional single-row toolbar. [Plan 38](plans/38-window-overlay-popup-bridge-and-studio-polish.md)
- **`[DONE]` Keyed Table Scroll Anchors**
  - `fret-table` preserves the first visible data or group `TableRowKey` and its intra-row `SubPx` offset across prepend, sort, filter, and grouping changes (plus explicit `window_at_row`), falling back deterministically to the nearest surviving neighbor in prior projected order or `0` when disjoint/empty.

---

## Track 3 — Game Runtime & In-World 3D HUD Production Polish

Addressing the real-world "last 10%" runtime gaps highlighted by Unity UI Toolkit, NoesisGUI, and RmlUi production teams, anchored by an extreme stylized showcase:

- **`[DONE]` Extreme Stylized Game UI Stress-Test Showcase (`phantom_hud`, P5R-Inspired Original Art)**
  - Runnable, 100% original-IP stylized RPG battle & pause HUD showcase over a live 3D arena (`wgpu` zero-copy embed) exercising angled/sheared command menus (`skew-x` / `skew-y` on `Affine2d`), animated halftone & jagged slash shaders (`material-param.*`), per-glyph rotated/inverted typography with hard shadows, polygon/Vello Cut-in masking, spring choreography with `UiCue` audio hooks, and controller-first navigation.
- **`[DONE]` HUD Input and Resource Foundations**
  - Directional `nav-up`, `nav-down`, `nav-left`, `nav-right`, and `nav-trap`, plus
    `pointer-filter=ignore-self` and host-wired `AlphaHitMask` in a `HitFilter`.
  - Scheme-aware `AssetProvider` and host-published texture resolution for sprites and
    viewports. Bundled registries have a SHA-256 asset manifest.
- **`[IN PROGRESS]` Crisp `WorldSpace3D` MTSDF Text & Text Rendering Refinements**
  - `[DONE]` The offline `WorldSpace3D` matrix covers single-channel SDF, coverage/bitmap fallback, raster scale, and CPU/GPU parity. [Plan 39](plans/39-expressive-graphics-liveops-and-gpu-debug-hygiene.md)
  - `[DONE]` Opt-in 3-channel `DistanceFieldMode::Mtsdf` (`Rgba8Unorm`) distance-field atlas with Chlumský edge coloring, contour overlap resolution, automatic EDT fallback, and real-GPU 6×/oblique corner-sharpness and VRAM accounting inside the existing `glyph.wgsl` shader. [Plan 40](plans/40-shared-flip-navigation-mtsdf-and-curved-hud.md)
  - `[DONE]` Continuous dolly sweep measures corner and stem quality, cold atlas bytes, and zero warmed reuploads for bitmap, SDF, and MTSDF. [Tier selection](rendering-calibration.md#world-space-camera-dolly)
  - `[DONE]` Windows 100% DPI calibration gates 11–14 px CPU/GPU parity and legibility on light, dark, and translucent surfaces. [Small-text calibration](rendering-calibration.md#small-text-at-96-dpi)
  - `[DONE]` Native DirectWrite/ClearType and grayscale samples at 96 DPI establish the reference for retaining the current gamma and contrast. [Native calibration](rendering-calibration.md#native-windows-reference)
  - `[DONE]` A shared glyph cache supports prewarming and per-frame budgets. The unified rasterizer supplies coverage, SDF, MTSDF and pixel-crisp text, with separate accounting for private text. [Plan 101](plans/101-unified-text-pipeline-and-shared-glyph-cache.md)
  - `[PLANNED]` Track upstream `parley` vertical-writing (`writing-mode: vertical-rl`) support for CJK diegetic banners and visual-novel layouts without forking text shaping.
- **`[DONE]` Controller and Click-Through HUD Recipes**
  - Completed under archived Plan 14 (`14a`/`14b`): ship copyable wireframe recipes (`Hotbar`, `RadialWheel`, `DialogBox`, `QuestTracker`, `InventoryGrid`) plus an alpha-threshold click-through helper verifying transparent edges pass rays to the 3D scene.
- **`[DONE]` Incremental LiveOps Asset Bundles**
  - Hashed asset manifests support incremental updates of `.fret` sources, Fluent catalogs, and sprite atlases. Host-side LiveOps transactions add prepare, commit, rollback, and generation receipts for texture, font, translation, and theme updates. [Plan 39](plans/39-expressive-graphics-liveops-and-gpu-debug-hygiene.md)
- **`[DONE]` Resource Producer Examples**
  - Shipped in [`crates/fret-host/examples/resource_producers/`](../crates/fret-host/examples/resource_producers/README.md) covering `asset://` compressed textures, `rt://` resolved render targets, `ninepatch://`, and stale async banner discard/retry. [Engine integration](engine-integration.md)
- **`[DONE]` Declarative Inline Sprite Authoring**
  - The `t(..., inline:)` adapter binds inline sprites and icons to Parley boxes, including baselines, RTL layout, accessible alternatives, and paint-only sprite swaps. [Plan 39](plans/39-expressive-graphics-liveops-and-gpu-debug-hygiene.md)
- **`[DONE]` Mobile Keyboard Occlusion and Rotation**
  - The browser host applies keyboard occlusion to surface mapping. Mobile host coverage exercises keyboard show/hide and rotation during IME preedit, including reflow and revealing the focused editor. [Mobile web coverage](../crates/fret-host/tests/suite/wave5c_mobile_web.rs)
- **`[DONE]` Curved Cylindrical HUD Projection (`fret-core`)**
  - Hostless cylindrical `WorldUiCylinder`, `WorldUiGeometry`, and `WorldUiSurface<S>` analytical ray projection, front/back culling, UV mesh tessellation (`mesh_grid`), seam-continuous branch-preserving drag capture, and `WorldPointerRouter::dispatch_world_surfaces` arbitration alongside planar `WorldSpace3D`. [Plan 40](plans/40-shared-flip-navigation-mtsdf-and-curved-hud.md)
- **`[EXPLORATORY]` Optional Scripting Bridge Crate (`fret-lua` / `fret-rhai`)**
  - Optional external crate sitting cleanly outside `DataStore` + `UiAction` for complex LiveOps client-side UI logic (inventory sorting/filtering, combat formula formatting) without bloating core `.fret` expressions.
- **`[EXPLORATORY]` 2D Skeletal Motion & Rich Haptic/Audio Feedback**
  - Clean offscreen/texture seam for embedding pure-Rust 2D skeletal animations (e.g., Spine2D) inside UI hierarchies, paired with richer `UiCue` routing to engine audio & gamepad haptics.

---

## Track 4 — Expressive Graphics, Materials & Motion

Expanding visual expressiveness while preserving zero shader permutation explosion and our allowlisted universal-primitive `.wgsl` manifest:

- **`[DONE]` Native WGSL/WESL Custom Material Admission**
  - Admit authored `.wgsl` and modular `.wesl` for caller-registered `MaterialId` pipelines. Validate binding and uniform reflection against `MaterialLayoutDigest`, enforce resource and complexity budgets, and retain the last working pipeline on failure. [Plan 39](plans/39-expressive-graphics-liveops-and-gpu-debug-hygiene.md)
- **`[IN PROGRESS]` Vector Backend Evaluation (`vello_gpu` Sparse Strips / `vello_cpu`)**
  - `[DONE]` Compare the locked sparse-strip GPU backend with `fret-cpu` on Windows RTX 4090 Vulkan (`994.90 µs` vs. `6,275.30 µs`) and Apple M4 Pro Metal (`843.00 µs` vs. `4,019.62 µs`, identical `0.3474 LSB` alpha MAE), and assess the `vello_cpu` integration boundary. [Vector backend evaluation](rendering-calibration.md#vector-backend-evaluation)
  - `[PLANNED]` Measure the sparse-strip path on additional GPU architectures (mobile/integrated Vulkan & WebGPU) and evaluate `glifo` for glyph extraction.
- **`[DONE]` GPU Debug Labeling & Frame Telemetry**
  - Static GPU labels, paired debug groups, and a boundary check cover resources and render passes. `FrameStats` reports pass traffic, overdraw estimates, peak offscreen attachment and estimated VRAM bytes, backdrop copy bytes, and filter pass counts. Renderer telemetry is available in DevTools. [Plan 39](plans/39-expressive-graphics-liveops-and-gpu-debug-hygiene.md)
- **`[IN PROGRESS]` Offscreen VRAM and Tile Bandwidth Benchmarks**
  - `[DONE]` [Plan 101](plans/101-unified-text-pipeline-and-shared-glyph-cache.md) added device-tier glyph budgets and limit tests. [Plan 107](plans/107-incremental-a11y-apple-metal-tbdr-and-semver.md) added [tbdr-bench](../benches/fret-bench/src/bin/tbdr_bench.rs) comparing inline draws, external render-target sampling, a matched no-blur control vs. 1–16 `BackdropBlur` regions, and 849–904-strike high-DPI CJK+ASCII atlas residency on Apple M4 Pro Metal (`1.0×` / `1.5×` / `2.0×`) with documented budget and fallback guidance (`<= 4` concurrent blurs at 120 Hz Retina, `RenderBudgetPreset::Balanced` default). [TBDR benchmarks](benchmarks.md#apple-silicon-metal-tbdr-offscreen-vram-and-tile-bandwidth-tbdr-bench-plan-107)
  - `[PLANNED]` Repeat the same comparison on a mobile tile-based deferred renderer (Adreno / Mali / Apple mobile) when mobile test hardware is available.
- **`[DONE]` Pointer-Drag Zero-Trail Springs & Injected-Clock `ScrollBounce` (`fret-core`)**
  - `DragSpring` and `DragSpring2D` track the pointer directly with `with_travel(false)` and hand off the sampled velocity on release. Per-container `ScrollBounceConfig` tunes render-only elastic overscroll, which preserves the logical scroll position and advances on the injected clock. [Plan 35](plans/35-command-menus-drag-springs-and-scalable-selection.md)
- **`[EXPLORATORY]` Declarative Animation State Machine**
  - Rive-inspired data-driven `state-machine` layer in `.fret` compiled to zero-alloc static tables: blend continuous analog inputs (stick deflection, charge progress, drag damping) across states on top of existing transitions, springs, and keyframes.

---

## Track 5 — Tooling, Verification & AI-Native Closed Loop

Distilled from LoopUI, `egui_kittest`, Slint Live-Preview, and W3C DTCG 2025.10:

- **`[DONE]` Authoring, Registry, and Inspection Foundations**
  - VS Code and Zed highlight `.fret` and have stdio language server launch configuration.
    DevTools supports F12 picking, pseudo-state preview, and writable public Store edits.
    The App, Studio, and Icons registries support embedded import, filesystem overlay, and
    direct source copy. [Editor support](../editors/README.md) · [Registry guide](../registries/README.md)
- **`[DONE]` Local Authoring Loop**
  - Completed in archived Plan 11: `fret-lsp`, shared CLI/MCP diagnostics and preview, transactional source writeback, and open `fret add`.
- **`[DONE]` Offscreen Driver, Live-Window Automation & Test Ergonomics (`fret-driver` / `FRET_DRIVER` / `fret-test`)**
  - `[DONE]` Archived Plan 16 (`16a`) delivered the shared hostless observation/action driver with semantic state, element and capture tokens, pixel snapshots, and startup-locked capability manifests.
  - `[DONE]` The default-off `external-driver` feature supports `FRET_DRIVER=stdin` and local `FRET_DRIVER=socket:...` endpoints with authenticated socket requests, bounded queues, semantic queries and actions, pointer and key dispatch, and deterministic advance and settlement reports. [Plan 37](plans/37-core-slimming-reconciler-and-external-driver.md)
  - `[DONE]` `fret-test` supports `within(scope)` without wrapper nodes, modifier-preserving clicks, stable `(y, x)` `find_all`, and visible-label and path diagnostics.
  - `[DONE]` The live driver can fence input per window and capture hosted surfaces through an offscreen target. A bounded recording retains frames advanced on the driver clock. [Driver protocol](contracts.md#external-driver)
  - `[DONE]` Dispatch responses carry `blocked_by`, `moved_target`, and `clipped_target`. Frame responses report layout passes, text shapes, and public atlas upload operations. [Driver protocol](contracts.md#external-driver)
- **`[DONE]` Interactive Catalog, Browser Playground, Theme DX & Transactional `fret upgrade`**
  - Completed under archived Plan 14 (`14a`/`14b`/`14d`): single-source standalone `.fret` stories powering native Gallery, WebGPU/Canvas2D Browser Playground, `fret theme init`, `fret tokens check`, `fret skin check --suite l1-l2`, and `fret diff`/`fret upgrade`.
- **`[DONE]` Benchmark matrix and interaction tests**
  - The [benchmark harness](../benches/fret-bench/README.md) includes `bevy_ui` and `egui` with AccessKit off and on. Stage timings and 120 Hz workloads are documented in [benchmarks](benchmarks.md). [Plan 97](plans/97-end-to-end-profiling-and-120hz-performance-hardening.md)
  - Mid-transition, focus, input and interactive story checks cover behavior that a settled screenshot misses. [Plan 94](plans/94-studio-dcc-polish-and-universal-ux-test-infra.md)
- **`[DONE]` Incremental Package Compilation and Compiler Architecture**
  - [Plan 91](plans/91-arena-ir-compiler-and-pre-v1-dsl-upgrade.md) delivered arena HIR, demand-driven `QueryDb`, immutable `CompiledLibrary` artifacts and fused post-LUT linting. Freeze B sealed the current `@fret(1)` and binary contracts. [Compiler architecture](adr/0028-arena-ir-compiler-and-query-engine.md)
  - [Plan 96](plans/96-compiler-schema-worklist-and-pso-abi-hardening.md) added session reuse in tools and embedded packages, shared intrinsic schemas, heap-backed worklists and an ABI fingerprint for cached bundles. `fret_bindgen::compile_package_for_build` emits Cargo dependency tracking for manifests, lockfiles and linked sources.
- **`[DONE]` Typed Named Action Payloads**
  - Apps declare payloads with exported structs and enums. `fret-bindgen` generates typed actions and `decode_action` for the host boundary. Bus namespaces and generated bindings are covered by [Plan 70](plans/70-pre-v1-dsl-ergonomics-secret-narrowing-and-bindgen.md) and [Plan 91](plans/91-arena-ir-compiler-and-pre-v1-dsl-upgrade.md).
- **`[DONE]` Slot payloads and responsive layouts**
  - Callers can bind named fields in a `fill`. Layout rules can query `container.w` and `container.h` on bounded `@container` axes, with up to eight breakpoints per container. The [language specification](fret-language-spec.md) defines the slot contract and the restrictions on layout queries.
- **`[PLANNED]` Assess additive `@fret(1)` features against real authoring needs**
  - Candidates include bounded choreography `stagger`, cascading `@stop(track)` cancellation and static integer range patterns with overlap checks. Each requires corpus evidence and backward compatibility. The [frozen grammar](fret-language-spec.md) forbids same-name field shorthand.

---

## Track 6 — Adversarial Quality Gate, Ecosystem Stability & Adjacent GPU Verticals

- **`[DONE]` Full-Stack Adversarial Cross-Audit & Fearless Refactoring Gate**
  - Completed under archived Plan 18: mandatory pre-freeze second-pass cross-audit of `fret-base`, all official skins, all `kits/*`, and core architectural blind spots / negative findings from ecosystem research, with root-cause fearless refactoring and expanded stateful oracle fuzzing before Plan 19.
- **`[DONE]` Public Line-by-Line Core Audit Sign-Off, API Hardening & Downstream Bridges**
  - Completed under archived Plan 19: public API surface audit + `compile_fail` boundary guards, manual line-by-line audit for safe Rust, `@fret(1)` grammar and `DrawList` ABI freeze, optional typed Action Payload Schemas in `fret-bindgen`, separate-repo `fret-bevy` bridge, and a reproducible public downstream integration/upgrade receipt.
- **`[EXPLORATORY]` Adjacent Hostless GPU Verticals**
  - Audio plugin UIs (`nih-plug` / `baseview` alternative with rock-solid HiDPI & drag handling), CAD / robotics / scientific 3D visualization workbenches, and evaluating Linebender `subduction` OS compositor integration.

---

## Track 7 — Cross-Component UI Infrastructure Abstractions (Post-D10 Waves)

High-leverage, hostless-compatible UI protocols benchmarked against mature open-source architectures (while preserving Fret's compiled static topology, single-node `O(1)` selector firewall, and zero-alloc steady-state budget):

- **`[DONE]` Declarative Layout & Shared-Element FLIP Transitions (`fret-core`, `fret-compiler`, `fret-data`)**
  - *Reference benchmarks*: Framer Motion (`layout` / `layoutId`), Flutter (`Hero`), CSS View Transitions.
  - `[DONE]` Core cross-node `SharedElementKey` Hero FLIP (`fret-core`) capturing mid-flight visual bounds and velocity on unmount, hide, collapse, or re-key with bounded same-surface departure snapshots, `FlipMode::Scale` / `FlipMode::Redraw`, frame-epoch TTL expiry, and `reduced_motion` instant snap. [Plan 40](plans/40-shared-flip-navigation-mtsdf-and-curved-hud.md)
  - `[DONE]` `@flip` supports same-node layout transitions and instance-scoped keyed handoffs. App tabs and segmented controls use redraw-mode springs for selection indicators. Pop-layout exits preserve the moving bounds during reflow. [Plan 58](plans/58-component-infra-adoption-declarative-flip-and-craft-oracles.md) · [Plan 66](plans/66-micro-interactions-toast-drawer-flip.md) · [Plan 80](plans/80-poplayout-exit-reflow-and-tactile-motion.md)
- **`[EXPLORATORY]` Scale correction for FLIP transitions**
  - Evaluate automatic child and radius correction in dock and inventory layouts.
- **`[DONE]` Unified Command Descriptor Registry, Context Predicates, `EditHistory<T>` & Form State (`fret-core`, `fret-base`)**
  - `[DONE]` Hostless injected-clock `EditHistory<T>` (`crates/fret-core/src/behaviors/history.rs`) with explicit transactions, timed `group_interval` coalescing, `ignoring` reentrancy guard, `max_undos == 0` redo clearing, and savepoint isolation; `CommandDescriptor`/`CommandRegistry`/`ContextKey` projections; field-level `dirty`/`touched`/async form validation.
  - `[DONE]` `MenuRegistry` placement, grouping, and submenus over `CommandDescriptor`, a unified shortcut collision catalog, and cross-field form validation dependencies with atomic revalidation. [Plan 35](plans/35-command-menus-drag-springs-and-scalable-selection.md)
- **`[DONE]` Headless Collection Data Pipeline & O(1) Selection Model (`fret-core`, `kits/fret-table`, `kits/fret-grid`)**
  - `[DONE]` Left/right column pinning, column visibility/order persistence, TreeGrid expansion/grouping, and local sorting & filtering (`kits/fret-table`).
  - `[DONE]` The all-except selection model (`SelectionCore::select_all_except`) selects 100k+ rows without enumerating them and stores only exceptions. `TableQueryMode::Remote` delegates sort and filter requests to the host and rejects stale generations. [Plan 35](plans/35-command-menus-drag-springs-and-scalable-selection.md)
- **`[DONE]` Cross-Node Selectable Document Scope (`fret-core`, `fret-base`)**
  - *Reference benchmarks*: Browser `Selection`/`Range`, Zed Rope multi-block text selection.
  - A declared document scope supports contiguous pointer and keyboard selection, select-all, and ordered copy across eligible sibling `text` nodes, including read-only logs and diagnostics. [Plan 35](plans/35-command-menus-drag-springs-and-scalable-selection.md)
- **`[DONE]` Gamepad-First Activatable Input Action Stack & Adaptive Prompt Router (`fret-core`, `kits/fret-game`)**
  - *Reference benchmarks*: Unreal CommonUI (`CommonInputSubsystem` / `InputActionRouter`), W3C Focusgroup / Spatial Navigation.
  - `ActivatableStack` routes actions to the highest eligible layer for each seat, applies lower-HUD suppression and fallthrough policies, and resolves prompt actions using the same active layer and device glyph family. [Plan 36](plans/36-cross-platform-host-capabilities.md)
- **`[DONE]` Native File Drop Negotiation, Cross-Platform Input & Platform Services (`fret-host`)**
  - Native file drags renegotiate acceptance across targets during hover. Desktop and browser backends provide gamepad input with seat routing and disconnect cleanup. The browser also exposes file drop, EyeDropper, and seat-aware ARIA and IME. Native menu projection, open/save dialogs, and system eyedropper providers use safe host service seams integrated with the editor. [Plan 36](plans/36-cross-platform-host-capabilities.md)
- **`[DONE]` Typed Clipboard and Drag Offers**
  - `ClipboardService` probes formats and reads preferred representations on demand with size limits. `ExternalDragOffer` lets a target check MIME types and file count before the host requests data. [Plan 60](plans/60-typed-route-stack-and-native-desktop-services.md) · [Plan 105](plans/105-os-isolation-semver-hardening-and-docs.md)
- **`[PLANNED]` Cross-process drag payloads**
  - Verify end-to-end custom payload transfer between native processes beyond file drops and host-supplied offer metadata.
- **`[DONE]` Native macOS Global Menu Bar**
  - `MacOsMenuProvider` projects commands to an application-owned `NSMenu` and defers popup tracking outside event dispatch. Windows and Linux retain client-drawn Studio menus. [Plan 104](plans/104-wasm-opt-native-menus-release-ratchets-web-ide.md) · [Platform policy](adr/0026-platform-adapter-layer-and-windows-tsf-ime.md)
- **`[DONE]` Typed Route Stacks**
  - `NavigationStack<R>` supports guarded navigation and per-entry restoration. `RouteHost<R>` and `RouteBranches<K, R>` publish routes transactionally through existing keyed loops and `match`. Settings and game menus exercise Back, Cancel and draft recovery. [Plan 40](plans/40-shared-flip-navigation-mtsdf-and-curved-hud.md) · [Plan 60](plans/60-typed-route-stack-and-native-desktop-services.md)
- **`[DONE]` Code and Rich Document Editor Geometry**
  - `TextShaper`, `ShapedParagraph` and the input and accessibility adapters let editors project visible text without bringing a rope or document model into `fret-core`. The editor kits cover diff, LSP, streaming edits and virtualized rich documents. [Plan 95](plans/95-editor-ecosystem-fearless-refactor.md) · [Plan 98](plans/98-editor-ide-ecosystem-and-ai-primitives.md) · [Plan 99](plans/99-wysiwyg-block-document-engine.md) · [Plan 101](plans/101-unified-text-pipeline-and-shared-glyph-cache.md)
- **`[DONE]` Shared Viewport Helpers**
  - `[DONE]` Canvas, graph and dopesheet share GPU segment or dot-grid primitives. [Plan 103](plans/103-canvas-dopesheet-table-grid-refactor.md)
  - `[DONE]` Consolidated shared viewport gesture decoding (`decode_viewport_gesture`, `ViewportGesturePolicy`, device-aware `ViewPanner::apply_viewport_gesture_for_device`), disjoint pane geometry (`pane_contains`/`pane_local_point`), interval & order-independent magnetic snapping (`SnapGrid::snap_interval`, `MagneticSnap1D`), and 2D framing (`ViewPanner::fit_rect`) in `fret-canvas`, adopted by `fret-timeline`, `fret-dopesheet`, and `fret-graph` while preserving timeline time mapping and editor text geometry. [Plan 108](plans/108-kits-semver-zero-shared-viewport-and-live-hud-apphost.md)

---

## Track 8 — Rust-Grade Core Slimming, Orthogonality & Single-Source Consolidation (Anchor Consumer: Nara Engine)

Guided by Rust's own design ethic — **make illegal states unrepresentable, compose a few orthogonal zero-cost primitives instead of ad-hoc glue, delete dual legacy paths ruthlessly, and deliver `rustc`-grade diagnostics** — continuously tighten engine LOC and eliminate structural duplication as Fret matures inside Nara:

- **`[DONE]` Wave D11 — Single Physical Input/Presentation Identity, Compiler-Owned Schema & Legacy Shim Eradication (`D11-0 -> D11-A/B/C -> D11-I`)**
  - Unified `Capture`/arena/drag/scroll/tooltip/popup on monotonic `PhysicalSequenceId`, `TransferDragIdentity`, `OpeningId`-stamped popup lifecycle, unconditional host termination fence, 3-state `SessionPointerLock`, physical-key `HoldButton` retirement, and dock deferred-blur keyboard retirement; deleted all remaining transitional legacy shims (`open_layer`, `open_portal`, `take/resume_drag_session`, `set_drag_effect_override`, `from_legacy_placement`, `VerifiedProjectBundle`).
  - Unified `AuthoringSchema` in zero-dep `fret-loader`, checked reachability projection preserving byte-identical `0x0A` HostBus & Mod targets, capability-aware `AssetProvider::discover` & `PackageLoader` across Host/Bevy/CLI/LSP/WASM, 6-way tag resolution, `FretBundle`-driven recursive `preview --data`, `dunce` Windows path normalization, `zeroize` secret scrubbing, `fret-wgpu` FIFO negative glyph cache & exact-once texture/Vello revision publication, dock-pane host focus-clip, crate-wide `fret-data` panic-free deny, and mechanical `src/` packaging-escape & implicit-`PRIMARY` gates in `tools/check_boundaries.py`.
- **`[DONE]` Wave D12 — End-User UX Polish, Hot-Path Cleanup & Live-Click Smoke Suites (`D12-0 -> D12-A/B -> D12-I`)**
  - **D12-0** corrected datetime step clamping, game detach opacity, and Fluent wide-integer precision, and consolidated shared dependencies and deduplication.
  - **D12-A** polished the official registries, desktop examples, and WASM demos, including square-theme radius behavior, and added semantic diagnostics and modifier-preserving live-click coverage.
  - **D12-B** removed quadratic hot paths across core, kits, FFI, and Bevy.
  - **D12-I** propagated imported theme overrides through derived token slots, fixed conditional virtual extent evaluation, and enabled authoring lints for fixed rows, nested scrolling, RTL icon rotation, and literal key collisions.
- **`[DONE]` Secure `PasswordInput` visual reveal**
  - Added a presentation-only `TextEditConfig::reveal_masked` mode (`display_presentation()` vs. protected `text_presentation()`) keeping `SemanticsFlags::SECRET`, zeroized `EditBuffer`, `ImePurpose::Password`, clipboard protection, Mod isolation, and `DataStore`/`AccessKit`/`observe` redaction intact (with revealed `parley::Layout` geometry released on re-mask/prune/unmount; Parley's internal `LayoutData::text` cannot yet be scrubbed in place), wired to an opt-in `allow_reveal` toggle (`headless::Toggle` with `reset_on_disable`) on `@fret_ui/app::PasswordInput`.
- **`[DONE]` Thin `fret` facade and downstream API checks**
  - The [facade](../crates/fret/src/lib.rs) re-exports independently usable crates by feature. CI verifies positive examples and specific compiler errors for rejected downstream code in [api_stability](../crates/fret/tests/api_stability.rs). [Plan 27](plans/27-engine-foundations-and-core-slimming.md)
- **`[IN PROGRESS]` Public struct compatibility before 1.0**
  - [Plan 105](plans/105-os-isolation-semver-hardening-and-docs.md) hardened 92 structs and enabled missing-docs checks across all 44 publishable libraries. [Boundary checks](../tools/check_boundaries.py) reject new unprotected public literals and stale exemptions.
  - Continue replacing existing literals with constructors and read-only accessors or extensible default configurations. [Plan 106, Wave 2C](plans/106-ci-green-modularization-semver-and-release-readiness.md) hardened 101 structs, [Plan 107, Track C](plans/107-incremental-a11y-apple-metal-tbdr-and-semver.md) hardened another 129, and [Plan 108](plans/108-kits-semver-zero-shared-viewport-and-live-hud-apphost.md) hardened the last 110 in `kits/` (80 in `fret-tooling` and 30 in `fret-test`). Plans 105–108 hardened 432 structs in total. [Plan 109](plans/109-core-semver-zero-and-wave6b-metal-verification.md) hardened the final three in `fret-wgpu`, all 98 in `fret-core`, and 37 schema, descriptor, and manifest structs in `fret-data`. `EXISTING_LITERAL_SEAMS` tracks the 53 remaining exceptions in `fret-data`.
- **`[DONE]` Headless Control Composable Primitives (`fret-base` Slimming)**
  - *Reference benchmarks*: Zag.js composable state primitives, React Aria (`useControlledState` / `useFocusable` / `usePress`).
  - `ControlledChannel<T>` and `TypedProps` consolidate control state transitions and property reads. Disclosure controls activate on seat-scoped Space release, and receipt outcomes and write-back helpers are shared across disclosure controls, menus, and layers. [Plan 37](plans/37-core-slimming-reconciler-and-external-driver.md)
- **`[DONE]` Unified Mount & Reload Reconciler (`fret-data` Slimming)**
  - *Reference benchmarks*: Flutter `Element.updateChild`, React Fiber, Dioxus `DiffState`.
  - `MountCommitPipeline` shares ordered reconciliation publication across cold mount, full reload, and scoped reload. Reloads preserve surviving identities and eligible editor sessions. [Plan 37](plans/37-core-slimming-reconciler-and-external-driver.md)
- **`[DONE]` Staged Host Input Pipeline & `AppHost` Shell Consolidation (`fret-host` & Examples)**
  - `[DONE]` Dock routing and surface dispatch use focused input stages and an explicit dispatch clock. `editor`, `gallery`, `table_showcase`, `water_tracker`, `enterprise_dashboard`, `node_graph`, and `live_hud` run on `AppHost`, and `phantom_hud` + `three_kingdoms_menu` share [`support/custom_pass_host.rs`](../crates/fret-host/examples/support/custom_pass_host.rs) (retiring all legacy per-example `winit`/swapchain loops). [Plan 37](plans/37-core-slimming-reconciler-and-external-driver.md) · [Plan 63](plans/63-tiered-examples-flagship-showcases-and-apphost-migration.md) · [Plan 108](plans/108-kits-semver-zero-shared-viewport-and-live-hud-apphost.md)
  - `[DONE]` Migrated [`live_hud`](../crates/fret-host/examples/live_hud/window.rs) onto `AppHost` (zero `crates/fret-host/src/` edits) while keeping its isolated [16 ms reload gate](../crates/fret-host/examples/live_hud/acceptance.rs) intact (`12.64 ms` commit / `12.78 ms` GPU submit on Apple M4 Pro Metal).


