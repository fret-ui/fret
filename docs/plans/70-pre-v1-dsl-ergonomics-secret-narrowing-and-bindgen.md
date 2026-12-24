# Plan 70: Pre-v1.0 DSL Ergonomics, `Secret` Leaf Narrowing, and `.fret`-First `fret-bindgen` Unification

- **Status**: Completed (Merged to `main`)
- **Goal**: Resolve every pre-v1.0 authoring, specification, and Rust host-binding friction point without compromising Fret's core invariants (zero-VM `.fretb`, steady-state `0 B` heap alloc, `O(1)` single-node style matching, `Secret<T>` firewall, fail-closed Mod sandboxing, and `ADR-0011` controlled settlement).

---

## Architectural Decisions (Pre-v1.0 Lock)

| ID | Decision | Verdict | Key Guardrail |
| --- | --- | --- | --- |
| **D1a** | Bare same-name prop shorthand `Button(disabled)` | **Rejected** | Prevents JSX/HTML boolean-flag hallucinations and positional arg ambiguity. |
| **D1b** | Grouped part forwarding `export part { a, b = c }` | **Adopted (no `*`)** | Pure LL(1) frontend desugaring; inherits `Caps(Callee::part)` verbatim; never allow wildcard `*`. |
| **D1c** | Grouped event forwarding `export on { edit, outer = inner }` | **Adopted (zero new keyword)** | Reuses `export` + `on` (rejecting `forward`); registers exported events directly into the component public contract & `diff_app_abi`; never allow `*`. |
| **D1d** | True slot delegation `fill x => slot [outer]` | **Adopted** | Preserves inner fallback when outer caller omits `outer` (fixing fallback-swallowing trap). |
| **D2** | Bounded compile-time recursion `@max_depth(N, remaining as rem)` | **Adopted with 3 guards** | `1 <= N <= 8`, `<= 32` SCC template clones, top-down `#0..N` clone IDs for `Survivor Map`, `@mod override` broadcast to all `#0..N`, `E216` on unpruned `rem == 0`. |
| **D3** | `AppComponent` `let` DAG auto-split + 256-capped `find_key`/`contains` | **Adopted** | Keeps `MAX_DAG_LEN = 256` & `[u64; 4]` `live_mask`; `find_key`/`contains` App-only (`E610` in Skin/Mod), public discrete keys only (`E501` on Secret), explicit `Fault` on `len > 256`; plus `fret-base` `Collection` O(1) selected-tag label projection. |
| **D4/R7** | `CONTROLLER_KEYWORDS` SSOT + Prelude enums + `Length` controller props | **Adopted** | Unify `CONTROLLER_KEYWORDS` in `fret-loader::schema` (fixing `align` 14 vs 13 drift); add Prelude `AnchorSide`, `AnchorAlign`, `Placement`, `Orientation`, `ColorScheme`; replace unitless `Int` geometric controller props with `Length`. |
| **D5** | Dynamic conditional-omit `inout` (`:?`) | **Rejected → Lint** | Preserves static `is_provided` non-interference; add `W_REDUNDANT_INOUT_SHADOW_STATE` lint instead. |
| **D6** | `@high_contrast` theme flag fused into `.high_contrast` | **Adopted with layout invalidation** | 1-bit `ThemeScopeEntry::is_high_contrast`; nodes mutating layout/metrics under `when .high_contrast` mark `SUBTREE_USES_THEME_GEOM` and trigger `PAINT \| METRICS \| LAYOUT` on flip. |
| **D7** | RTL `TextStyle::direction = TextDirection::Inherit` | **Adopted (Bugfix)** | Fixes `.start` alignment for Latin/numeric text inside RTL containers; keeps explicit `.auto` opt-in; deletes 5 `when .rtl { text_align: .right }` hacks. |
| **S1** | `Secret<T>` Option 2 Pragmatic Stop-Loss & Leaf Bindgen Surface | **Adopted (Option 2)** | Keep verified `0x04`/`0x0D` two-level taint checker & `OP_WRAP_SECRET` intact (avoiding constant-lifting/DAG churn at `0 B` public-type cost); upgrade compiler `E501` diagnostics with plain-language quick-fix guidance (`w: 120dp, truncate: true`); clarify data/semantics/telemetry firewall vs GPU framebuffer pixel rendering in specs; surface opaque leaf scalar `Secret<T>` / `SecretStr<'s>` + `SubmitReceipt` in `fret-bindgen`. |
| **R1–R8** | `.fret`-First `fret-bindgen` Unification + `bus` Namespaces | **Adopted** | `export(package) bus Name { extern ...; action ... }` + qualified `PlaceExpr` (`::`); unified `HostBindableMount` + `SettleBackend` + linear `Edit<'s, P, C>` / `Settled<'s>` / composable `*Write<'s>` `WriteLens` (phase-checked **before** `target.clone()` so `Begin`/`Live`/`Cancel` stay `0 B` alloc!); `EntryPortDesc` per-instance ports; `@material` `#[repr(C, align(16))]` uniforms; `Secret<T>`/`SecretStr<'s>`; zero-alloc `resolve_token` + `TokenHandle`; `LiveMount`, `HostedSurface::parts_mut()`, `AppHost::with_mount`, `KeyedVecAdapter`; retire unused `#[derive(UiViewModel)]` and add `#[derive(UiCodec)]` with `TYPE_LAYOUT_HASH` for hostless domain kits. |

