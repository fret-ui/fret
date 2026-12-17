# Plan 37: Core Slimming, Unified Reconciler & Opt-in External Test Driver

> **Status**: In Progress (Tier A: `P37-W1` || `P37-W2` || `P37-W3` || `P37-W4` -> Tier B: `P37-W5`, off `1a56f379f4`)
> **Scope**: Unify disclosure `Space`-release activation and shrink remaining receipt/write-back duplication in `fret-base`; unify cold-mount, full-reload, and scoped-reload publish phases in `fret-data` without regressing password/editor sessions or steady-state allocations; continue decomposing `fret-host`'s `dock_router` and `surface_dispatch` with an explicit injected dispatch clock; migrate `gallery` and `table_showcase` onto `AppHost`; and deliver an opt-in, default-off `external-driver` (`FRET_DRIVER=stdin|socket`) automation seam aligned with `fret-test`'s existing `SemanticLocator::within` contract.

---

## Codebase-Truth Baseline

Verified against `main` (`1a56f379f4`) before starting Plan 37:
- **Already implemented (skip duplicate work)**:
  - `ControlledChannel<T>` (`crates/fret-base/src/controls/controlled.rs`), `TypedProps<F>` (`controls/props.rs`), `PortTransaction` / `ControlledPort` (`runtime/transaction.rs`).
  - `MountCommitPipeline` (`crates/fret-data/src/runtime/mount/reload/pipeline.rs`) and `publish_reconciliation` (`reload/commit.rs:215`).
  - Round-1 `fret-host` input split (`crates/fret-host/src/shell/driver/input/{mod.rs,decode.rs,file_drop.rs,modal_fence.rs}`) and `AppHost` builder (`crates/fret-host/src/app_host.rs`, already adopted by `examples/editor`).
  - `fret-test` `SemanticLocator::within(scope)` (`kits/fret-test/src/driver.rs:527`) and `Selector::then` / `Finder::Within` with 547 LOC of scoped driver tests (`kits/fret-test/tests/suite/driver.rs`).
- **Confirmed Plan 37 gaps**:
  1. **Disclosure `Space` activation mismatch & receipt duplication (`fret-base`)**: `Collapsible` and `Accordion` (`Behavior::Disclosure` in `controls/disclosure.rs:632`) activate on `Space` `KeyDown`, whereas `Switch`, `Checkbox`, `Toggle`, and `Button` activate on valid seat-scoped `Space` `KeyUp`. Meanwhile `runtime/transaction.rs:1163` & `:2284` duplicate receipt outcome decisions and `disclosure.rs` / `layers/dismissal.rs` / `menus/menu.rs` duplicate write-back / retract-close boilerplate.
  2. **Reconciliation publish-phase drift (`fret-data`)**: Cold mount (`mount.rs:1249-1268`), full reload (`reload/commit.rs:320-664`), and scoped reload (`reload/scoped.rs:554-850`) still execute parallel publish sequences for events/choreography, structure/controls/parts, query/projection, and focus/portal/invalidation. Unifying these stages inside `MountCommitPipeline` must strictly preserve `TextEditConfig::preserves_session` (password `reveal_masked` toggle), scoped fallback on `reset_sessions`/`rebind_parts`, survivor identity, and zero steady-state allocation gates.
  3. **Remaining `fret-host` input monoliths & ambient clock**: `shell/driver/input/dock_router.rs` (1,940 LOC) and `surface_dispatch.rs` (1,077 LOC) remain large, and `surface_dispatch.rs:365` reads ambient `Instant::now()` directly instead of taking an explicit injected timestamp for deterministic external input dispatch.
  4. **Unmigrated `HostSession` examples**: `examples/gallery` and `examples/table_showcase` still bootstrap `HostSession` directly rather than using `AppHost`.
  5. **Opt-in external automation driver (`FRET_DRIVER`)**: No opt-in `external-driver` feature or `FRET_DRIVER=stdin|socket` deterministic command/observe automation seam exists yet in `fret-host`.

---

## Plan 37 Wave Roadmap

