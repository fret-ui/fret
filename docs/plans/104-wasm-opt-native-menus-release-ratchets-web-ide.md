# Plan 104: Measured WASM Optimization, Native Menu Foundations, Release Ratchets & Web Code Editor

Status: **Completed (Merged to `main`)**
Base Commit: `main @ 2188176a9`
Clean Room Policy: MIT / Apache-2.0 references & public engineering specs only (`#![forbid(unsafe_code)]` in `crates/` and `kits/`; audited OS FFI strictly isolated in `platform/*`).

## Architectural Decisions (Post-`arch-design-gate` Adversarial Review)

1. **Preserve single `CONTROL_TAGS` / `BaseRuntime` and unified `MountCommitPipeline`; run measured A/B WASM experiments only**:
   - Static `.fretb` applications genuinely execute dynamic `if`, keyed `for`, virtual row recycling, and scoped/full reconciliation; gating `commit_reload` or splitting `fret-base` controls behind Cargo features would break the single 50-control protocol (`CONTROL_TAGS.len() == 50`, `fret-loader/src/wire.rs`, additive Cargo feature union).
   - Instead, run two isolated, evidence-gated A/B de-monomorphization experiments in `crates/fret-core` (`route_pointer_inner::<bool>` trace-independent helper extraction & `layout_surface` non-generic setup/teardown extraction) and expand `fret-data --no-default-features` binary-mode dynamic reconciliation tests. Only retain changes that show real release gzip/size improvement with zero pointer/layout perf or allocation regression.
