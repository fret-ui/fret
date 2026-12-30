# ADR-0032: Single-Source Intrinsic Schema, `hir_emit` Firewall, Heap Worklists, Keyed Table Masks, and PSO-Cache `.fretb` ABI

- **Status**: Accepted
- **Date**: 2026-12-28

## Context & Decision Drivers

- Completing Plan 91 ([ADR-0028](./0028-arena-ir-compiler-and-query-engine.md),
  [ADR-0029](./0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md)) unified Fret onto
  one Arena HIR + `QueryDb` + `CompiledLibrary` compiler pipeline and a deterministic `.fretb` VM,
  while exposing five enduring architectural boundaries that must be sealed before `v0.1.0` and
  third-party Mod ecosystems solidify:
  1. **Multi-crate property-table drift & value-domain seams**: `BuiltinProp` lives in
     `fret-loader::schema`, while property type domains, nullability, layout/paint flags, and LSP
     metadata remain duplicated across `fret-compiler`, `fret-data`, and `fret-lsp`. Treating
     layout policies (`.unbounded`, `.fit`, `1fr`) and `%`-relative lengths inconsistently across
     Sema and Lowering caused late runtime defects (`clamp` dropping `.unbounded`, `%` `min`/`max`
     lost in `gap`, cross-unit `max(dp, rem)` hitting `MissingInput`).
  2. **Cold library recompilation**: `QueryDb` and immutable `CompiledLibrary` artifacts exist in
     `fret-compiler`, but upper-layer entry points (`EmbeddedPackages`, Gallery, CLI, fixtures)
     still invoke stateless cold package compilations.
  3. **Host thread-stack recursion**: Arena HIR stores nodes in contiguous `u32`-indexed slabs, yet
     deep lowering/sema/emit traversals still use Rust call-stack recursion, requiring 71
     `#[cfg_attr(debug_assertions, inline(never))]` annotations to pass the Windows `opt-level = 0`
     `1 MiB` stack gate.
  4. **Error recovery vs. runtime soundness**: Live editors, Playgrounds, and Streaming GenUI need
     flicker-free feedback on incomplete source, whereas `fret-loader` and `fret-data` require
     strict, zero-silent-swallow bytecode invariants (`LowerFault` ratchet) and deterministic Mod
     sandboxing.
  5. **Third-party Mod composability and cross-version `.fretb` evolution**: Third-party Mod
     authors cannot edit host Rust ViewModels (making `O(N)` `find_key` scans tempting inside
     `@virtual` rows), and freezing `.fretb` as a permanent cross-version binary ABI before `v1.0`
     would lock internal tables against future algebraic simplification.

## Decision Outcome

Refine [ADR-0003](./0003-fret-source-model.md) and [ADR-0028](./0028-arena-ir-compiler-and-query-engine.md)
with six positive architectural contracts governing compiler hardening, runtime reactivity, and
binary distribution:

1. **Single-Source Intrinsic Registry Schema**:
   - Elevate `fret-loader::schema` into a single declarative Intrinsic Registry defining every
     built-in property's canonical name, ABI type, value domain, nullability, layout/paint impact,
     and documentation summary.
   - Drive `fret-compiler` Sema validation, `hir_emit` encoding, `fret-loader` verification,
     `fret-data` lowering expectations, and `fret-lsp` completions/hover docs from this single
     source of truth.
2. **Algebraic Length/Policy Closure with One-Way Widening (Modified Option C)**:
   - Keep `Length` as a single unfragmented scalar algebra type for users and component parameters
     (avoiding subtype contagion across reusable helper functions and `CompiledLibrary` boundaries).
   - Separate layout constraint policies into `UpperBound` (`Length | .unbounded`) and `Size`
     (`Length | .fit | .fill | Fr`), permitting strictly one-way implicit widening
     (`Length -> UpperBound`, `Length -> Size`; reverse rejected statically in Sema).
   - Provide a closed `clamp(min: Length, val: Length, max: UpperBound) -> Length` signature whose
     `.unbounded` upper bound reduces algebraically to `max(min, val)`.
   - Make `CalcLengths` total across all `Length` slots with explicit `%` bases: parent-axis basis
     for layout geometry slots (resolving to `0px` during intrinsic sizing per CSS Box Alignment,
     never raising a runtime fault) and resolved `border_box` / font-size basis for post-layout
     paint and typography slots (supporting `radius: 50%` natively).
   - Retain `TextStyle` as an opaque interned token handle (supporting node-local attribute
     overrides alongside `text_style: $Token`, rather than per-frame VM `.field` unpacking) so text
     shaping caches retain `O(1)` integer-key hit checks.
3. **Sacred `hir_emit` Correctness Firewall**:
   - Keep syntax error recovery, `HirExpr::Error`, bidirectional `Ty::Error` poison absorption (to
     suppress cascading LSP noise), and `QueryDb` entry-scoped compilation strictly **left of
     `hir_emit`**.
   - Short-circuit `hir_emit` whenever any Sema error exists: every emitted `.fretb` artifact is a
     complete, type-sound program. Neither `fret-loader` nor `fret-data` admits
     poisoned or partial bytecode.
   - Live editors and Playgrounds preserve the last valid `.fretb` mount (preserving scroll, focus,
     and animation phase without unmount flicker) while showing diagnostics during incomplete edits.
   - Streaming GenUI applies syntax-level speculative tail-closing (`speculative_close_prefix`) at
     the host/streaming boundary ahead of the unmodified strict compiler.
