# Plan 96 — Compiler Session Caching, Single-Source Intrinsic Schema, Arena Worklists, and PSO-Cache ABI Hardening

**Status:** Completed (Merged to `main`: `96-W1` Session `QueryDb`/`CompiledLibrary` reuse, `96-W2` Single-Source Intrinsic Schema + Modified-C Sema Closure + `hir_emit` Firewall, `96-W3` Heap-Backed Arena HIR Worklists + `Arc<ExprNode>` shared DAG, `96-W4A` PSO-Cache `.fretb` `abi_fingerprint`, and `96-W4B` Zero-Alloc `O(1)` Keyed Table 64-bit Bloom Mask + Sema Rest-Prop Firewall all landed and verified; disjoint from [Plan 95](./95-editor-ecosystem-fearless-refactor.md) and [Plan 98](./98-editor-ide-ecosystem-and-ai-primitives.md))  
**Specs:** [ADR-0032](../adr/0032-intrinsic-schema-emit-firewall-and-pso-cache-abi.md), [ADR-0028](../adr/0028-arena-ir-compiler-and-query-engine.md), [ADR-0029](../adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md), [ADR-0003](../adr/0003-fret-source-model.md), [Language Spec](../fret-language-spec.md), [Package & Binary ABI Spec](../fret-pkg-abi-spec.md)

## Goal

Close the four post-Plan-91 compiler/tooling seams and lock in the enduring architecture sealed in
[ADR-0032](../adr/0032-intrinsic-schema-emit-firewall-and-pso-cache-abi.md) without reopening
frozen `@fret(1)` surface syntax or introducing global compiler thread pools:

1. Connect `fret-compiler`'s existing `QueryDb` + immutable `CompiledLibrary` cache to upper-layer
   compilation entry points (`EmbeddedPackages`, Gallery, `fret-cli`, `fret-lsp`, test harnesses)
   for a measured 5x–10x multi-story / catalog compile speedup across native and single-threaded
   WASM.
2. Elevate `fret-loader::schema` into a single-source Intrinsic Registry driving Sema, Emit, Loader,
   Lowering, and LSP, and enforce Modified Option C algebraic length/policy domain closure
   (`Length -> UpperBound` / `Length -> Size` one-way widening, closed
   `clamp(Length, Length, UpperBound) -> Length`, total `CalcLengths` `%` bases) plus the strict
   `hir_emit` correctness firewall (`Ty::Error` poison absorption left of emit, zero poisoned
   `.fretb` output).
3. Convert the three deep recursive Arena HIR passes (`hir/lower.rs`, `sema/expr.rs`,
   `hir_emit/expression.rs`) into explicit heap-backed worklists, deleting the 71
   `#[cfg_attr(debug_assertions, inline(never))]` stack-outlining crutches.
4. Stamp `.fretb` headers with `abi_fingerprint = blake3(intrinsic_schema + vm_isa_version)` for
   the desktop PSO-cache Mod workflow (keeping `fret-data`/`fret-loader` zero-dep on
   `fret-compiler`), and add first-class zero-alloc `O(1)` Keyed Table projections with table-epoch
   early cutoff and a 64-bit Key-Bucket Bloom mask (`dirty_buckets` / `watched_buckets`) to replace
   hot-path `O(N)` `find_key` scans in `@virtual` rows.

## Execution Waves & Ownership

