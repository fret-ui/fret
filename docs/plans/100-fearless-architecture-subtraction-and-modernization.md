# Plan 100 — Fearless Architecture Subtraction, Single-SSOT Seams, and Modern DSL Cleanup

**Status:** In progress at `87dce28dcf`. Completed `100-W1A` through `100-W1C`, `100-W2A` through `100-W2D`, `100-W3`, `100-W4A`, `100-W4B`, `100-W5`, and core foundations `F1-A` through `F4`. Remaining work covers the rest of `100-W4C`. See the [RTX 4090 results](../benchmarks.md).
**Specs:** [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Language Spec](../fret-language-spec.md), [Package & Binary ABI Spec](../fret-pkg-abi-spec.md), [ADR-0002](../adr/0002-capability-placement.md), [ADR-0029](../adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md), [ADR-0032](../adr/0032-intrinsic-schema-emit-firewall-and-pso-cache-abi.md)

## Goal

Following the completion of [Plan 96](./96-compiler-schema-worklist-and-pso-abi-hardening.md) and
[Plan 97](./97-end-to-end-profiling-and-120hz-performance-hardening.md), execute a disciplined,
first-principles **architecture subtraction and modernization** pass before `v0.1.0` publication:

1. **Eliminate dual-track state and scattered lifecycle hooks** so every subsystem has ONE
   canonical source of truth (`NodeLifecycle`, `LayerStack::OpenLayer`, orthogonal runtime
   visibility flags, `ResolvedAxisConstraint`, `MountedBundle`, `RendererRequirements`,
   `TransientLayerPool`, and `VISUAL_PROJECTION_STATES`).
2. **Eliminate unnecessary complexity weight** — most notably stripping language/compiler/loader/VM
   `Secret<T>` Information-Flow-Control (IFC) taint tracking while strictly preserving sensitive-input
   control redaction (`secret: true`, `PrivateGlyph`, clipboard/A11y/DevTools redaction, `zeroize`)
   and physical `DataStore` isolation that denies secret paths even when allowlisted.
3. **Close host-ergonomics and Game-UI/DSL seams** identified in competitor and engine integration
   audits (`fret-bindgen`, `fret-ffi`, partial theme patches, `sqrt`/`hypot`, subtree `hud_scale`,
   and `RadialMenu` outputs).

## Execution Waves & Status