---

## Execution Waves (3 Tiers × 3-Way Parallel Disjoint T0 Worktrees)

### Tier 1: Core Engine, Schema SSOT, Spec Sync & `Secret` Leaf Narrowing
- **`P70-W1A` — RTL `TextDirection::Inherit`, `@high_contrast` Theme Fusion & Spec Sync**:
  - **Owned**: `crates/fret-core/src/text/**`, `crates/fret-core/src/tree/**` (theme invalidation flags), `crates/fret-data/src/runtime/theme/**`, `docs/{fret-language-spec,fret-pkg-abi-spec,contracts}.md` (`$view`/`$env` 18-slot sync with `ColorScheme?`, `grid_lanes` 7th topology sync).
- **`P70-W1B` — `CONTROLLER_KEYWORDS` SSOT, Prelude Enums & `Length` Controller Props**:
  - **Owned**: `crates/fret-loader/src/schema/**`, `crates/fret-compiler/src/typecheck/prelude/**`, `crates/fret-base/src/controls/**` (descriptor property types), `kits/fret-tooling/src/**` (aligning schema consumers).
- **`P70-W1C` — `Secret<T>` `E501` Quick-Fix UX & Leaf Ergonomics (Option 2 Stop-Loss)**:
  - **Owned**: `crates/fret-compiler/src/typecheck/{body,expr,expr/prelude,resources}.rs`, `crates/fret-compiler/tests/integration/{secret,semantics}.rs` (keep hardened `OP_WRAP_SECRET` & `0x04`/`0x0D` verifier intact; add actionable plain-language `E501` quick-fix diagnostics explaining geometry-oracle boxing and firewall-vs-pixel semantics + leaf `Secret<T>` regression coverage).

### Tier 2: DSL Composition Sugar, `bus` Namespaces & Bounded Computation
- **`P70-W2A` — Zero-New-Keyword Composition Sugar & `inout` Lint**:
  - **Owned**: `crates/fret-syntax/src/**` (`export part { ... }`, `export on { ... }`, `fill x => slot [outer]`), `crates/fret-compiler/src/{ast,hir,typecheck/structure/slots.rs,typecheck/components.rs}`, `kits/fret-tooling/src/{fmt,lint}/**` (`W_REDUNDANT_INOUT_SHADOW_STATE`), `kits/fret-lsp/src/**`.
- **`P70-W2B` — `export(package) bus Name { ... }` & Qualified `PlaceExpr`**:
  - **Owned**: `crates/fret-syntax/src/grammar/**` (top-level `bus` + `::` prefix in `PlaceExpr`), `crates/fret-compiler/src/{resolve,lower/host_bus.rs,typecheck/expr/places.rs}` (flatten into `0x0A` with derived `"<snake_case(Bus)>.<member>"` keys, preserve `E109`/`E507`, suggest `Bus::member` quick-fix on `Bus.member`).
