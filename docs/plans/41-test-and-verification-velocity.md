# Plan 41 — Test Suite, Boundary Checker & Verification Velocity Overhaul

**Status**: Completed (Merged to `main`)  
**Priority**: P0 (Engineering Velocity & CI Hygiene)  
**Execution Mode**: Tier A (`P41-W1` || `P41-W2`) -> Tier B (`P41-W3` || `P41-W4`) -> Adversarial Audit -> Measured Before/After Gates  
**Authoritative References**: [AGENTS.md](../../AGENTS.md), [CI Workflow](../../.github/workflows/ci.yml)

---

## Baseline Measurements (Pre-Plan 41 on `485bb93286`)

Measured on Windows 11 (24C/32T, 64 GB RAM, RTX 4090, warm `CARGO_TARGET_DIR`, `sccache`):

| Gate / Target | Baseline Time | Root Cause |
| --- | ---: | --- |
| `python -m unittest tools/test_check_boundaries.py` (82 tests) | **643.2s** (10.7 min) | `self.report()` mocks `walk_source_roots`, but 8 newer repo-wide `.rglob("*.rs")` checks in `check_boundaries.py::main()` run unmocked ~30 times over the entire repository. |
| `cargo nextest run --workspace` (6,154 tests, 92 binaries) | **401.7s** (71s build + 330.7s run) | 92 fragmented integration binaries; `editor`/`gallery` compile `.fret` serially at `opt-level = 0` for host/kit crates (24–66s each); GPU tests spawn 215 separate processes defeating `OnceLock`. |
| `kits` workspace `nextest` (2,167 tests, 67 binaries) | **301.3s** (152s build + 149.3s run) | Single test `zag_matrix_studio::localized_labels::*` takes **86.1s** (42 serial full-registry compilations); `MatrixRunner` recompiles fixtures/reloads per case/cell; `fret-cli`/`fret-test`/`fret-tooling`/`fret-ui-assets` run at `opt-level = 0`. |
| Redundant GPU & host `-p` passes (feature-unification thrash) | **~15 min wasted** | Alternating `--workspace` and `-p <crate>` with different feature sets triggers full recompiles (`1m49s` + `3m11s` + `3m05s` + `2m09s`) and re-runs already-executed GPU/editor tests. |
| Real `thread::sleep` in tests | **1 hit** | `crates/fret-host/src/hot_reload/test_support/reload_fs.rs:692` |

---

## Anti-Goodhart Invariants (Non-Negotiable)

1. **Zero Weakened Coverage**: Never drop assertions, skip scales/themes/languages, shrink case matrices, or suppress error/regression checks.
2. **Preserve Every CI `--test <name>` Entry**: Keep every binary name referenced by `.github/workflows/ci.yml`, `.config/nextest.toml`, or `AGENTS.md` intact.
3. **Preserve Pure `opt-level = 0` 1 MiB Stack Gate**: Both `editor` (`workbench_and_deep_blueprint_fit_a_one_mib_stack`) and `fret-data` (`deep_blueprint::`) must continue passing with every `[profile.dev.package]` key overridden to `opt-level = 0`.
4. **Zero New Dependencies & Zero Privacy Leaks**: Standard library and existing workspace dependencies only.

---

## Wave Breakdown

### Tier A (Parallel, Disjoint Ownership)

- **`P41-W1` — Boundary Checker 300x Speedup, `nextest` GPU Routing & Zero-Sleep Cleanup**
  - **Files**: `tools/check_boundaries.py`, `tools/test_check_boundaries.py`, `.config/nextest.toml`, `crates/fret-host/src/hot_reload/test_support/reload_fs.rs`
  - **Goals**:
    - Collect repository `.rs` files once inside `check_boundaries.py::main()` and inject/route source scanning so `check_boundaries.py` avoids duplicate full-tree walks.
    - Patch repo-wide source scanners inside `test_check_boundaries.py::BoundaryReportTests::report()` while retaining dedicated real-repo coverage so `test_check_boundaries.py` drops from **643s to < 5s** with 100% of 82+ tests passing.
    - Register Plan 39/40 GPU test binaries (`plan39_world_sdf`, `plan40_world_mtsdf`, `plan39_material_admission`, `plan39_gpu_debug_and_stats`, `wave6_plan15c_wesl`) in `.config/nextest.toml` (`gpu`, `fast`, `ci-sw-gpu`).
    - Eliminate the raw `thread::sleep` in `crates/fret-host/src/hot_reload/test_support/reload_fs.rs:692` without introducing Windows `ERROR_SHARING_VIOLATION` flakes.

- **`P41-W2` — `kits/` Long-Tail Compilation Elimination**
  - **Files**: `kits/fret-test/**`, `kits/fret-cli/tests/**`, `kits/fret-lsp/tests/**`, `kits/fret-ui-assets/tests/**`
  - **Goals**:
    - Refactor `kits/fret-test/tests/suite/zag_matrix_studio/localized_labels.rs` to compile one shared multi-entry `.fret` module (all 21 cases x English/translated entries) and mount each entry from the single compiled `FretBundle` (**86.1s -> < 5s**, zero assertions removed).
    - Cache compiled initial & reload blueprints across cells/cases in `kits/fret-test/src/matrix/` (`MatrixRunner` / `MatrixSession`) and reuse shared compiled bundles in `matrix_smoke.rs` and `zag_matrix_app/navigation.rs`.
    - Eliminate redundant serial full-registry compilations in `kits/fret-ui-assets/tests/` (`studio_menu_toggles_select_once_per_activation`) and `kits/fret-lsp/tests/protocol.rs` (`canonical_story_resolves_to_its_exact_builtin_source`).

