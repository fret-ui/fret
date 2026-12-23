# Plan 63: Tiered Example Architecture, Minimal Starters, Flagship Showcases & Fearless `AppHost` Migration

## Goals

Reorganize Fret's example portfolio around the tiered structure proven by mature Rust/native GUI
ecosystems (`iced`, `egui`, `slint`, `bevy`, `gpui-kit`) while fearlessly removing raw-`winit`
and custom-swapchain duplication from legacy showcases:

1. **Tier 0 — 60-Second Starters (`crates/fret/examples/`, `< 100 LOC`, zero harness clutter)**:
   - `hello_counter`: minimal single-file desktop app via the `fret` umbrella crate (`HostSession` + `HostApp` + inline `@fret(1)`).
   - `hostless_session`: minimal single-file hostless integration via `fret::base::UiSession` + `FretBundle::compile_single_module` + `CpuUiRenderer` PNG export (zero windowing dependency; designed for game engine embedders).
   - Keep `examples/settings-starter` as the standalone multi-file Cargo starter (`RouteHost` + live hot-reload + native dialogs).
2. **Tier 1 — Complete App / Studio / Game Flagship Triad (`crates/fret-host/examples/`)**:
   - **App (New)**: `enterprise_dashboard` — interactive native desktop Option A (`shadcn/ui Zinc` + `Linear`) workbench with `RouteHost` multi-page navigation (Tasks / Analytics / Settings with dirty-form `LeaveGuard`), 1,000-row virtualized task list, filters, nested Dialog + Select popover, `Ctrl/Cmd+K` Command Palette, Dark/Light/HC + LTR/RTL toggle, and `--capture` GPU export.
   - **Studio (New)**: `node_graph` — interactive native desktop Studio node-graph workbench powered by `kits/fret-graph` + `jellyflow 0.17.0` (`JellyflowFretBridge`), with backdrop groups, crossing-gap wires, smooth pan/zoom, minimap, keyboard `TabNavigationPolicy` traversal, Undo/Redo, Studio Dark/Light/HC themes, and `--capture` GPU export.
   - **Retained Flagships**: `water_tracker`, `streaming_ui`, `gallery`, `editor`, `table_showcase`, `dopesheet_editor`, `phantom_hud`, `three_kingdoms_menu`, `embedded_3d_sandbox`, `live_hud`.
3. **Tier 2 — Fearless Legacy Refactoring & Catalog Overhaul**:
   - Migrate `water_tracker` off its 330-line raw `winit` + `OverlayGpu` + OS-registry `prefers_reduced_motion` loop onto `HostSession` + `HostApp` (`HostApp::on_window_moved` + built-in `ModalRedraw` & `reduced_motion`).
   - Migrate `live_hud` onto `HostSession` + `HostApp` while preserving `--headless`, `--headless-input`, F12 Inspector, and hot-reload latency gates.
   - Consolidate `phantom_hud` and `three_kingdoms_menu` custom-pass window/swapchain loops onto shared `HostSession` / `support/` infrastructure without breaking zero-alloc steady-state budgets, Reverse-Z 3D interleaving, or `check_boundaries.py` GPU debug-label compliance.
   - Overhaul [examples/README.md](../../examples/README.md) into a tiered visual gallery catalog (Tier 0 Starters, Tier 1 App/Studio/Game Flagships with `docs/media/` previews, Tier 2 Recipes & Integrations) and sync [docs/roadmap.md](../roadmap.md).

## Wave Execution Plan

| Wave | Track | Scope | Owned Paths | Status |
| --- | --- | --- | --- | --- |
| Wave 1 | `P63-W1A` | Tier 0 `hello_counter` + `hostless_session` (`crates/fret/examples/`), `UiSession::publish_bundle`, & App Flagship `enterprise_dashboard` (`crates/fret-host/examples/`) | `crates/fret/Cargo.toml`, `crates/fret/examples/{hello_counter.rs,hostless_session.rs}`, `crates/fret-base/src/session.rs`, `crates/fret-host/examples/enterprise_dashboard*` | **Completed** |
| Wave 1 | `P63-W1B` | Studio Flagship `node_graph` on `AppHost` + `JellyflowFretBridge` (`jellyflow 0.17.0`), plus `EdgeInk` gradients, `pub use jellyflow`, and Shader Studio noodles (`EdgeMarkerKind::None`) | `kits/fret-graph/**`, `crates/fret-host/examples/node_graph*`, `docs/media/node_graph_showcase.png` | **Completed** |
| Wave 2 | `P63-W2A` | Fearless `AppHost` migration of `water_tracker` + physical pour causality fix; `live_hud` retained on its isolated `< 16 ms` hot-reload benchmark harness | `crates/fret-host/examples/water_tracker/**` | **Completed** |
| Wave 2 | `P63-W2B` | Consolidate `phantom_hud` & `three_kingdoms_menu` onto shared `support/custom_pass_host.rs` (-650 LOC, retired `overlay_gpu.rs`), pure monochrome `shadcn/ui Zinc` App token inheritance & `cmdk` `CommandPalette` polish, `site/demos/sandbox` 4-row grid fix, and tiered `examples/README.md` / `README.md` / `docs/media/` / `docs/roadmap.md` sync | `crates/fret-host/examples/{phantom_hud,three_kingdoms_menu,support,gallery}/**`, `registries/fret-ui-app/**`, `kits/fret-ui-assets/**`, `site/demos/sandbox/sandbox.css`, `examples/README.md`, `README.md`, `docs/media/*`, `docs/roadmap.md` | **Completed** |

## Acceptance Criteria

- Every Tier 0 starter compiles and passes automated test assertions under `cargo test --locked -p fret --all-features --examples` and stays compact (`< 110 LOC` each, zero test-harness clutter in main code).
- `enterprise_dashboard` and `node_graph` both run interactively on `AppHost`, pass headless interaction/allocation tests, export real-GPU PNG captures verified visually via `read_file`, and satisfy `cargo clippy -D warnings` + `fret fmt --check`.
- Migrated legacy showcases (`water_tracker`, `live_hud`, `phantom_hud`, `three_kingdoms_menu`) reduce duplicated raw-`winit` / swapchain boilerplate while passing all existing headless, GPU capture, zero-alloc, and GPU debug-label boundary checks.
- Full CI-parity verification across root, `kits/`, `fuzz/`, `bridges/fret-bevy`, `ffi/fret-ffi`, `site/wasm-demos`, `check_boundaries.py`, `test_check_boundaries.py`, and `check_docs.py` passes with zero regressions.
