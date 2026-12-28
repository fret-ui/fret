# ADR-0028: Arena-IR Compiler, Fused Post-LUT Linter, and Demand-Driven Query Engine

- **Status**: Accepted (refined by [ADR-0032](./0032-intrinsic-schema-emit-firewall-and-pso-cache-abi.md))
- **Date**: 2026-12-26

## Context & Decision Drivers

- `crates/fret-compiler` evolved by layering multi-pass raw-CST walks across `typecheck`,
  `structure`, `lints/*`, `emit/dag`, and `emit/rom` alongside tactical process-global
  `CompiledPackageCache` fingerprint heuristics and `skip_heavy_lints` bypasses.
- Repeated CST traversals, per-owner linear scans over all bindings during ROM emission, heuristic
  guard/partition cutoffs (`MAX_CLAUSES`, `MAX_PARTITIONS`, `MAX_FLOW_DEPTH`) that could silently
  treat unproved states as clean, and coarse invalidation fingerprints slowed multi-registry builds
  and made adding new language semantics error-prone.
- Release builds remain strictly zero-parser and zero-VM ([ADR-0003](./0003-fret-source-model.md)),
  and `fret-syntax` must preserve lossless trivia for `fret fmt` and `fret-lsp`.

## Decision Outcome

Re-architect `crates/fret-compiler` into a single unidirectional, arena-backed, demand-driven
compiler pipeline while keeping `fret-syntax`'s lossless green CST exclusively at the frontend
boundary:

1. **Lossless CST -> Flat Typed Arena HIR (`naga`-style handles)**:
   - `fret-syntax` remains lossless and trivia-preserving for formatting, diagnostics, and LSP, and
     exposes a zero-per-node-allocation structural cursor.
   - A dedicated lowering phase converts CST modules once into an immutable `ItemTree` (item
     headers + signatures + separate body handles) and a flat typed `HirModule` backed by
     contiguous `Arena<T>` slabs and typed `Handle<T>` / `Slice<T>` indices, plus a separate
     `SourceMap`.
   - Semantic resolution, taint analysis, component summaries, post-LUT linting, and canonical ROM
     emission consume typed HIR exclusively and never walk `SyntaxNode` directly.
2. **Session-Owned `QueryDb` with Early Cutoff & Immutable `CompiledLibrary` (`rust-analyzer`/`typst`/`rustc`-style)**:
   - Replace process-global `CompiledPackageCache` fingerprint guessing and `skip_heavy_lints` with
     an explicit session-owned `QueryDb` that records exact read edges during query execution.
   - Structural item-level early cutoff ensures trivia edits or private body edits that preserve an
     item's interface hash do not recompute downstream package semantics, lints, or ROM outputs.
   - Compiled packages produce immutable `CompiledLibrary` artifacts carrying public API metadata,
     component DAG summaries (`ComponentSummary`), verified diagnostics, and canonical `.fretb`
     payloads consumed identically by `fret build`, `fret check`, `fret-lsp`, streaming compilation,
     and test fixtures.
3. **Fused Post-LUT Semantic Linter with Explicit `Unknown` Reporting (`oxc`-style)**:
   - Run contrast, layout, motion, and craft lints **after** constant folding, token alias
     resolution, and `Theme × Skin` LUT specialization over the shared HIR + semantic index.
   - Exempt algebraic identity literals (`0`, `0px`, `0dp`, `0ms`, `0deg`, `100%`, `1fr`,
     `.transparent`) from magic-literal noise so source code never needs synthetic constants such
     as `const motion_instant: Duration = 0ms`.
   - Whenever static proof cannot exhaustively bound a dynamic backdrop or budget-capped space,
     emit an explicit `Unknown` classification (handing off to strict profiles or runtime preview
     oracles) rather than silently treating unproved states as passing.
4. **Two-Freeze Rollout Discipline**:
   - **Freeze A**: Complete the Arena HIR, `QueryDb`, `CompiledLibrary`, and fused linter emitting
     byte-for-byte identical existing `.fretb` artifacts and matching existing diagnostics across
     cold, warm, evicted, and incremental sessions.
   - **Freeze B**: Layer the pre-`v0.1.0` `@fret(1)` DSL and `.fretb` upgrades
     ([ADR-0029](./0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md)) cleanly on top of
     the verified new compiler pipeline, then delete legacy compiler paths so one v1 pipeline
     remains.

## Consequences & Trade-offs

- **Gains**: Deterministic incremental compilation without brittle manual fingerprint lists,
  single-source semantic/lint/ROM lowering with zero redundant CST walks, honest static proof
  boundaries, and clean extensibility for `fret-lsp` and `fret-tooling`.
- **Costs**: Upfront refactoring investment across `crates/fret-compiler` and its internal test
  harnesses, plus strict discipline to pass Freeze A parity before enabling Freeze B syntax/ABI
  changes.

## Considered Options

- **Keep patching `CompiledPackageCache` and raw-CST passes**: Rejected because every new lint or
  language feature compounds invalidation bugs, forces ad-hoc cache keys, and duplicates AST/CST
  analysis across five modules.
- **Embed a heavyweight generic incremental database crate (`salsa`)**: Rejected to preserve full
  control over memory ceilings, zero-`unsafe` auditability, deterministic eviction, and minimal
  dependency footprint across native and `wasm32` builds.