- **`P70-W2C` — `@max_depth(N, remaining as rem)`, `let` DAG Auto-Split & Bounded Collection Lookup**:
  - **Owned**: `crates/fret-compiler/src/lower/{recursion.rs,dag_split.rs,expr.rs}`, `crates/fret-loader/src/mod_override.rs` (broadcast `@mod override` across `#0..N` clones), `crates/fret-data/src/vm/ops.rs` (`find_key`/`contains` 256-cap + `Fault`), `crates/fret-base/src/controls/collection/**` (O(1) selected-tag label projection).

### Tier 3: `.fret`-First `fret-bindgen` Unification, Host Ergonomics & Fearless Cleanup
- **`P70-W3A` — `fret-data` & `fret-host` Runtime Substrate**:
  - **Owned**: `crates/fret-data/src/{settle.rs,runtime/mount/mod.rs,runtime/theme/pool.rs,virtual_adapter.rs}`, `crates/fret-host/src/{live_mount.rs,surface.rs,app_host.rs}`.
  - **Scope**: `HostBindableMount`, `SettleBackend` (zero-panic subpath merge + dirty propagation), linear `Edit<'s, P, C>` / `Settled<'s>` / `WriteLens` (checking `ctx.phase` **before** `target.clone()` so `Begin`/`Live`/`Cancel` never allocate), zero-alloc `resolve_token` + `TokenHandle`, `LiveMount`, `HostedSurface::parts_mut()`, `AppHost::with_mount(...)`, and `KeyedVecAdapter<K, T>`.
- **`P70-W3B` — `kits/fret-bindgen` & `kits/fret-derive` Unification**:
  - **Owned**: `kits/fret-bindgen/src/**`, `kits/fret-derive/src/**`, `kits/fret-datetime/src/**`, `kits/fret-dopesheet/src/**` (adopting `#[derive(UiCodec)]` where beneficial).
  - **Scope**: `fret_bindgen::compile_package("fret.toml")` + thin companion crate guidance (avoiding Cargo `build.rs` fingerprint thrash), `bus`-scoped Rust sub-modules, composable `*Write<'s>` + `settle_write`, `EntryPortDesc` per-instance mount handles, `@material` `#[repr(C, align(16))]` uniform structs, `Secret<T>` / `SecretStr<'s>` masked wrappers + `SubmitReceipt`, typed `TokenHandle`, retire obsolete `#[derive(UiViewModel)]`, implement `#[derive(UiCodec)]` with `TYPE_LAYOUT_HASH` verification.
- **`P70-W3C` — Fearless Registry & Flagship Example Cleanup**:
  - **Owned**: `registries/{fret-ui-app,fret-ui-studio,fret-ui-game,recipes/hud,stories}/**` (+ mirrors in `kits/fret-ui-assets/assets/`), `examples/settings-starter/**`, `crates/fret-host/examples/table_showcase/**`.
  - **Scope**: Rewrite `menu.fret` with `@max_depth`, simplify `workbench_inspector.fret` & wrapper components with `export part { ... }` / `export on { ... }` / `fill => slot`, migrate `popover`/`tooltip`/`resizable` to Prelude enums + `Length`, delete redundant `inout` shadow states (`dock_tab_bar`, `log_console`) and `LogScan` CPS hacks, clean up all 50 redundant `.high_contrast` guards and 5 RTL text-align hacks, and migrate `examples/settings-starter` + `table_showcase` onto `fret-bindgen` + `bus` + `LiveMount` (deleting all 9 invisible `probe_*` nodes in `table_showcase`).

---

## Verification & Acceptance

1. Every tier passes targeted crate/kit tests before merging to `main` and unlocking the next tier.
2. Zero regressions across `crates/`, `kits/`, `fuzz/corpus`, `ffi/fret-ffi`, `bridges/fret-bevy`, `examples/settings-starter`, `wasm32-unknown-unknown`, and RTX 4090 GPU goldens.
3. Mechanical ratchets enforced: `W_REDUNDANT_INOUT_SHADOW_STATE` lint, `E501` clear quick-fix tests, `E216` unpruned recursion tests, `TYPE_LAYOUT_HASH` mismatch tests, `check_boundaries.py`, and `check_docs.py`.
4. Full adversarial Codex `audit` across Plan 70, fix all confirmed P0/P1 + high-value P2 findings, pass strict CI-parity, and push to `origin/main`.