| Wave | Scope | Primary Owned Paths | Status |
| --- | --- | --- | --- |
| **100-W1A** | **`fret-data` Lifecycle SSOT, Dead-Branch Subtraction & Store Lock Removal**: Delete unreachable `Computed.authored`/`ParkedReaders` branches; split `TreeSubscriptions` onto `PathId`-indexed storage; introduce ONE compile-time-exhaustive `NodeLifecycle` (`attach_node`/`retire_nodes`, zero-alloc scratch, `check_boundaries.py` guardrail) owning all node sidecars; replace `BundleChanges` double `Mutex` hot path with store-owned generational `SlotMap` while preserving `DataStore: Send + Sync`; unify `store::RowProjection` + `store::ValueLens` into one `PathId -> Projection` table. | `crates/fret-data/src/{store/,runtime/mount*}`, `crates/fret-data/tests/`, `tools/check_boundaries.py` | **Completed** (`7ed37b4288`) |
| **100-W1B** | **Core & Base Single-SSOT Subtraction**: Collapse `Overlay`/`FloatingTree` onto `LayerStack::OpenLayer` (delete `legacy_geometry: bool`, shrink `FloatingTree` to controller-intent `OverlayRequests`); replace `control_display` `Display::None` clobbering with orthogonal runtime visibility reason bits in `NodeFlags::display_for_query`; unify `BorderBoxConstraints` onto `[ResolvedAxisConstraint; 2]` plus `Length::resolve_px_or_percent` shared with Base `range`/`split_pane`. | `crates/fret-core/src/` (excluding `src/text/`), `crates/fret-base/src/` | **Completed** (`4b50c05fff`) |
| **100-W1C** | **Collapse `MountedBlueprint` into `MountedBundle`**: Promote missing virtual-row/source-metadata/ownership/staged-adapter capabilities onto `MountedBundle`, unify `ControlChanges::take_delta_into` and multi-tree publication, remove `ControlMount::{Source,Bundle}` and `with_bundle_control_inputs`, migrate callers, and retire the `MountedBlueprint` struct. | `crates/fret-data/`, `crates/fret-base/`, `crates/fret-{host,inspector,devtools}/`, `kits/fret-{test,tooling,cli,table,grid,timeline,game,graph,bindgen}/`, `benches/` | **Completed** (`2fb3bb97a6`, `2bf93a2cc5`) |
| **100-W2A** | Support dynamic `write_lenses` via `SettleBackend` and generate `RelativeDelta` and `VectorChannel` bindings. | `kits/fret-bindgen/`, `crates/fret-data/` | **Completed** (`ed76d07490`) |
| **100-W2B** | Add recoverable `FretInputBatch` progress and generalize the lock-free `FastChannel`. | `ffi/fret-ffi/` | **Completed** (`dfb8215fb5`) |
| **100-W2C** | Retain focus across virtual jumps, expose virtualization exports, unify `VirtualCell` and add `VirtualGrid`. | `crates/fret-{core,base,compiler,loader}/`, `registries/fret-ui-app/` | **Completed** (`e56825fff3`) |
| **100-W2D** | Remove the `ViewModel` double clone, add typed `ListDelta<K, T>` and unify `HostTransactionSink`. | `kits/fret-bindgen/`, `crates/fret-data/` | **Completed** (`ed76d07490`) |
| **100-W3** | **WGPU Single-SSOT & Transient Layer Pool**: Typed `RendererRequirements` SSOT, `RendererCapabilities::{indexed_gradients, indexed_bg_images}`, `DrawPipeline` + `PreparedOp` split, unified `PassView` SSOT, physical descriptor-keyed `TransientLayerPool` with monotonic texture IDs & hysteresis. | `crates/fret-wgpu/` | **Completed (`8bebc81e69`)** |
| **100-W4A** | **FR Layout & Overflow Lints**: `unbounded_fr_in_intrinsic_flex` and `unclipped_fr_text_overflow` in `hir_lint/fr_layout.rs`, fixing 14+ real layout/overflow traps across registries, examples, and playground presets. | `crates/fret-compiler/`, `registries/`, `examples/`, `site/demos/playground/presets/` | **Completed (`30ae74dbf5`)** |
| **100-W4B** | **Freeze B Registry Modernization & State SSOT**: Modernize official registries to Freeze B idioms (`-2,002` net lines across 350 files), expand `VISUAL_PROJECTION_STATES` SSOT to all 24 canonical states with compile-time invariant, and default `Icon`/`NamedIcon` to `currentColor` (`color: Color? = null`). | `registries/`, `kits/fret-ui-assets/`, `crates/fret-data/src/schema.rs`, `kits/fret-tooling/` | **Completed (`835a4ee50b`)** |
| **100-W4C** | Finish partial theme patches and subtree `hud_scale`. The math intrinsics `sqrt` and `hypot` landed in `3afb5b084b`, and `RadialMenu` selection outputs landed in `a418518b1c`. | `crates/`, `registries/` | **Partially complete** |
| **100-W5** | **Strip `@fret(1)` `Secret<T>` IFC Taint Tracking & Revise Specs (Option A)**: Remove `Secret<T>`/`extern secret`/Sema `taint.rs`/`OP_WRAP_SECRET`/`TAINT_*`/`ValueTaint`/`SecretStr` across syntax, compiler, loader, VM, bindgen, tooling, registries, and recook `.fretb`/`.fretpak` fixtures (`W5A`); update language/ABI specs, ADRs, skills, editor grammars, and playground (`W5B`). Strictly keep `secret: true` -> `ROM_NODE_SECRET`, `PrivateGlyph`, `zeroize`, clipboard/A11y/DevTools redaction, and hardened physical `DataStore` `PathPrivacy::Secret` isolation for `Sandboxed` mounts. | `crates/fret-{syntax,compiler,loader,data,host}/`, `ffi/fret-ffi/`, `kits/`, `registries/`, `editors/`, `site/`, `docs/`, `.agents/skills/` | **Completed** (`W5A` + `W5B`, [ADR-0033](../adr/0033-sensitive-control-redaction-and-physical-mod-isolation.md)) |
| **F1-A** | Move duplicate binding checks to Sema, distinguish `TypeKind::Error`, retain structured `TypedBody` types and bound recursion. | `crates/fret-{syntax,compiler}/` | **Completed** (`b4d5ab6e1e`) |
| **F1-B** | Unify expression lowering, constant and predicate evaluation, and cycle detection. | `crates/fret-compiler/`, `tools/` | **Completed** (`2c90d99dfe`) |
| **F2** | Split `MountedBundle` into host, image and scratch, unify `MountCommitEnvelope` and commit staged text hashes transactionally. | `crates/fret-data/` | **Completed** (`46571e2f1f`) |
| **F3** | Unify live interaction reconciliation, scope and hover eligibility in Core. Consolidate Base sidecars, control keys and surface admission. | `crates/fret-core/`, `crates/fret-base/` | **Completed** (Core `84c098c76f`, Base `255e1090b6`) |
| **F4** | Consolidate renderer preparation and layer prepasses in `PrepareConfig` and `LayerPrepassConfig`. | `crates/fret-wgpu/` | **Completed** (`d5100b109c`) |

## Invariants & Verification

- Every wave runs in an isolated worktree with symmetric cross-model adversarial auditing before
  merging to `main`.
- Strictly disjoint from [Plan 98](./98-editor-ide-ecosystem-and-ai-primitives.md) editor/IME/a11y/platform
  ownership (`kits/fret-editor*`, `crates/fret-core/src/text/`, `crates/fret-a11y/`, `platform/*`,
  `crates/fret-host/src/shell/window/ime*`).
- Every subtraction wave must preserve or tighten existing heap (`<= 8.60 MB` / 10k nodes), ABI,
  `0 B` steady-state allocation, `Send + Sync`, and RTX 4090 GPU golden gates.