2. **Keep Windows IMM32 (GPUI parity) & client-drawn Windows/Linux MenuBars per [ADR-0026](../adr/0026-platform-adapter-layer-and-windows-tsf-ime.md); defer `kits/fret-timeline` retirement**:
   - `kits/fret-timeline` retirement requires upstream `dopesheet` host-controlled commit approval (preventing dual Undo stacks per [ADR-0011](../adr/0011-host-settled-edits.md)), `TimeRangeBar`, and same-tick discrete event parity.
   - Per updated [ADR-0026](../adr/0026-platform-adapter-layer-and-windows-tsf-ime.md), Windows retains isolated non-reentrant IMM32 (matching GPUI's production baseline; TSF is an explicit non-goal) and Windows/Linux default to themed client-area `@fret_ui/studio::MenuBar` + `MenuPopupBridge`, while macOS gets native `NSMenu` global MenuBar + non-reentrant deferred popup.
3. **Platform Layer Fixes & Native macOS Menu Foundations (Strict Dependency Direction)**:
   - **Linux IME (`platform/fret-platform-linux` + `crates/fret-host`)**: Fix two concrete verified bugs — (a) `DeleteSurrounding(0, 0)` no-op before `Commit` must not poison `invalid_batch` (nor clear a prior genuine invalid delete), and (b) Linux IME cursor anchor must apply pane clip & physical content-rect parity with macOS/Windows without killing active preedit when fully occluded.
   - **macOS Native Menus (`platform/fret-platform-macos` + `crates/fret-host`)**: Keep strict unidirectional dependencies (`fret-host` implements `NativeMenuProvider` via `MacOsMenuProvider`; `platform/fret-platform-macos` exposes safe owned menu descriptors, opaque activation tokens, and `objc2-app-kit` `NSMenu`/`NSApplication` bindings). Enforce single app-level menu bar ownership (closing Window A never wipes Window B's menu bar), post-launch `MainThreadMarker` installation/replay, Quit veto routing, and deferred out-of-handler popup tracking so `NSMenu` tracking never re-enters `winit`'s `ApplicationHandler` (and never maps user Esc dismissal to `false` fallback).
4. **Pure-Rust Flagship Web Code IDE (`code_ide_web` / `site/demos/code-ide/`)**:
   - Strictly uphold [ADR-0030](../adr/0030-live-code-editor-surface-and-viewport-projection.md) & `check_boundaries.py`: **zero** `fret-editor-treesitter` in `site/wasm-demos` (avoiding C header sysroot hacks and `std::thread::spawn` browser panics above 4,096 lines).
   - Build a lean, editor-centric WebGPU/Canvas2D WASM showcase over `fret-editor` + `fret-editor-core` (`RustGrammar`, `SyntaxStepper`, `SearchStepper`) + `fret-editor-diff` (`editor-view`) + `fret-editor-ai` (`editor-view`) + `fret-wgpu` + `fret-cpu`, exercising 5,000+ line Rust editing, Sticky Scroll, Minimap, Regex Search, Side-by-Side & Inline Diff, and live streaming AI Ghost Diff (honoring distinct Diff vs AI accept semantics and revision fences).
5. **Progressive Release Hygiene & Targeted Core Modularization**:
   - Lock `python3 tools/sync_registries.py --check --skip-bindings` in CI preflight.
   - Clear `#![warn(missing_docs)]` completely on `crates/fret` (0), `kits/fret-fluent` (73), and `kits/fret-bindgen` (81), and populate missing publishable crate `keywords`/`categories` metadata without adding any `#[allow(missing_docs)]`.
   - Split high-clarity monolith boundaries (`crates/fret-compiler/src/sema/expr.rs` call & match/pattern submodules; `crates/fret-core/src/text/cache.rs` test-module extraction) without vanity LOC caps or `inline(never)` regressions.

## Execution Waves

- **Wave 0 (`main`)**: Plan 104 registration + CI preflight `sync_registries.py --check --skip-bindings` ratchet.
- **Wave 1 (3-Way Parallel)**:
  - `1A` (`feat/plan104-w1a-wasm-ab`): `fret-core` pointer/layout de-monomorphization A/B experiments + `fret-data --no-default-features` binary dynamic reconciliation tests.
  - `1B` (`feat/plan104-w1b-linux-ime`): Linux `DeleteSurrounding(0, 0)` no-op & IME pane-clip parity fixes + regression tests.
  - `1C` (`feat/plan104-w1c-code-ide-web`): Pure-Rust `code_ide_web` WebGPU/Canvas2D WASM demo (`site/demos/code-ide/`), `site/media/code_ide_showcase.png`, Demo Hub upgrade (13 live demos), and native/WASM tests.
- **Wave 2 (2-Way Parallel, after Wave 1 merges)**:
  - `2A` (`feat/plan104-w2a-compiler-docs`): `sema/expr.rs` split + `text/cache.rs` test extraction + `#![warn(missing_docs)]` on `fret`, `fret-fluent`, `fret-bindgen` + publishable `Cargo.toml` metadata completion.
  - `2B` (`feat/plan104-w2b-macos-menu`): `platform/fret-platform-macos` `NSMenu` adapter + `fret-host` `MacOsMenuProvider` (single app-level owner, post-launch replay, Quit veto, non-reentrant deferred popup) + native macOS tests.
- **Wave 3 (Integration, Real-Hardware A/B Verification & Audits)**: Adversarial Codex audit (0 P0, 3 P1, 12 P2 — all 3 P1 and 11 actionable P2 closed in Waves 3A/3B), exact before/after `wasm-opt` gzip measurements, visual PNG inspection, full `--with-wasm --require-wasm` & boundary/doc/fuzz gates → merged to `main`.

## Verified Outcomes

- **Measured WASM & Binary Runtime (`1A` + `DirectPlan` fixes)**:
  - Retained `layout_surface` de-monomorphization (`crates/fret-core/src/layout.rs`, −6,471 B isolated gzip, `table_web` 4,235,871 B → 4,230,565 B, 0 B steady-state allocs, 204,068-node geometry parity); dropped `pointer.rs` experiment after A/B showed +1,087 B gzip regression on top of the layout split.
  - Added 6 source-free `.fretb` dynamic reconciliation regression tests under `fret-data --no-default-features`, fixed two baseline `DirectPlan` regressions (`Refresh::Full` reload bypass + zero-alloc `vm::Text::Shared` `Arc<str>` capture), and refreshed all 32 tracked `.fretb`/`.fretpak` ABI fixtures.
- **Linux Wayland IME (`1B` + `3B`)**: Fixed zero-length `DeleteSurrounding(0, 0)` no-op handling across `fret-platform-linux` and `Driver::delete_ime_surrounding`, and unified physical pane/content clipping with inward min-1px clamping across fractional DPI edges.
- **Pure-Rust Flagship Web Code IDE (`1C` + `3A`)**: Added `site/demos/code-ide/` (`code_ide_web` WebGPU/Canvas2D WASM, 6k+ line Rust editing, Sticky Scroll, Minimap, indexed cooperative regex search with zero synchronous prefix rescanning on scroll, multi-cursor atomic copy/cut in `EditorView`, Side-by-Side/Inline Diff, streaming AI Ghost Diff, Canvas2D recovery, 13 live demos total; final gzip **1,511,755 B** under tightened **1,660,000 B** ceiling, zero Tree-sitter / `UiTree` / `fret-data` / `fret-base`).
- **Modularization, Docs & Metadata (`2A` + `3B`)**: Extracted 113 `ExprChecker` helpers into `crates/fret-compiler/src/sema/expr/*` (zero `#[inline(never)]`, `registry_corpus` ceiling tightened to 101 allocs/file), extracted 36 tests out of `crates/fret-core/src/text/cache.rs`, cleared `#![warn(missing_docs)]` (154 items → 0 across `fret`, `fret-fluent`, `fret-bindgen` with synced CLDR tables), filled validated crates.io `keywords`/`categories` on 32 publishable crates, and ratcheted `sync_registries.py --check --skip-bindings` into CI preflight.
- **macOS Native `NSMenu` & ADR-0026 (`2B` + `3B`)**: Updated [ADR-0026](../adr/0026-platform-adapter-layer-and-windows-tsf-ime.md) for GPUI-parity IME scope (Windows IMM32; TSF explicit non-goal) and cross-platform MenuBar policy; implemented `platform/fret-platform-macos` `NSMenu` adapter (zero internal `fret-*` deps, standard `Cmd+H`/`Opt+Cmd+H`/`Cmd+Q` system shortcuts, deferred `Services` menu lifecycle restoration) and `fret-host` `MacOsMenuProvider` (single app-level owner, `HostApp::on_native_menu` hidden-pane/`OnDirty` delivery, `CloseDecision::Cancel` Quit veto, non-reentrant deferred popup tracking). Live WindowServer interactive modal tracking remains outside headless CI.
