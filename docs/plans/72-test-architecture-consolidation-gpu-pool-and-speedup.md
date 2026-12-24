# Plan 72: Test Architecture Consolidation, GPU Pool Hygiene & Cross-Process Speedup

## Status

- **Priority**: P1
- **Status**: In Progress
- **Execution Mode**: 3 Disjoint Parallel Codex `dev` Waves (`P72-W1A` || `P72-W1B` || `P72-W1C`) -> Sequential Merge -> Fresh-Context Adversarial Audit -> Closure & Full CI / RTX 4090 Verification
- **Authoritative References**: [AGENTS.md](../../AGENTS.md), [CI Workflow](../../.github/workflows/ci.yml), [Nextest Config](../../.config/nextest.toml), [Plan 41](./41-test-and-verification-velocity.md)

## Problem Statement & Measured Baseline (`83620c3a0f`)

Before starting deep per-component `shadcn/ui` v4 Compound Primitives refactors (Plan 73+), static and runtime test-suite telemetry surfaced severe link-time, compile-time, and execution-time bottlenecks across the 979-file (~573k LOC) test suite:

1. **Three Critical Inline `src/` Test Monoliths** (causing multi-second incremental relinks and `__eh_frame` bloat):
   - `crates/fret-host/src`: ~32,738 inline test LOC
   - `crates/fret-data/src`: ~12,417 inline test LOC
   - `crates/fret-core/src`: ~11,100 inline test LOC
2. **Fragmented Integration Test Binaries & GPU Device Churn**:
   - `crates/fret-wgpu/tests`: 15 separate top-level `.rs` integration binaries (multiplying link time) and audit warnings around repeated GPU device initialization patterns.
   - `crates/fret-data/tests`: 10 separate top-level integration binaries.
3. **Seven Monolith Integration Test Files (>3,000 LOC each)**:
   - `kits/fret-datetime/tests/mounted_semantics.rs` (3,599 LOC)
   - `crates/fret-base/tests/controls/ranges.rs` (3,408 LOC)
   - `kits/fret-dockspace/tests/suite/logical.rs` (3,230 LOC)
   - `crates/fret-compiler/tests/integration/source_lints.rs` (3,226 LOC)
   - `crates/fret-data/tests/integration/native_virtual_audit.rs` (3,172 LOC)
   - `crates/fret-base/tests/controls/tree_catalog.rs` (3,059 LOC)
   - `crates/fret-core/tests/suite/core_integration/layout_solver.rs` (3,017 LOC)
4. **Cross-Process Cold `.fret` Compilation Bottleneck**:
   - Root workspace `cargo nextest run --workspace --profile ci -j 8` (6,843 tests): **23m 25s**, dominated by `fret-host::example/editor` (30+ tests at 45–121s each), `gallery` (55–71s each), and `streaming_ui` (102s) because each `nextest` OS process cold-compiles the full multi-registry `.fret` packages from scratch via `crates/fret-host/examples/support/package.rs`.
   - Kits workspace `cargo nextest run --manifest-path kits/Cargo.toml --workspace --profile ci -j 8` (2,705 tests): **18m 22s**, similarly dominated by repeated multi-registry cold compiles across `nextest` processes.
5. **Explicit Concurrency, Lock & Timing Hazards**:
   - `kits/fret-ui-assets/tests/gpu_goldens/registries.rs:61` spawns nested `cargo run -p fret-host --example gallery -- --verify-pixels` without isolating `CARGO_TARGET_DIR`, causing `.cargo-lock` contention and cold-compile 240s timeouts when invoked under `fret-kits`.
   - Two real `thread::sleep` polling loops in tests (`crates/fret-host/examples/gallery/watch.rs:228` and `examples/settings-starter/tests/settings/mod.rs:723`).
   - Nested workspace `kits/` has no local `kits/.config/nextest.toml`, so `cargo nextest run --manifest-path kits/Cargo.toml` does not inherit `[test-groups.gpu]` concurrency caps or anti-hang `slow-timeout` rules automatically.

## Architecture & Invariants (Anti-Goodhart Gate)

- **Zero Coverage Weakening**: Never delete assertions, skip scales/themes, or weaken runtime oracles to fabricate speedups. Every test moved out of `src/` or consolidated into a thematic binary must keep identical behavioral coverage.
- **Cold-Compile Stack Gates Preserved**: Any cross-process `.fretb` test compilation cache MUST be bypassed whenever `FRET_WORKBENCH_STACK_CHILD` or `FRET_NO_TEST_CACHE` is set, and MUST NEVER cache failing/diagnostic compilation tests, so 1 MiB cold-compile stack gates and compiler lint/error suites still execute the real cold compiler.
- **Content-Addressed & Race-Free Caching**: Disk caches key on BLAKE3 of all input sources, manifest/lint config, host tags, and test binary identity (`current_exe()` mtime/size), live inside the active Cargo target directory (never `C:` or repo root), and publish via atomic temp-file + rename.
- **CI & Single-Process `cargo test` Parity**: Every renamed/consolidated test binary updates `.github/workflows/ci.yml` and `.config/nextest.toml` in lockstep, and GPU test binaries remain safe under both `nextest` (multi-process) and `cargo test --test <bin>` (single-process multi-threaded).

## Disjoint Execution Waves

