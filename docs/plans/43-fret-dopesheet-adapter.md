# Plan 43: First-Party `kits/fret-dopesheet` Adapter (`dopesheet = "0.2.0"`)

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Bootstrap Skeleton -> Tier A (`P43-W1` || `P43-W2`) -> Tier B Integration & End-to-End Suite -> Adversarial Audit & Visual Verification -> Full Verification
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [ADR-0002](../adr/0002-capability-placement.md), [Component Craft Standards](../component-craft-standards.md)

## Goal

Provide a first-party, hostless, `#![forbid(unsafe_code)]`, `wasm32`-compatible `kits/fret-dopesheet` adapter bridging the headless `dopesheet = "0.2.0"` nonlinear timeline / dope-sheet / F-Curve / NLE engine with `fret-canvas` (`Painter2D`), `fret-core` (`PaintOverlay` & `InputEvent`), and `fret-data` (`DataStore` declarative `.fret` projections), mirroring Fret's `dockspace -> fret-dockspace`, `jellyflow -> fret-graph`, and `gridloom-core -> fret-table` architecture.

## Architecture & Scope

1. **Crate Placement & Boundaries (`kits/fret-dopesheet`)**:
   - Registered in `kits/Cargo.toml`, `tools/check_boundaries.py` (`HOSTLESS_RUNTIME`, `MINIMAL_ROOTS`, `COMPILER_FREE_ROOTS`), and `.github/workflows/ci.yml` (`wasm32-unknown-unknown` check).
   - Dependencies: `dopesheet = { version = "0.2.0", default-features = false, features = ["edit", "binary", "std"] }` (plus optional pass-through Cargo features `serde`, `gltf`, `otio`, `parallel`), `fret-base`, `fret-canvas`, `fret-core`, `fret-data`, `fret-render`, `rustc-hash`, `smallvec`, `smol_str`, `thiserror`.
   - Zero ambient clocks, zero filesystem/window/thread dependencies; all playback time advances via explicit injected `dt_secs` / `Tick` inputs.

2. **`P43-W1` — `Painter2D` Renderer, `DopesheetStyle`, `DopesheetClipPainter` & `PaintOverlay` Bridge**:
   - `DopesheetStyle` (`#[non_exhaustive]`, `Default`, `dark()`, `light()`, `high_contrast_dark()`, `high_contrast_light()` with WCAG-safe palette tokens and sanitization).
   - `DopesheetClipPainter` trait allowing host apps to paint custom clip waveforms, thumbnails, or markers into visible clip rects using `Painter2D`.
   - `DopesheetRenderer` + `DopesheetOverlay` (`PaintOverlay`) rendering `dopesheet::view::TimelineViewSnapshot` cleanly into Fret's shared `DrawList` ABI:
     - 3-tier Flicks ruler grid & ticks, work/loop range shading, timeline markers, track row zebra striping & selection highlight;
     - Dopesheet keys (distinct diamond/bezier/stepped/summary glyphs) + NLE clips (crossfades, loop ticks, reversed/warped indicators, live drag previews);
     - F-Curve editor (Y-axis grid, monotonic cubic Bezier & stepped curves, M4 modifier bands, Bezier tangent handles, split-view divider);
     - Playhead cursor/scrubber & marquee box with retained static layer caching and a verified `0 B` steady-state warmed allocation gate.
   - Offscreen CPU PNG visual captures (`dopesheet-split-dark.png`, `dopesheet-split-light.png`) inspected visually.

3. **`P43-W2` — Hostless Session, Input Router, Declarative `.fret` Projection & Multi-View Host**:
   - `DOPESHEET_TAG` / `DOPESHEET_TAGS` (`TagSpec` extension registration) and `DopesheetPanes` binding.
   - `DopesheetSession` wrapping `DopesheetWorkspace` and `MultiViewHost` with injected deterministic time (`advance_playback(dt_secs)`), `.dsbin` binary save/load (`encode_doc` / `decode_doc`), optional `gltf` / `otio` pass-throughs, and snapshot lifecycle management.
   - `DopesheetInput` mapping `fret-core::InputEvent` (pointer press/move/release/cancel, wheel zoom/pan, playhead scrubbing, keyframe click/multi-select/marquee, live `PreviewWorkspace` key drag + `Escape` cancel + commit, NLE trim/slip/slide/split, tangent handle drag, `Space` transport, `Ctrl+Z` / `Ctrl+Shift+Z` undo/redo, `Delete`, `F` frame-all, frame-step arrows) into `dopesheet` transactions with typed `DopesheetOutcome` (`#[non_exhaustive]`).
   - `DopesheetMount` publishing read-only `.fret` `DataStore` projections (playhead readout via `format_playhead_readout`, FPS/timebase, zoom, view mode, selection count, undo/redo availability, playback/loop state, visible track header rows, and selected-key inspector fields) plus hostless accessibility announcements (`DopesheetA11ySummary`).

## Worktree & Ownership Partition

| Wave | Tier | Owned Write Set | Out of Scope |
| --- | --- | --- | --- |
| `P43-W1` | Tier A | `kits/fret-dopesheet/src/{style.rs,paint.rs,paint/**}`, `kits/fret-dopesheet/tests/render.rs` | `input.rs`, `mount.rs`, `session.rs`, `a11y.rs`, `kits/Cargo.toml`, `Cargo.lock` |
| `P43-W2` | Tier A | `kits/fret-dopesheet/src/{session.rs,input.rs,mount.rs,a11y.rs}`, `kits/fret-dopesheet/tests/interaction.rs` | `style.rs`, `paint.rs`, `paint/**`, `kits/Cargo.toml`, `Cargo.lock` |

## Acceptance Criteria

- `kits/fret-dopesheet` builds and passes all unit, integration, `0 B` steady-state allocation, `.dsbin`, optional `gltf`/`otio`, and `wasm32-unknown-unknown` checks.
- Offscreen CPU PNG renders (dark + light split Dopesheet/F-Curve/NLE layouts) pass visual inspection.
- Adversarial Codex P0/P1/P2 audit findings triaged and resolved; `check_boundaries.py`, `test_check_boundaries.py`, `check_docs.py`, Clippy `-D warnings`, `fmt --check`, and `kits` workspace nextest all green.
