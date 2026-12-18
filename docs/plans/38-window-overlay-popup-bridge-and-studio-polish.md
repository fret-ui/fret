# Plan 38: Window Overlay Portal, MenuBar NativePopup Bridge, DockChromeTheme Polish & Studio Workbench Ergonomics

> **Status**: Completed (Merged to `main`, off `9d4a43f502`, post-merge adversarial audit 0 P0 / 8 P1 / 18 P2 — all 26/26 resolved)
> **Scope**: Close five downstream workbench ergonomics gaps surfaced by real multi-pane Studio host usage: (1) unclipped window-level overlay portal in `WindowChromeSlots` so 38 px header chrome popovers/menus never clip against `pane.clip`, (2) declarative host-side bridge promoting `studio::MenuBar` menus to cross-surface `NativePopup` with automatic fallback to the window-level overlay portal, (3) `DockChromeTheme` independent `active_tab_ink`, `inactive_tab_ink`, `splitter` color, and 2 px active tab indicator bar in `fret-host`, (4) optional single-line ellipsis on `studio::AssetTile` captions, and (5) optional compact single-row toolbar mode on `studio::LogConsole`.

---

## Codebase-Truth Baseline

Verified directly against `main` (`9d4a43f502`):
1. **`WindowChromeSlots` / `compose_pane` clipping (`fret-host`)**: `crates/fret-host/src/shell/driver/dock_paint.rs:658-670` pushes `ClipShape::host_rect(pane.clip)` around every pane and chrome slot; `crates/fret-host/src/shell/window_chrome.rs:7-44` exposes only fixed-height `top` and `bottom` strips. Any dropdown or popover anchored inside a 38 px header chrome surface clips to 38 px unless callers manually relocate menus into the scene surface.
2. **`NativePopup` vs `studio::MenuBar` boilerplate (`fret-host`)**: `crates/fret-host/src/shell/popup.rs:33-44` requires callers to construct `NativePopup { owner, surface, anchor, placement, working_area, fallback_root }` manually, while `registries/fret-ui-studio/src/components/menu_bar.fret` is purely hostless DSL (ADR-0002). A typed host-side declarative bridge removes boilerplate while keeping `fret-ui-studio` 100% hostless.
3. **`DockChromeTheme` ownership (`fret-host`, NOT upstream `dockspace`)**: `DockChromeTheme` (`#[non_exhaustive]`) lives in `crates/fret-host/src/shell/docking.rs:75-91` and is painted by `Painter` in `crates/fret-host/src/shell/driver/dock_paint.rs:366-541`. Active and inactive tabs currently share `ink`, splitters reuse `chrome`, and active tabs lack a dedicated 2 px indicator bar.
4. **`studio::AssetTile` caption wrapping**: `registries/fret-ui-studio/src/components/asset_grid.fret:75-81` uses `overflow_wrap: .anywhere` unconditionally, causing mid-word wraps on long filenames like `vault-lighting.scene.ron` even though `@fret(1)` already supports `truncate: true`.
5. **`studio::LogConsole` two-row chrome**: `registries/fret-ui-studio/src/components/log_console.fret:304-417` always stacks `header` and `filters` into two rows, compressing log output height in shallow bottom panels.

---

## Plan 38 Wave Roadmap

Tier A and Tier B each execute two 100% file-disjoint waves in parallel (workers edit & format only; coordinator merges and verifies serially on `main` including visual PNG inspection via `read_file`).

