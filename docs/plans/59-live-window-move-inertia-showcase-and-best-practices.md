# Plan 59: Live Window-Move Redraw, Best Practices & Bevy-Style Showcase Gallery

> **Status**: Completed (Merged to `main`)
> **Scope**: Keep animated surfaces alive during Win32 modal move/size loops under `#![forbid(unsafe_code)]`, add physical window-inertia sloshing to `water_tracker`, audit and ship offline authoring skills + `docs/best-practices.md` + `fret skill` CLI, clean up 30 legacy HUD craft warnings and migrate `sandbox_hud` to Plan 57 localization, overhaul the official website and interactive Gallery into a Bevy-style showcase with an embedded tabbed source viewer and 1-click Live Playground handoff, promote `water_tracker` v2 and `streaming_ui`, and add a runnable `resource_producers` example.

---

## Codebase-Truth Baseline

Verified against `main` (`784da739b4`) before starting Plan 59:
- **Win32 modal move/size pause**: `WindowPacing::admit_at` returns `false` (`RedrawRequest::Ready`) when `WM_PAINT` arrives before the refresh period, expecting `about_to_wait()` to schedule the next frame. During Win32 modal move/size (`WM_ENTERSIZEMOVE..WM_EXITSIZEMOVE`), the OS modal loop blocks `about_to_wait()`, stalling animations until the user releases the title bar.
- **Authoring skills & legacy HUDs**: `.agents/skills/fret-authoring` and `kits/fret-cli/README.md` still contained `dead_press_on_primitive` snippets and omitted recent layout/directive additions (`grid_lanes`, `@scroll_scope`, `@flip`). `examples/{hud,phantom_hud,sandbox_hud}.fret` carried 30 `fixed_height_text_leaf` warnings allowlisted in `examples_v1.rs`, and `sandbox_hud` still hardcoded localized strings instead of Plan 57 `t(...)` + `Localizer`.
- **Site & Gallery**: `site/demos/gallery/stories/studio.fret` and `site/demos/playground/presets/dual-skin.fret` referenced unknown controller `headless::ScrubNumber` (real controller is `headless::DragNumber`), Gallery had only two stories with no search/source viewer/Playground handoff, `docs/media/` lacked distinct previews for `water_tracker` v2 and `streaming_ui`, and `site/build_site.py` had a filename collision between `.agents/skills/fret-authoring/references/best-practices.md` and `docs/best-practices.md`.
- **Packaging & Linux CI hygiene**: `crates/fret-data/src/store/tests/patch_value.rs` tripped `tools/check_package.py`'s crate-archive test-path gate, and `reload_fs::watcher_survives_a_panicking_wake_callback` could observe an empty `O_TRUNC` file on Linux `inotify` when using raw `fs::write`.

---

## Plan 59 Wave Roadmap

| Wave | Focus Area | Key Deliverables | Status |
| --- | --- | --- | --- |
| **P59-W1** | Live Modal-Move Redraw & Window-Inertia Slosh | `#![forbid(unsafe_code)]` Win32 `ModalRedraw` (`GetGUIThreadInfo(GUI::INMOVESIZE)` + one-shot `SetTimer` + bounded `join_worker` drop), `HostApp::on_window_moved`, `WindowEvent::Moved` due-frame promotion, `water_tracker` real window-acceleration slosh + `06-window-shake.png` (0 steady-state allocs over 2,160 shake frames) | **Done** |
| **P59-W2** | Best Practices, `fret skill` CLI & Legacy HUD Cleanup | Fixed all `dead_press_on_primitive` skill snippets, authored 10-chapter [docs/best-practices.md](../best-practices.md), shipped offline `fret skill list` / `fret skill export` with byte-parity embedded skills, eliminated all 30 `fixed_height_text_leaf` HUD warnings and removed allowlists, migrated `sandbox_hud` + `embedded_3d_sandbox` to Plan 57 `t(...)` + `Localizer` (English/Hebrew RTL) | **Done** |
| **P59-W3** | Bevy-Style Gallery, Source Viewer, Showcases & `resource_producers` | Fixed `headless::ScrubNumber` -> `headless::DragNumber` and ratcheted `site_presets.rs` against real `CONTROL_TAGS`, rebuilt `site/demos/gallery/` (6 categorized stories, search, `?story=` deep links, viewport presets, embedded tabbed `.fret`/Rust/`fret.toml` source viewer + Copy + 1-click Live Playground handoff, 0 extra WASM bytes), promoted `water_tracker` v2 (Aadi Chowdhury attribution) & `streaming_ui` (OpenAI attribution), fixed `site/build_site.py` docs collision, added runnable `crates/fret-host/examples/resource_producers` (`asset://`, `rt://`/`scene://`, `ninepatch://`, async loading/ready/error/stale-discard), polished `water_tracker` accessibility & reduced motion and `streaming_ui` structured manifest + scroll feedback | **Done** |
| **CI Hygiene** | Crate Archive & Linux `inotify` Hardening | Moved `crates/fret-data/src/store/tests/patch_value.rs` -> `patch_value_tests.rs` (33/33 `check_package.py`), switched `reload_fs` fixture writes to atomic `NamedTempFile::persist`, switched `ModalRedraw::drop` to `crate::worker::join_worker` + poison recovery | **Done** |

---

## Verification & Acceptance Gates

- **Adversarial Audit**: Independent fresh-context P0/P1/P2 audit over `784da739b4..HEAD` with full triage and closure.
- **Full Strict CI-Parity**: Root + `kits/Cargo.toml` + `fuzz/Cargo.toml` `fmt --check`, `clippy --all-targets -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc`, `cargo nextest run` (root, `complex-scripts`, `kits`, `fret-bindgen --doc`, `resource_producers`, `water_tracker`, `streaming_ui`, `live_hud`, `phantom_hud`, `embedded_3d_sandbox`), RTX 4090 GPU `gpu_goldens` (`--features registry-goldens`) + `fret-wgpu` GPU regressions, `fuzz` corpus, `wasm32` (`root`, `kits`, `site/wasm-demos`), `ffi/fret-ffi`, `bridges/fret-bevy`, `site/build_site.py` + `site/verify_site.py`, `tools/check_boundaries.py`, `tools/test_check_boundaries.py`, `tools/check_docs.py`, `tools/check_package.py` (33/33), visual PNG verification, and zero-leak privacy scan.