Tier A executes four 100% file-disjoint waves in parallel (workers edit & format only; coordinator merges and runs strictly serial warm-cache builds on `main`). Tier B (`P37-W5`) builds on Tier A's explicit dispatch clock (`P37-W3`) to wire the non-default `external-driver` feature cleanly into `fret-host`.

| Tier | Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- | --- |
| **A** | **P37-W1** | `fret-base` Disclosure `Space`-Release Unification & Receipt Slimming | `crates/fret-base/src/**`, `crates/fret-base/tests/**` | Move `Collapsible` & `Accordion` (`Behavior::Disclosure`) triggers to seat-scoped `Space` press/release (`KeyUp`) matching `Switch`/`Checkbox`/`Toggle`/`Button` (preserving `Enter`, `HoldButton`, `Rating`, and menu typeahead), with focus-change/disable/rebind/repeat/cancel/multi-seat regressions; deduplicate shared receipt outcome decisions in `runtime/transaction.rs` and shared write-back / retract-close helpers across disclosure/layers/menus | **Pending** |
| **A** | **P37-W2** | `fret-data` Unified Mount / Reload Publish Pipeline | `crates/fret-data/src/runtime/mount.rs`, `crates/fret-data/src/runtime/mount/**`, `crates/fret-data/tests/**` | Extend `MountCommitPipeline` to unify ordered publish phases (events/choreography, structure/controls/parts, query/projection, focus/portal/invalidation) across cold mount, full reload, and scoped reload while preserving `TextEditConfig::preserves_session`, scoped fallbacks, survivor identity, and zero steady-state allocation gates | **Pending** |
| **A** | **P37-W3** | `fret-host` `dock_router`/`surface_dispatch` Split & Explicit Dispatch Clock | `crates/fret-host/src/shell/driver/input/**` | Split `dock_router.rs` (pointer/capture, scroll lifecycle, keyboard/focus) and `surface_dispatch.rs` (admission, dispatch, post-dispatch) into cohesive submodules; add explicit-timestamp internal dispatch entrypoints (`dispatch_to_at` / injected `Instant`) eliminating ambient `Instant::now()` for deterministic automation while preserving native callers 100% | **Pending** |
| **A** | **P37-W4** | `AppHost` Migration for `gallery` & `table_showcase` | `crates/fret-host/examples/gallery.rs`, `crates/fret-host/examples/gallery/**`, `crates/fret-host/examples/table_showcase.rs`, `crates/fret-host/examples/table_showcase/**` | Migrate both `HostSession`-based examples (`gallery` and `table_showcase`) onto `AppHost` builder cleanly while preserving all interactive tests and 1 MiB stack budgets | **Pending** |
| **B** | **P37-W5** | Opt-in `external-driver` Feature (`FRET_DRIVER=stdin\|socket`) & `fret-test` Conformance | `crates/fret-host/Cargo.toml`, `Cargo.lock`, `crates/fret-host/src/{lib.rs,app_host.rs,shell/mod.rs,shell/driver/mod.rs,shell/automation/**}`, `crates/fret-host/tests/external_driver.rs`, `kits/fret-test/tests/suite/driver.rs` | Add non-default native-only `external-driver` feature, strictly off by default (zero threads/listeners/stdin reads without explicit `FRET_DRIVER=stdin` or `FRET_DRIVER=socket:...`); bounded framing, local-only IPC with per-session auth token & request/queue caps, deterministic main-thread `input -> advance -> settle -> observe` reusing `P37-W3`'s explicit clock and preserving modal/seat/occupant/privacy redaction; add `fret-test` driver conformance tests | **Pending** |

---

## Verification & Acceptance Gates

- **Parallel Tier A workers**: Edit strictly within owned disjoint files + `cargo fmt` only (no concurrent `cargo nextest` across worktrees).
- **Merged `main` (strictly serial)**: Full root/kits/fuzz/ffi/bevy suites, `tools/check_boundaries.py`, `tools/check_docs.py`, Clippy (`-D warnings`, including `fret-host --features external-driver`, `--features gamepad`, and `--no-default-features`), `rustdoc -D warnings`, `wasm32-unknown-unknown` checks, `cargo package --locked --no-verify` + `check_package.py`, post-merge adversarial P0/P1/P2 audit, and full `git log -p` privacy/attribution scan.