### Wave 72-A: Core, Data, WGPU, Compiler & Base Test Topology (`p72-a-core-data-wgpu`)
- **Owned paths**: `crates/fret-core/`, `crates/fret-data/`, `crates/fret-wgpu/`, `crates/fret-base/tests/controls/`, `crates/fret-compiler/tests/integration/`, `.config/nextest.toml`, `.github/workflows/ci.yml`
- **Objectives**:
  1. Extract public-API inline tests from `crates/fret-core/src` (~11.1k -> `<= 3k` inline LOC) and `crates/fret-data/src` (~12.4k -> `<= 3k` inline LOC) into consolidated integration test suites.
  2. Consolidate `crates/fret-data/tests` (10 -> 3 thematic binaries: `binary`, `suite`, `integration`) while keeping `--no-default-features --lib --test binary` and `--test suite deep_blueprint::` intact.
  3. Consolidate `crates/fret-wgpu/tests` (15 -> 3 thematic binaries: `pixel_tests`, `gpu_regressions`, `vello_layer`), audit `isolated_gpu*` vs shared `OnceLock` `headless_gpu()`, and update `.config/nextest.toml` + `.github/workflows/ci.yml` in lockstep.
  4. Decompose the 4 root monolith integration test files (>3k LOC) into submodules (`ranges/`, `tree_catalog/`, `source_lints/`, `layout_solver/`, `native_virtual_audit/`).

### Wave 72-B: Host Monolith Extraction, Cross-Process Example Cache & Deterministic Watchers (`p72-b-host-and-examples`)
- **Owned paths**: `crates/fret-host/`, `examples/settings-starter/`
- **Objectives**:
  1. Extract public-API inline tests out of `crates/fret-host/src` (~32.7k -> `<= 3k` inline LOC) into consolidated `crates/fret-host/tests/suite/` (routing any GPU-bound tests to `engine_embedding_contract` or matching `nextest.toml` GPU filters). Preserve `--features external-driver --test suite external_driver` and `--no-default-features`.
  2. Add a two-tier (`OnceLock` + atomic cross-process content-addressed `.fretb` disk cache under target dir) compilation cache in `crates/fret-host/examples/support/package.rs` (preserving source snapshots when needed by inspector tests and honoring `FRET_WORKBENCH_STACK_CHILD` / `FRET_NO_TEST_CACHE`) to slash `editor`, `gallery`, and `dopesheet_editor` test runtimes by an order of magnitude.
  3. Eliminate both real `sleep` calls (`crates/fret-host/examples/gallery/watch.rs:228` and `examples/settings-starter/tests/settings/mod.rs:723`) via deterministic channel/condvar synchronization.
  4. Investigate and speed up `crates/fret-host/examples/streaming_ui` long-tail test (`102s`) without weakening any draft/capture/focus/semantics assertion.

### Wave 72-C: Kits Consolidation, Nested Cargo Isolation & Kits Nextest Config (`p72-c-kits-and-assets`)
- **Owned paths**: `kits/fret-ui-assets/`, `kits/fret-datetime/`, `kits/fret-dockspace/`, `kits/fret-test/`, `kits/.config/`
- **Objectives**:
  1. Isolate `CARGO_TARGET_DIR` (preserving `RUSTC_WRAPPER` for `sccache`) for the nested `cargo run` spawn in `kits/fret-ui-assets/tests/gpu_goldens/registries.rs:61`.
  2. Add an atomic content-addressed cross-process `.fretb` compilation cache for clean reusable registry fixtures in `kits/fret-ui-assets` / `kits/fret-test` (opt-out via `FRET_NO_TEST_CACHE`, never caching diagnostic/failure compilation tests).
  3. Decompose the 2 kit monolith integration test files (>3k LOC): `kits/fret-datetime/tests/mounted_semantics.rs` (3,599 LOC) and `kits/fret-dockspace/tests/suite/logical.rs` (3,230 LOC) into clean submodules while preserving `--test mounted_semantics` and `--test suite`.
  4. Commit `kits/.config/nextest.toml` with `[test-groups.gpu]`, `[test-groups.gpu-sw]`, `default`, `fast`, `ci`, and `ci-sw-gpu` profiles matching root `.config/nextest.toml`.

## Acceptance Criteria

1. `python tools/check_boundaries.py`, `python tools/check_docs.py`, `cargo fmt --check`, and `clippy -D warnings` pass across root, `kits/`, and `fuzz/`.
2. `audit_tests.py` reports **0 Critical** findings (`fret-core/src`, `fret-data/src`, `fret-host/src` inline tests all below monolith threshold), `sleep_calls=0`, `nested_cargo_files=0`, `monolith_integration_files=0`, and consolidated `fret-wgpu`/`fret-data` binaries (`<= 3` each).
3. Measured wall-clock runtime of both root and kits `cargo nextest run --profile ci` improves substantially over the 23m 25s / 18m 22s baselines with zero skipped or weakened tests.
4. Single-process `cargo test --locked -p fret-wgpu --test pixel_tests` (and `gpu_regressions`, `vello_layer`) and RTX 4090 `gpu_goldens` (93/93) pass cleanly.
5. Fresh-context Codex adversarial audit over `main..HEAD` reports 0 unresolved P0/P1 findings.