| Wave | Scope | Primary Owned Paths | Exit Gates |
| --- | --- | --- | --- |
| **96-W1** | **Session `QueryDb` & `CompiledLibrary` Reuse**: Thread session-owned `QueryDb` + `CompiledLibrary` reuse through `EmbeddedPackages` (`kits/fret-tooling/src/project/embedded.rs`, `project.rs`), Gallery catalog compile, `fret-cli`, `fret-lsp`, and `fret-ui-assets` fixtures (zero `rayon` inside `fret-compiler`; optional outer-CLI `std::thread::scope` DAG-level file parallelism only if benchmarked worthwhile afterward). | `kits/fret-tooling/src/project/`, `crates/fret-compiler/src/query/`, `kits/fret-cli/`, `kits/fret-lsp/`, `kits/fret-ui-assets/tests/fixtures/` | Cold vs. warm catalog compile benchmark (`every_embedded_blueprint_compiles`, `catalogs_parse_every_file`, Gallery 42-story compile) drops by >= 3x–5x; byte-identical `.fretb` outputs; zero cross-session leak tests pass. |
| **96-W2** | **Single-Source Intrinsic Schema + Modified-C Sema Closure + `hir_emit` Firewall**: Expand `crates/fret-loader/src/schema.rs` into the canonical Intrinsic Registry table (name, ABI type, value domain, nullability, layout/paint bits, docs); drive `fret-compiler` (`sema`, `model`, `hir_emit`) and `fret-lsp` from that table; enforce one-way widening (`Length -> UpperBound`, `Length -> Size`), closed `clamp(Length, Length, UpperBound) -> Length`, and total `CalcLengths` `%` basis closure across layout + post-layout paint/typography slots (keeping `TextStyle` opaque); enforce `Ty::Error` poison absorption in Sema with zero emission on any Sema error. | `crates/fret-loader/src/schema.rs`, `crates/fret-compiler/src/{sema,model,hir_emit}/`, `crates/fret-data/src/runtime/mount/style/`, `kits/fret-lsp/` | Single-source drift test proves every `BuiltinProp` has unified Sema/Emit/Loader/LSP metadata; Sema rejects `.unbounded`/`.fit`/`1fr` in `Length` slots; `clamp(min, val, .unbounded)` lowers cleanly; `radius: 50%` & all `%` `Length` slots resolve with 0 `LowerFault`s; cascading-error suppression LSP tests + zero-emission-on-error firewall tests pass. |
| **96-W3** | **Heap-Backed Arena HIR Worklists**: Refactor deep recursion in `crates/fret-compiler/src/{hir/lower.rs, sema/expr.rs, hir_emit/expression.rs}` (and related helper dispatchers) to explicit heap worklists over flat Arena HIR indices; delete the 71 `#[cfg_attr(debug_assertions, inline(never))]` workarounds. | `crates/fret-compiler/src/{hir,sema,hir_emit,public_interface}/` | Windows `opt-level = 0` `1 MiB` stack gate (`workbench_and_deep_blueprint_fit_a_one_mib_stack`, `deep_blueprint::*`, plus adversarial deep nesting test) passes with 0 `inline(never)` crutches; Release WASM gzip budgets shrink further; `fuzz` corpus green. |
| **96-W4** | **PSO-Cache `.fretb` `abi_fingerprint` + Zero-Alloc `O(1)` Keyed Table Projection**: Add `abi_fingerprint = blake3(intrinsic_schema + vm_isa_version)` to `.fretb` headers and `fret-loader` admission; define desktop `.fretpak` source + optional fingerprinted `.fretb` cache/recompile helper in `kits/fret-tooling` (keeping `fret-data`/`fret-loader` zero-dep on `fret-compiler`); add `O(1)` Keyed Table projection in `DataStore` + VM with table-epoch early cutoff and 64-bit Key-Bucket Bloom mask (`dirty_buckets` / `watched_buckets`, `watched_buckets = 0` on virtual slot recycle), and migrate `command_palette.fret` away from `find_key`. | `crates/fret-loader/`, `crates/fret-compiler/src/hir_emit/`, `crates/fret-data/src/{store,runtime}/`, `kits/fret-tooling/`, `registries/fret-ui-studio/src/components/compound/command_palette.fret` | `check_boundaries.py` confirms `fret-data`/`fret-loader` have zero dependency on `fret-compiler`; mismatched `abi_fingerprint` triggers clean reject / desktop source recompile + cache hit on second load; 120 Hz single-key Keyed Table virtual-list benchmark passes with `0 B` steady-state allocations and `<= 1/64` row re-eval wake rate. |

## Coordination & Non-Interference Boundaries

- Strictly disjoint from MacBook's [Plan 95](./95-editor-ecosystem-fearless-refactor.md) (`kits/fret-editor*`, `crates/fret-core::text` standalone shaper, `crates/fret-a11y`, `platform/fret-platform-*`).
- Can run sequentially or interleaved alongside Plan 92 (`@fret_ui/app` Nova flagship + 4-axis `@theme`) and [Plan 94](./94-studio-dcc-polish-and-universal-ux-test-infra.md) (`@fret_ui/studio` polish + 4-pillar UX test infra), with **96-W1** recommended early because it accelerates every test run in Plans 92 and 94.
