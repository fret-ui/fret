# Plan 91: Arena-IR Compiler Rewrite and Pre-v0.1.0 `@fret(1)` DSL / `.fretb` Upgrade

- **Status**: **Completed (Freeze B Sealed)**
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

## Phased Wave Plan & Completion Summary

| Wave | Scope | Status & Exit Gate |
| --- | --- | --- |
| **Wave 0** | Lock ADR-0028, ADR-0029, 50-controller canonical wire table, and golden/diagnostic parity baseline harness | **Completed** — ADR-0028/0029 & 50-controller `wire_table.rs` locked; baseline snapshots, `check_docs.py`, and `check_boundaries.py` green |
| **Wave 1** | `fret-syntax` `GreenCursor` + `ItemTree` + Arena `HirModule` + `SourceMap` + `QueryDb` core | **Completed** — Arena bounds, zero-`unsafe`, and item-level early-cutoff unit suite (`G02`, `G03`, `G06`) |
| **Wave 2** | Typed HIR semantic resolution, taint firewall, `ComponentSummary` + `SlotSurfaceContract` DAG, immutable `CompiledLibrary` | **Completed** — Cold == warm == evicted == incremental parity (`G05`) |
| **Wave 3 (Freeze A)** | `Theme × Skin` LUT specialization, fused post-LUT `hir_lint` (`ProofStatus::Unknown` reporting), canonical ROM emitter targeting existing `.fretb` | **Completed (Freeze A)** — byte-for-byte `.fretb` parity (`G04`) across all 3 workspaces |
| **Wave 4** | New `@fret(1)` grammar/parser/formatter/LSP + `fret-loader` `.fretb` ROM upgrades (`0x0F` `ControllerWireTable` `2 B` `WireAttachment`, `0x10` `StateScopeTable`, `0x11` `ThemePatchTable`, `u32` `PseudoStateMask`, `RomCornerRadiusMode`, `OP_LOAD_PSEUDO_STATE` 3-operand watch slots, strict Mod section isolation) | **Completed** — Loader security & `AdmissionLimits::tighten` monotonicity suite (`G07`, `G13`, `G14`, `G17`) |
| **Wave 5** | Runtime cutover across `fret-core` (split `8 B` `NodeTypographySlots` vs lexical `ThemeScopePool`, `16 B` preorder `ConcentricFrame` paint stack, `HitMode::Auto -> .none` on icons/images, `u32` `PseudoState`, pure `@item_group`), `fret-data` (mount-cursor wire/scope binding, `AttachmentCompatibility` hot reload), and `fret-base` (50-controller wire adoption + visual-part collision removal while preserving same-kind nesting & `Display::Contents` trigger delegation) | **Completed** — All 5 hostile stress traces across source, `.fretb`, and `Survivor Map` hot reload (`G08`–`G12`, `G15`, `G16`) |
| **Wave 6** | Semantics-verified codemod + 7 parallel disjoint slices (`W6A`–`W6G`) migrating App, Studio, Game, HUD, Stories, Icons, inline fixtures, CLI/LSP/bindgen/fuzz/`fret-editor` tokenizer + `sync_registries.py` | **Completed** — Idempotent migration + byte-for-byte mirror `parity` (`G19`, `G20`) |
| **Wave 7 (Freeze B)** | Remove legacy compiler/decoder shims; seal frozen specs, contracts, architecture, component craft standards, and `.agents/skills/{fret-authoring,fret-component-craft}` (mirrored byte-for-byte to `kits/fret-cli/skills/`); verify tri-workspace gates and GPU goldens | **Completed (Freeze B Sealed)** — Single canonical `v1` pipeline, verified docs/skills, and all mechanical gates (`G01`–`G20`) satisfied |

## Anti-Goodhart Mechanical Gates (`G01`–`G20` Sealed)

- **`G01`–`G06` (Arena HIR & Query Engine)**: Single canonical `v1` pipeline; zero `SyntaxNode` walks past HIR lowering; zero-`unsafe` contiguous Arena handles (`HirExpr <= 16 B`, `HirStmt <= 8 B`, `HirNode <= 24 B`); Freeze A byte-for-byte `.fretb` parity; cold/warm/evicted/incremental equivalence; verified item-level early-cutoff non-recomputation.
- **`G07`–`G14` (Freeze B Language & Binary Contracts)**: Exhaustive 50-controller `2 B` `WireAttachment` parity with `CONTROL_TAGS`; visual `as export part` vs structural `@wire` isolation; unified same-kind nesting (`T8`) and `Display::Contents` trigger delegation (`T9`); 3-tier Layer 3 cascade with decoupled `auto_disabled_gate` and Tier 3.2 `aria-disabled` focus matrix; same-tree `state_scope` `@portal` rejection (`E310`); rendered-host `8 B` `NodeTypographySlots` + `SlotSurfaceContract` contrast proof + lexical `Secret<U>` firewall matrix; post-specialization `<= 64` variants / `<= 512` LUT entries; pure-static `@theme(patch:)` deduplication (`0x11`) & Mod rejection (`E507`/`E610`).
- **`G15`–`G20` (Budgets, Loader Safety & Tooling)**: `0 B/node` general RAM growth (`NodeTypographySlots == 8 B`, `ConcentricFrame == 16 B` preorder paint stack); `0 B` steady-state continuous frame allocs; Windows default 1 MiB `opt-level = 0` stack budget; strict `fret-loader` section/bitmask/Mod isolation; visual proof across corners, focus halos, HC, RTL, and inverted `Tooltip` contrast; idempotent 7-slice codemod; full CLI/LSP/fmt/bindgen/editor/skills parity.