4. **Session `CompiledLibrary` Reuse & Heap-Backed Arena Worklists**:
   - Wire persistent `QueryDb` / `CompiledLibrary` session caching into `EmbeddedPackages`, Gallery,
     `fret-cli`, `fret-lsp`, and test fixtures before considering any coarse outer-CLI
     `std::thread::scope` DAG-level parallelism; keep core `fret-compiler` free of internal global
     thread pools (`rayon`) so single-threaded WASM and parallel test runners never oversubscribe.
   - Replace deep call-stack recursion in `hir/lower.rs`, `sema/expr.rs`, and
     `hir_emit/expression.rs` with explicit heap-allocated worklists over flat Arena HIR indices,
     removing `#[cfg_attr(debug_assertions, inline(never))]` crutches and bounding stack depth
     independently of input nesting.
5. **Zero-Alloc `O(1)` Keyed Table Projections with 64-Bit Key-Bucket Masks**:
   - Provide first-class `O(1)` keyed table projections in `DataStore` so both first-party views
     and third-party Mods can join auxiliary data inside `@virtual` rows without `O(N)` `find_key`
     scans or closures. A Mod may import only exported read-only tables on public host paths.
     [ADR-0033](./0033-sensitive-control-redaction-and-physical-mod-isolation.md) defines the
     physical path checks, including revocation after a privacy change.
   - Track invalidation with table-level epochs, viewport pruning, and projection-output early
     cutoff as the baseline; for high-frequency 120 Hz single-key telemetry tables, layer a
     zero-allocation 64-bit bucket mask (`KeyedTableMeta::dirty_buckets: u64` +
     `MountedRowWatch::watched_buckets: u64`, `1/64` false-wake rate, reset via
     `row.watched_buckets = 0` on slot recycle) rather than dynamic per-key observer graphs.
6. **PSO-Cache `.fretb` Binary Strategy (`v0.1 -> v1.0`)**:
   - Anchor long-term package compatibility on canonical `@fret(1)` source, `fret.toml` manifests,
     and Intrinsic symbols rather than freezing cross-version `.fretb` bytecode compatibility prior
     to `v1.0`.
   - Stamp `.fretb` headers with `abi_fingerprint = blake3(intrinsic_schema + vm_isa_version)`.
   - Keep `fret-data` and `fret-loader` strictly zero-dependency on `fret-compiler`: first-party
     UI, WASM builds, and closed platforms load offline-cooked `.fretb` directly; desktop
     third-party `.fretpak` Mods distribute canonical `.fret` source (plus optional fingerprinted
     `.fretb`), allowing desktop hosts with optional `mod-compiler` support to fast-load matching
     fingerprints and transparently recompile + disk-cache on host upgrades.

## Consequences & Trade-offs

- **Gains**: Single-source toolchain maintenance, zero-contagion static length/policy safety,
  5x-10x faster multi-story/library compilation via `CompiledLibrary` reuse, stack-safe deep
  compilation across all targets, strict zero-poison VM security, `O(1)` zero-alloc Mod joins, and
  fearless pre-`v1.0` `.fretb` table simplification without stranding Mod communities.
- **Costs**: Upfront work across `fret-loader::schema`, `fret-compiler` worklist refactors,
  `fret-tooling` session plumbing, and desktop Mod-host cache plumbing (tracked in
  [Plan 96](../plans/96-compiler-schema-worklist-and-pso-abi-hardening.md)).

## Considered Options

- **Explicitly split `Length` into `MetricLength` and `PercentLength` (or implicit tracking of `%` across components)**: Rejected because explicit splitting causes pervasive signature contagion across reusable components, while implicit tracking leaks implementation details across `CompiledLibrary` cache boundaries.
- **Allow poisoned `ErrorNode` / `PoisonValue` bytecode inside `.fretb` for live preview**: Rejected because it reintroduces silent runtime fallbacks, breaks editor redaction and control invariants, splits `fret-loader` into dev/prod dialects, and causes worse mid-typing UX by unmounting and resetting active subtrees.
- **Embed `rayon` inside `fret-compiler`**: Rejected because internal thread pools pollute single-threaded WASM targets and cause `N x M` oversubscription under `cargo nextest` and parallel hosts.
- **Maintain dynamic per-key observer lists inside `DataStore` for virtual rows**: Rejected because per-frame virtual slot recycling would incur heap churn or intrusive-list lifetime complexity; a 64-bit bucket mask achieves near-per-key filtering in 16 bytes with zero allocation.
- **Freeze permanent cross-version `.fretb` binary compatibility before `v1.0`**: Rejected because `@fret(1)` is a fast-compiling non-Turing-complete DSL; treating `.fretb` like a fingerprinted PSO cache preserves offline-cooked zero-compiler shipping for first-party/WASM while freeing pre-`v1.0` internals and enabling source-level `fret check` diagnostics for Mod ecosystems.
