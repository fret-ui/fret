# Plan 106 — Full CI Green Restoration, Giant-File Modularization, SemVer Hardening & `v0.1.0` Release Readiness

- **Status**: In Progress
- **Priority**: P0
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Language Spec](../fret-language-spec.md), [Pkg & ABI Spec](../fret-pkg-abi-spec.md), [Roadmap](../roadmap.md)

## Motivation & Baseline Findings (`main @ 8d898067f`)

GitHub Actions `CI` has failed 10 consecutive times in `Preflight` at `editors/tree-sitter-fret/test/verify.py` (`registries/fret-ui-app/src/components/tooltip.fret:414` uses `@theme(patch: { ... })`, which was missing from `editors/tree-sitter-fret/grammar.js`). Because `Preflight` aborted early, all downstream CI jobs (`lint-and-docs`, `wasm`, `wasm-sandbox`, `test-core`, `test-kits`, `test-ecosystem`, `package`) were skipped and masked 31 pre-existing failures across the workspaces:

- **Preflight / Grammar (`2`)**: `editors/tree-sitter-fret/test/verify.py` (`tooltip.fret:414`), `fret-editor-treesitter::live::official_sources_have_no_errors_or_missing_nodes`.
- **Root Core (`6`)**: `fret-base` (`compound_studio_s1::keyframe_writes_respect_driven_state_for_mouse_and_keyboard`, `wave4a_tabs_core::reload_readmits_only_final_destroy_panels_and_prepares_nested_tabs`), `fret-devtools` (4 privacy/computed-DAG tests).
- **Root Renderer & Host Examples (`8`)**: `fret-wgpu` (`compositing_preflight_commits_glyphs_once_and_preserves_the_last_frame_on_rejection` 64 B alloc), `fret-host::example/enterprise_dashboard` (2 draft/navigation tests), `fret-host::example/gallery` (5 capture/disclosure/collection/palette/outliner tests).
- **Kits (`16` beyond `fret-editor-treesitter`)**: `fret-cli` (1 DTCG export), `fret-lsp` (5 builtin package resolution / overlay / completion), `fret-dockspace` (1 reshape tracking), `fret-tooling` (1 truncation wrap), `fret-test` (4 harness reshape / matrix_smoke / zag navigation contrast), `fret-ui-assets` (4 pin focus ring / 20k-alloc virtual recycling regression / double-scale timeline clip / virtual grid scroll).

## Execution Waves

### Wave 1 — Unblock & Green the Entire CI Pipeline (P0, First-Principles Root-Cause Fixes)
- **`106-W1A` (`feat/plan106-w1a-treesitter`)**: Implement full spec-accurate `@theme(apply: ..., patch: { ... })` `ThemePatch` grammar in `editors/tree-sitter-fret/grammar.js` (matching `crates/fret-syntax/src/parser/directive.rs:460-486`), regenerate `src/parser.c` + `src/node-types.json` with `tree-sitter-cli@0.26.3`, update `queries/folds.scm`, add positive/negative corpus tests (`16/16`), verify `277/277` official `.fret` parses + `verify.py` + VS Code + site preflight.
- **`106-W1B` (`feat/plan106-w1b-core-test-fixes`)**: Diagnose and fix the 6 root failures in `fret-base` / `fret-data` / `fret-devtools` without weakening any security, privacy, or node-budget invariant.
- **`106-W1C` (`feat/plan106-w1c-cli-lsp-fixes`)**: Diagnose and fix the 6 tooling/LSP failures in `kits/fret-cli` (DTCG token expression export) and `kits/fret-lsp` (builtin `@fret_ui/*` package resolution & completion).
- **`106-W1D` (`feat/plan106-w1d-wgpu-text-fixes`)**: Diagnose and fix the 64 B allocation regression in `crates/fret-wgpu` `preflight_compositing` plus the text reshape tracking / truncation regressions across `crates/fret-core`, `kits/fret-dockspace`, `kits/fret-tooling`, and `kits/fret-test::harness`.
- **`106-W1E` (`feat/plan106-w1e-host-assets-matrix-fixes`)**: Re-test Cluster 4 (`fret-host` examples, `fret-test` matrix/zag, `fret-ui-assets` craft_oracle & registries — including the 20k-alloc virtual window recycling regression) on top of merged `W1A–W1D`, diagnose every remaining failure from first principles, and restore 100% green across root, kits, fuzz, FFI, and Bevy.

### Wave 2 — Giant Monolithic File Modularization, SemVer Hardening & Roadmap Sync
- **`106-W2A` (`feat/plan106-w2a-layout-and-render-split`)**: Modularize `crates/fret-core/src/layout.rs` (5,694 LOC), `crates/fret-core/src/layout/scroll.rs` (4,358 LOC), and `crates/fret-render/src/quad_shader.rs` (4,540 LOC) into cohesive submodules with zero public API / behavioral / `missing_docs` drift.
- **`106-W2B` (`feat/plan106-w2b-compiler-split`)**: Modularize `crates/fret-compiler/src/hir_emit/records.rs` (4,804 LOC) and `crates/fret-compiler/src/sema/resolve.rs` (4,509 LOC) with zero `.fretb` ABI or stack/allocation budget regressions.
- **`106-W2C` (`feat/plan106-w2c-semver-and-roadmap`)**: Burn down remaining high-value `EXISTING_LITERAL_SEAMS` in `crates/fret-devtools` (`29 → 0`), `crates/fret-render` (`21 → 0`), `crates/fret-compiler` (`24 → 0`), `crates/fret-loader` (`14 → 0`), and `crates/fret-base` (`13 → 0`) while keeping `FIXED_RECORDS <= 117`, `NON_DEFAULTABLE <= 2`, and zero bogus `Default` impls; sync stale `[PLANNED]` / `[IN PROGRESS]` markers in `docs/roadmap.md` against completed Plans 58–105.

### Wave 3 — Release Packaging Gate, Dual-Model Audit & Live Green CI Verification
- Run full `tools/build_archives.py`, `tools/check_package.py`, and `tools/smoke_packaged_crates.py` across all 44 publishable crates and fix any packaging/consumer defects.
- Run fresh-context **Codex `audit`** (`astra + high`, structured JSON) AND independent **Gemini `research` adversarial audit** across the full Plan 106 diff (`8d898067f..HEAD`); triage and fix all confirmed P0/P1 and high-value P2 findings.
- Verify full local + `wasm32` + FFI C99/C++20 + Bevy + fuzz + boundary/doc gates (plus remote Windows/Linux verification if platform/host paths changed), push `main`, and verify the live GitHub Actions `CI` workflow turns green.
