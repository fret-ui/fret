# Plan 113: Fearless Refactoring of `fret-base`, `fret-core/src/input/`, and UX/Interactive Oracles

## Context

After completing renderer, platform, editor, canvas, and SemVer hardening waves through [Plan 112](./112-fret-cpu-blur-shadow-and-cross-os-present.md), a codebase-wide maintainability and codegen audit identified the remaining oversized modules with real duplicated state-machine logic and avoidable WASM monomorphization overhead:

1. **`crates/fret-base`**:
   - Four monolithic files (`controls/choices.rs` 4,073 LOC, `controls/carousel.rs` 3,782 LOC, `controls/range.rs` 3,416 LOC, `runtime.rs` 3,363 LOC) duplicated subtree traversal (`next_subtree_node`, `is_display_contents`), wrapped-control reconciliation (`sync_wrapped_pairs`), pointer-lease candidate/capture boilerplate, motion sampling (`SampleChannel`), and action-route helpers.
   - `TypedProps<F>` closure generics, `Projection::attr(impl Into<SmolStr>)` inlining, stack `ControlSpec` copies, and `format!(...).into()` allocations in `carousel`/`toasts`/`meter`/`collection` inflated WASM codegen and triggered avoidable heap allocations.
2. **`crates/fret-core/src/input/`**:
   - `mod.rs` (3,895 LOC) and `pointer.rs` (4,252 LOC, including a 978-LOC `route_pointer_inner`) interleaved pure value types, events, node configuration, dispatch, clipboard requests, and pointer/wheel/pinch/overlay routing, repeating 5-clause live-target eligibility checks, pinch slot retirement, and button-demotion loops.
3. **`kits/fret-test/src/ux_oracles.rs` (5,387 LOC) & `kits/fret-tooling/src/oracle/interactive.rs` (3,532 LOC)**:
   - Both oracle suites had grown into single multi-thousand-line files while repeating overlay sampling, scroll/clip violation recording, and interactive sweep step auditing inside `ux_oracles.rs`.

## Architecture & First-Principles Design

Every extraction targets verified duplication or codegen overhead without introducing speculative abstractions (`enum Behavior` stays intact; no fake generic `DragStateMachine<T>`; `fret-tooling` remains strictly hostless and read-only; zero public API / SemVer / `#![forbid(unsafe_code)]` regressions).

### Track `113-W1A`: `crates/fret-base` Primitives, WASM Slimming & Modular Split
- Extract `controls/subtree.rs` (`SubtreeVisit`, `next_subtree_node`, `find_in_subtree`, `visit_subtree_mut`, `any_ancestor_until`, `is_display_contents`, `find_wrapped_focusable`, `sync_wrapped_pairs`).
- Extend `controls/pointer_lease.rs` (`PointerLeaseExt`: `retire_candidate`, `effective_capture_owner`, `has_active_candidate`) and extract `controls/motion_channel.rs` (`SampleChannel`).
- Unify `choices` action routing onto `ControlState::action_route` / `BaseRuntime::control_action_route` / `emit_control_action`.
- De-genericize `controls/props.rs::TypedProps<'a>` (`&'a dyn Fn(&str) -> UiValue`), outline `Projection::push_attr`, add `attr_static`/`attr_bool` and `&mut Projection` projection helpers (`project_with_rules`/`project_rules_with_attrs`), replace `format!(...).into()` / `.to_string()` with `smol_str::format_smolstr!`, and split `route_input_with_context` helpers while preserving bitwise `|` evaluation semantics.
- Decompose `choices/`, `carousel/`, `range/`, and `runtime/{bundle,reconcile,audit_tests}.rs` so every split file is `<= 999 LOC`.

### Track `113-W1B`: `crates/fret-core/src/input/` & `pointer/` Decomposition
- Extract `pointer_target_eligible`, `retire_pinch_slot`, `demote_buttons_where`, `tombstone_pinch_sessions_where`, and `retain_outside_presses`; relocate `UiTree::request_clipboard*` to `input/clipboard.rs`.
- Decompose `route_pointer_inner` into 6 zero-alloc `ControlFlow` stage helpers threaded via `Copy` `PointerRouteCtx` while preserving `const TRACE: bool` specialization and `ancestor_path` reuse.
- Split `input/{mod,types,actions,events,node_config,dispatch,clipboard}.rs` and `input/pointer/{mod,capture,overlay,pinch,reconcile,route,wheel,tests}.rs`, updating `tools/check_boundaries.py` (`HARDENED_SEAM_STRUCTS` and `FIXED_RECORDS`) atomically.