### Tier B (Parallel, Disjoint Ownership, After Tier A Merges)

- **`P41-W3` — `editor`/`gallery` Parallel Compilation & Integration Binary Consolidation**
  - **Files**: `crates/fret-host/examples/editor/**`, `crates/fret-host/examples/gallery/**`, `crates/fret-host/tests/**`, `crates/fret-core/tests/**`
  - **Goals**:
    - Parallelize independent `.fret` package compilations in `editor::load_editor_sources()` and `gallery` (`catalog_index_and_all_story_shells_compile_without_errors`, `build_app_host`) with `std::thread::scope` (preserving deterministic order) and add process-wide `OnceLock` caching for immutable compiled fixtures where safe.
    - Consolidate non-CI-pinned integration test binaries in `crates/fret-core/tests/` (into `tests/suite/main.rs`, keeping `authored_tree_heap.rs` isolated) and `crates/fret-host/tests/` (into `tests/suite/main.rs`, keeping `engine_embedding_contract.rs`, `phantom_hud.rs`, `wave6_multisurface.rs` separate for CI & `.config/nextest.toml`).

- **`P41-W4` — Cross-Workspace `[profile.dev]` Alignment & GPU Verification Ergonomics**
  - **Files**: `Cargo.toml`, `kits/Cargo.toml`, `fuzz/Cargo.toml`, `ffi/fret-ffi/Cargo.toml`, `bridges/fret-bevy/Cargo.toml`, `examples/settings-starter/Cargo.toml`, `crates/fret-wgpu/tests/support/screen_polish.rs`
  - **Goals**:
    - Align `[profile.dev.package.*]` across all workspaces (promote `fret-syntax` to `opt-level = 2`; add `opt-level = 1` for `fret-wgpu`, `fret-host`, `fret-driver`, and `kits/*` crates so shared `CARGO_TARGET_DIR` caches stay warm and debug tests execute 2-3x faster while preserving the CI pure `opt-level = 0` 1 MiB stack gate).
    - Inspect and eliminate any avoidable contention/overhead in `screen_polish::disabled_screen_glass_encodes_no_captures_copies_or_filters` and confirm single-process `cargo test` GPU reuse via `OnceLock`.

---

## Acceptance Criteria

- [x] `python -m unittest tools/test_check_boundaries.py` passes all tests in `< 10s` (**643.2s -> 5.75s**, 86/86 tests including real-repo source wiring and Windows case-collision regressions — **112x speedup**).
- [x] `kits/fret-test` `localized_labels_matrix_preserves_english_and_publishes_host_overrides` passes in `< 10s` (**86.1s -> 3.23s**, **26.7x speedup**; `manual_navigation_matrix`: **25.1s -> 1.94s**; `studio_menu_toggles`: **24.8s -> 2.30s**).
- [x] `audit_tests.py` reports `sleep_calls=0` and eliminates fragmented-binary warnings on `fret-core` and `fret-host` (**92 -> 75** root test binaries, incremental `fret-host` relink **71s -> 6.03s**).
- [x] Pure `opt-level = 0` 1 MiB stack gate (`editor` 1/1 + `fret-data deep_blueprint` 4/4) passes on Windows.
- [x] Full CI-parity verification passes after resolving all 10/10 adversarial Codex audit findings (0 P0, 2/2 P1, 8/8 P2).

---

## Measured Before/After Summary

| Gate / Benchmark | Before (`485bb93286`) | After Plan 41 | Speedup |
| --- | ---: | ---: | ---: |
| `python -m unittest tools/test_check_boundaries.py` | 643.2s (82 tests) | **5.75s** (86 tests) | **112x** |
| Clippy + Rustdoc + Wasm32 (all workspaces) | 510s (8m 30s) | **266s** (4m 26s) | **1.9x** |
| All 11 real-GPU suites (256 tests, single-process `OnceLock`) | 179+s (`nextest`) | **25.6s** (`pixel_tests`: 6.49s) | **7.0x** |
| Full root workspace + GPU + editor + gallery (6,154 tests) | ~23 min (Gate 3) | **5.65 min** (339.1s) | **4.1x** |
| `kits` workspace `nextest` (2,169 tests) | 301.3s (4 slow) | **159.5s** (0 slow > 30s) | **1.9x** |
| `zag_matrix_studio::localized_labels` | 86.10s | **3.23s** | **26.7x** |
| `zag_matrix_app::manual_navigation_matrix` | 25.09s | **1.94s** | **13.0x** |
| `component_behavior::studio_menu_toggles` | 24.76s | **2.30s** | **10.7x** |
| `fret-host` incremental test relink | 71s | **6.03s** | **11.8x** |
| Real `thread::sleep` calls in tests | 1 | **0** | Cleared |