| Tier | Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- | --- |
| **A** | **P38-W1** | Window-Level Overlay Portal in `WindowChromeSlots` | `crates/fret-host/src/shell/{window_chrome.rs,docking.rs,driver/redraw.rs,driver/input/**,driver/mod.rs,driver/dock_damage.rs}`, `crates/fret-host/tests/window_overlay_portal.rs` | Extend `WindowChromeSlots` with `.with_overlay(SurfaceId)` / `.overlay()`; compose overlay strictly last over full window client bounds (unclipped by 38 px header/footer strips) in both live redraw and `capture_dock_rgba`; add transparent background hit-passthrough into top/bottom chrome & dock panes while routing hits on live overlay nodes/layers and modal locks to the overlay; verify CPU/GPU composite & damage parity | **Completed** |
| **A** | **P38-W2** | `studio::AssetTile` Single-Line Ellipsis & `studio::LogConsole` Compact Single-Row Toolbar | `registries/fret-ui-studio/src/components/{asset_grid.fret,log_console.fret}`, `kits/fret-ui-assets/assets/fret-ui-studio/src/components/{asset_grid.fret,log_console.fret}`, `kits/fret-ui-assets/tests/**` | Add opt-in single-line ellipsis prop (`truncate_caption: Bool = false`) to `AssetTile` / `AssetGrid` (preserving existing 2x text-scale wrapping defaults and visual QA); add opt-in `compact: Bool = false` single-row toolbar prop to `LogConsole` merging header + search + severity filters + actions into one wrapping row while preserving `export part` & a11y contracts; mirror byte-for-byte into `fret-ui-assets` with parity, behavior, and 1x/2x visual tests | **Completed** |
| **B** | **P38-W3** | `DockChromeTheme` Active/Inactive Ink, Splitter Color & 2 px Active Tab Indicator | `crates/fret-host/src/shell/docking.rs`, `crates/fret-host/src/shell/driver/{dock_paint.rs,dock_damage.rs}`, `crates/fret-host/tests/dock_chrome_theme.rs` | Extend `#[non_exhaustive] DockChromeTheme` with `Option<Color>` role overrides (`active_tab_ink`, `inactive_tab_ink`, `splitter`, `active_tab_indicator`) plus `resolved_*` inheritance helpers and `active_tab_indicator_height` (default `2.0` dp) with full-state WCAG contrast across `dark()`, `light()`, `high_contrast_dark()`, and `high_contrast_light()` presets; paint active vs inactive tab ink, dedicated splitter color, finite-sanitized colors, and focus-preserving 2 px active tab indicator bar with CPU/GPU damage & pixel golden tests | **Completed** |
| **B** | **P38-W4** | Declarative `NativePopup` <-> `studio::MenuBar` Host Bridge | `crates/fret-host/src/shell/{popup.rs,popup_bridge.rs,mod.rs}`, `crates/fret-host/src/lib.rs`, `crates/fret-host/tests/menu_popup_bridge.rs` | Add typed host-side declarative popup bridge (`MenuPopupBridge` / `AnchoredMenuPopup`) binding a trigger/bar surface (such as 38 px header `studio::MenuBar`) to popup content surface; automatically resolve anchor bounds across chrome/dock placements, promote to cross-window `NativePopup` when global positioning is available, and fall back cleanly into the window-level overlay portal (`P38-W1`) without manual `fallback_root` wiring or 38 px clipping; preserve focus return, Escape/outside-press dismissal, non-mutating handoff, and modal fencing | **Completed** |

---

## Verification & Acceptance Gates

- **Visual verification**: Capture and inspect rendered PNGs via `read_file` for `P38-W1` (unclipped dropdown over 38 px top bar), `P38-W2` (`AssetTile` single-line ellipsis + `LogConsole` compact single-row toolbar at 1x & 2x scale), and `P38-W3` (`DockChromeTheme` active/inactive ink, splitter color, and 2 px active tab indicator in dark/light/high-contrast).
- **Registry parity**: `cargo test --manifest-path kits/Cargo.toml --locked -p fret-ui-assets --test parity`.
- **Full CI-parity gates**: `fmt`, `check_boundaries.py`, `check_docs.py`, Clippy (`-D warnings`), `rustdoc -D warnings`, dual `wasm32`, full root/kits/fuzz/ffi/bevy/examples suites, all 10 `--locked` manifests, post-merge adversarial P0/P1/P2 audit, and 0-hit privacy/attribution scan.