### Track `113-W1C`: `ux_oracles/` & `interactive/` Modularization
- Deduplicate `sample_overlay_with`, `record_scroll_or_clip_result` + `AuditStepMeta`, and `run_audited_step` + `record_control_dispatch` in `kits/fret-test/src/ux_oracles/`.
- Split `kits/fret-test/src/ux_oracles/{mod,helpers,temporal,single_focus,spurious_scroll,flush_clip,allocations}.rs` + `sweep/{mod,types,controls,audits}.rs` (preserving `--no-default-features` and `--features allocations` gating).
- Split `kits/fret-tooling/src/oracle/interactive/{mod,geometry,paint_bands,focus,numeric,scroll,modals,preferences,forms,tests}.rs`, preserving `pub(super)` `SeatTarget` fields and `geometry` helpers for sibling oracle modules.

### Track `113-W2`: Integration, Dual-Model Audit & Full Verification
- Merge all three tracks onto `main`, run dual-model adversarial audit (Codex + Gemini), fix confirmed findings, verify full workspace + `kits/` + `fuzz/` + `rustdoc -D warnings` + `check_boundaries.py` + `check_docs.py` + WASM demo gzip budgets (`site/verify_site.py --require-wasm`).

## Acceptance Criteria
- Zero public API, SemVer, or `#![forbid(unsafe_code)]` / `deny(clippy::unwrap_used, expect_used, panic)` regressions.
- All split production modules stay cohesive and maintainable (`<= ~1,034 LOC`).
- All workspace, `kits/`, `fuzz/`, `rustdoc`, boundary, docs, and `wasm32` demo gzip gates pass cleanly.

## Outcome
- **Completed & merged to `main`**:
  - `113-W1A` (`crates/fret-base`): Extracted `controls/subtree.rs` (`O(N)` stack DFS + in-place `retain` `sync_wrapped_pairs`), `PointerLeaseExt`, `controls/motion_channel.rs` (`SampleChannel`), de-genericized `TypedProps<'a>`, outlined `Projection::push_attr` + `attr_static`/`attr_bool`/`project_with_rules`, replaced heap `format!().into()` calls with `format_smolstr!`, and split `choices/`, `carousel/`, `range/`, and `runtime/{bundle,reconcile,audit_tests}.rs` (every split file `<= 999 LOC`).
  - `113-W1B` (`crates/fret-core/src/input/`): Split `mod.rs` (3,895 LOC) and `pointer.rs` (4,252 LOC) into cohesive submodules + `pointer/` 6-stage `ControlFlow` helpers, extracted `pointer_target_eligible`, `retire_pinch_slot`, `demote_buttons_where`, `tombstone_pinch_sessions_where`, and `retain_outside_presses`, relocated clipboard requests to `clipboard.rs`, updated `tools/check_boundaries.py`, and replaced `<const TRACE: bool>` / `hit.rs` closure monomorphizations with runtime `is_tracing()` / `without_tracing()` (saving **~78 KB raw / ~25–26 KiB gzip** across all 9 full-runtime WASM demos; `fret_web_player_bg.wasm`: `6,201,204 → 6,175,307 B`, `+24,693 B` margin; `12/12` demos passing `verify_site.py --require-wasm`).
  - `113-W1C` (`kits/`): Modularized `kits/fret-test/src/ux_oracles/` (max production file 902 LOC) and `kits/fret-tooling/src/oracle/interactive/` (max production file 549 LOC) with shared `sample_overlay_with`, `record_scroll_or_clip_result`, and `run_audited_step` helpers.
  - Dual-model audit (Codex + Gemini) confirmed 0 P0 and caught 8 concrete P1/P2 refinements (cross-seat overlay `command_context` preservation on `choices` `PRESS`, `PointerLeaseExt::retire_candidate` `cancel_candidate` fallback, `audits.rs` Stack area typo, `subtree.rs` `O(N)` stack DFS & in-place `retain`, `tests.rs` `top_overflow` default overflow parity, `pin.rs` last `bool_attr`, and `pinch.rs`/`wheel.rs` `too_many_arguments` elimination) — all fixed and verified.
