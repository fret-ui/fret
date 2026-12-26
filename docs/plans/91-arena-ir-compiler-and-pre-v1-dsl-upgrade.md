# Plan 91: Arena-IR Compiler Rewrite and Pre-v0.1.0 `@fret(1)` DSL / `.fretb` Upgrade

- **Status**: Planned (Approved via `arch-design-gate`)
- **Priority**: P0 (Pre-`v0.1.0` Foundation Milestone — precedes Plan 92 App Nova Full-Registry Alignment)
- **Owning ADRs**: [ADR-0028](../adr/0028-arena-ir-compiler-and-query-engine.md), [ADR-0029](../adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md)

## Goal

Unify Fret's compiler internals onto a flat typed Arena HIR + session-owned `QueryDb` + fused
post-LUT linter while executing a single, pre-`v0.1.0` ergonomic upgrade to `@fret(1)` and
`.fretb` so the compiler is rewritten once and all official registries adopt the final `v0.1.0`
language before public release.

## Two-Freeze Architecture Strategy

1. **Freeze A (Waves 0–3 — Pure Compiler Rewrite, Zero Syntax/ABI Drift)**:
   - Replace multi-pass raw-CST walks, per-owner linear binding scans, and process-global
     `CompiledPackageCache` heuristics (`skip_heavy_lints`) with `ItemTree` + Arena `HirModule` +
     `QueryDb` + immutable `CompiledLibrary` + post-LUT fused linter.
   - Prove byte-for-byte identical `.fretb` / `.fretpak` output and matching diagnostics across
     cold, warm, evicted, and incremental edit sessions (`G01`–`G06`).
2. **Freeze B (Waves 4–7 — Pre-`v0.1.0` DSL, Runtime & `.fretb` Cutover)**:
   - Land all ADR-0029 language upgrades (`inout?` / `= state(...)`, `export slot`/`export on`,
     `Props<Control>` + disjoint `...root<...>`, typed headless enums, CVA `match` + `else when` +
     3-tier Layer 3, `&handle.<state>` / same-tree `state_scope`, pure `@item_group` +
     `.concentric` / `.parent_radius`, 50-controller `2 B` `@wire` vs visual `as export part`,
     rendered-host slot typography inheritance + `SlotSurfaceContract` + `.inherit`/`.transparent` +
     safe leaf defaults, and pure-static `@theme(patch:)`).
   - Migrate all official registries, stories, recipes, inline Rust fixtures, CLI, LSP, formatter,
     bindgen, streaming compiler, fuzz corpus, and `kits/fret-editor` tokenizer cleanly via a
     semantics-verified codemod across 7 disjoint slices (`W6A`–`W6G`).
   - Update `docs/fret-language-spec.md`, `docs/fret-pkg-abi-spec.md`, `docs/contracts.md`,
     `docs/architecture.md`, `docs/component-craft-standards.md`, `.agents/skills/fret-authoring/`,
     and `.agents/skills/fret-component-craft/` in the same cutover, then remove any transitional
     decoders so one canonical `v1` pipeline remains.

## Phased Wave Plan

| Wave | Scope | Exit Gate |
| --- | --- | --- |
| **Wave 0** | Lock ADR-0028, ADR-0029, 50-controller canonical wire table, and golden/diagnostic parity baseline harness | Baseline snapshots captured; `check_docs.py` & `check_boundaries.py` green |
| **Wave 1** | `fret-syntax` cursor + `ItemTree` + Arena `HirModule` + `SourceMap` + `QueryDb` core | Arena bounds, zero-`unsafe`, early-cutoff unit suite (`G02`, `G03`, `G06`) |
| **Wave 2** | Typed HIR semantic resolution, taint firewall, `ComponentSummary` DAG, immutable `CompiledLibrary` | Cold == warm == evicted == incremental parity (`G05`) |
| **Wave 3 (Freeze A)** | `Theme × Skin` LUT specialization, fused post-LUT linter (`Unknown` reporting), canonical ROM emitter targeting existing `.fretb` | **Freeze A**: byte-for-byte `.fretb` parity (`G04`) across all 3 workspaces |
| **Wave 4** | New `@fret(1)` grammar/parser/formatter/LSP + `fret-loader` `.fretb` ROM upgrades (`2 B` wire, `u32` `PseudoStateMask`, `.concentric` tag, `@theme(patch:)` tables, strict Mod section isolation) | Loader security & ABI monotonicity tests (`G07`, `G13`, `G14`, `G17`) |
| **Wave 5** | Runtime cutover across `fret-core` (split typography vs lexical theme parent, `.concentric` 16 B paint stack, `HitMode::Auto -> .none` on icons, `u32` pseudo states, `@item_group`), `fret-data` (mount-cursor wire/scope binding, `AttachmentCompatibility` hot reload), and `fret-base` (50-controller wire adoption + T8 visual-collision deletion while preserving same-kind nesting & T9) | All 5 hostile stress traces across source, `.fretb`, and `Survivor Map` hot reload (`G08`–`G12`, `G15`, `G16`) |
| **Wave 6** | Semantics-verified codemod + 7 parallel disjoint slices (`W6A`–`W6G`) migrating App, Studio, Game, HUD, Stories, Icons, inline fixtures, CLI/LSP/bindgen/fuzz/`fret-editor` tokenizer + `sync_registries.py` | Idempotent codemod + byte-for-byte mirror `parity` (`G19`, `G20`) |
| **Wave 7 (Freeze B)** | Remove legacy decoders/paths; update frozen specs, contracts, architecture, and `.agents/skills/{fret-authoring,fret-component-craft}`; run full tri-workspace tests, Clippy, rustdoc, WASM, FFI, Bevy, Site, and RTX 4090 GPU goldens | **Freeze B**: 100% green CI gates + visually verified GPU goldens (`G01`–`G20`) |

## Anti-Goodhart Mechanical Gates (`Enforced`)

- `G01`–`G06`: Single v1 pipeline, zero `SyntaxNode` leaks past lowering, zero-`unsafe` Arena bounds, Freeze A byte-for-byte `.fretb` parity, cold/warm/evicted/incremental equivalence, real early-cutoff non-recomputation assertions.
- `G07`–`G14`: 50-controller wire table parity with `CONTROL_TAGS`, visual-part vs `@wire` isolation, unified same-kind `T8`/`T9` ownership, `aria-disabled` Tier 3.2 focus matrix, same-tree `state_scope` portal rejection, rendered-host slot typography + `Secret<U>` firewall matrix, post-specialization `<= 512` LUT budget, pure-static `@theme(patch:)` deduplication & Mod rejection.
- `G15`–`G20`: `0 B/node` general RAM growth (`NodeTypographySlots == 8 B`), `0 B` steady-state continuous frame allocs, strict loader validation, RTX 4090 visual proof (4 corners, focus halos, HC, RTL, inverted Tooltip contrast), codemod idempotence, and full tooling (`cli`/`lsp`/`fmt`/`bindgen`/`fret-editor`) parity.
