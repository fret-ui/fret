# Fret Agent Instructions

## Verification

For day-to-day CPU iteration, run `cargo nextest run --profile fast --workspace --lib --tests`.
For GPU suites sharing a `OnceLock`, use `cargo test --test <bin> -- --test-threads=1` to reuse one device in one process.

Run these commands before committing to `main` (root `--workspace` excludes `kits/` and `fuzz/`):

```bash
cargo test --workspace
cargo test --manifest-path kits/Cargo.toml --workspace
cargo test --manifest-path fuzz/Cargo.toml --locked --test corpus
python3 tools/check_boundaries.py
python3 tools/check_docs.py
```

- Match [CI](.github/workflows/ci.yml) gates: `cargo fmt --check` and Clippy (`-D warnings`) across all three workspaces (root, `kits/Cargo.toml`, `fuzz/Cargo.toml`), root `RUSTDOCFLAGS="-D warnings" cargo doc --locked --workspace --no-deps`, `wasm32-unknown-unknown` package checks, `python3 -m unittest tools/test_check_boundaries.py`, and `ffi/fret-ffi`, `bridges/fret-bevy`, and `site/wasm-demos` whenever touching runtime, asset, or render seams (set `CARGO_NET_OFFLINE=true` offline).
- **Fix Once, Ratchet Forever.** Lock systemic authoring, styling, layout, control-protocol, ABI, or boundary fixes into a matching `fret check` lint, `fret fmt --check` rule, `fret semver-check` gate, `fret preview --check` oracle, `check_boundaries.py` check, or `fret-test` matrix case in the same change.
- Mirror every add, edit, or delete across `registries/{fret-ui-app,fret-ui-studio,fret-ui-icons,fret-ui-game,recipes/hud,stories}` byte-for-byte into `kits/fret-ui-assets/assets/` and keep generated bindings (`table_showcase/bindings.rs`) in sync by running `python3 tools/sync_registries.py`, then run `cargo test --manifest-path kits/Cargo.toml -p fret-ui-assets --test parity`.
- For rendering, layout, or skin changes, run the real-GPU tests in [CI](.github/workflows/ci.yml)'s `gpu-goldens` job (`pixel_tests`, `vello_layer`, `pixel_goldens`, and renderer upload/atlas/shader regressions), inspect rendered PNGs and diffs visually, and verify heap, allocation, and ABI budgets.
- Consolidate mount and reload options into typed config structs consumed via exhaustive destructuring on reload/rebuild paths, and cover every security or budget tightening helper with monotonicity tests.

## Boundaries

- Inject time and assets into hostless and renderer crates; keep ambient clocks, filesystem I/O, windows, event loops, and native accessibility adapters in the host.
- Isolate OS-native FFI, COM, Objective-C, and system protocol bindings (IME, rich native clipboard formats, OS drag-and-drop, etc.) in per-OS crates under `platform/` (`fret-platform-*`) exposing safe, non-reentrant Rust APIs; keep `crates/` and `kits/` `#![forbid(unsafe_code)]`, and add or extend a `platform/` crate whenever native OS integration is genuinely needed instead of building brittle safe workarounds in `fret-host`.
- Keep one `@fret(1)` v1 pipeline (`fret-syntax` -> `fret-compiler` -> `fret-loader` -> `fret-data`), one headless control contract (`CONTROL_TAGS` / `BaseRuntime`), and one `DrawList` ABI for CPU and GPU; reload assets in place on canonical `v1` names without legacy or cross-version compatibility forks.
- Mutate retained state in place without cloning unchanged subtrees, whole-tree validation scans, or steady-state per-frame heap allocations.
- Keep interaction in headless controllers; express visual styling via pure-static `skin` + single-node `O(1)` `when` predicates, `as export part` masks, and `@theme` scopes over read-only visual projections; route domain engines and stylized shaders through host extension seams.
- Protect cross-crate public structs from field-addition breaks: keep seam options, snapshots, and capability sets behind private fields with builder/accessor methods, or mark deliberate `pub`-field config, token, and decoration structs `#[non_exhaustive]` with `Default` (fixed-definition value types such as `Rect` or `Color` are exempt; defining crates still destructure exhaustively internally).
- Keep layout-engine internals (`taffy`) encapsulated inside `fret-core` with zero public API leakage (expose `fret_core::Direction`).
- Keep datetime libraries out of `crates/` and `chrono` out of all Fret workspaces (`crates/`, `kits/`, `fuzz/`); reserve `jiff` (`default-features = false`) for civil dates in `kits/fret-datetime`.
- Treat `repo-ref/` as read-only reference material outside the Cargo dependency graph.
- Keep internal planning labels (`Plan NN`, `Wave X`, `S1`/`S2`/`G1`/`G2`) out of user-facing surfaces: UI copy, story IDs/titles/filenames, registry exports, examples, and production identifiers must use product-domain names (keep planning references confined to `docs/plans/` and historical regression test modules).

## Read for the Change

- **Runtime APIs, ABI budgets, or lifecycle changes**: read [Core Contracts](docs/contracts.md).
- **Layering, subsystem topology, or ownership**: read [Architecture](docs/architecture.md) and the owning [ADR](docs/adr/README.md).
- **Controls, skins, or capability placement**: read [ADR-0002](docs/adr/0002-capability-placement.md), [ADR-0012](docs/adr/0012-skin-agnostic-controls.md), and [ADR-0029](docs/adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md).
- **OS-native adapters (`platform/*`), IME, or FFI boundaries**: read [ADR-0026](docs/adr/0026-platform-adapter-layer-and-windows-tsf-ime.md).
- **Component UX defaults, visual/style debugging, or per-component audits**: read [Component Craft Standards](docs/component-craft-standards.md) and follow [the component craft skill](.agents/skills/fret-component-craft/SKILL.md); record systemic authoring or styling traps as DSL lint/oracle candidates in Section 5.
- **Editing or validating `.fret` files**: read the frozen [`@fret(1)` language specification](docs/fret-language-spec.md) and the [authoring skill](.agents/skills/fret-authoring/SKILL.md).
- **Package manifests (`fret.toml`), `.fretb`/`.fretpak` binary ABI, or Mod sandboxing**: read the frozen [Package & Binary ABI Specification](docs/fret-pkg-abi-spec.md).
- **Planned tracks and acceptance criteria**: read the [plan index](docs/plans/README.md).
