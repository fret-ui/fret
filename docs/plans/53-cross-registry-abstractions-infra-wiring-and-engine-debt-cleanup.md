# Plan 53: Cross-Registry Abstractions, Infrastructure Wiring & Engine Debt Cleanup

- **Priority**: P0
- **Status**: Completed (Merged to `main`; `P53-W1`..`P53-W3`, independent Codex adversarial audit, and `P53-Fix-UI`/`P53-Fix-Engine` closure complete)
- **Execution Mode**: Tier A (`P53-W1` || `P53-W3`) -> Tier B (`P53-W2` + Audit Closure), strictly capped at `<= 2` concurrent Cargo builds
- **Authoritative Specs**: [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Language Spec](../fret-language-spec.md)

## Motivation

Following the visual craft audits of Plans 51–52 and a full-repository static sweep across all 158 registry `.fret` files and 2,167 Rust files, three systemic classes of missing abstractions and bypassed infrastructure were identified:

1. **Registry infrastructure under-wiring & boilerplate drift**:
   - **High-contrast parameter plumbing**: 59 call sites in `@fret_ui/app` manually pass `high_contrast: $env.prefers_high_contrast` across 11 skin signatures even though `$AppTokens.contrast.high` and ambient `$env.prefers_high_contrast` already exist.
   - **Hardcoded motion durations**: 95 literal `duration: 80ms / 120ms / 0ms` rules across 48 `.fret` files repeat identical hover/press transitions instead of consuming semantic motion tokens and a shared interactive surface motion skin.
   - **Overlay scrim & raw trigger duplication**: 10 repeated `scrim_color`/`scrim_blur` blocks and 23 raw `row`/`col`/`frame` click handlers re-implement trigger/backdrop boilerplate.
   - **Unwired `[i18n]` defaults**: `@fret_ui/app` (63 files) has only 5 `t(...)` calls and `@fret_ui/studio` (46 files) has only 4 `t(...)` calls; built-in strings across `Dialog`, `ConfirmDialog`, `Form`, `SearchInput`, `Toast`, `Combobox`, `CommandPalette`, `Calendar`, `FileDropzone`, and Studio panels remain hardcoded English.
2. **Studio vs App duplication & missing virtualization**:
   - Only 1 of 46 `@fret_ui/studio` files imports `@fret_ui/app`, leaving 5 overlapping interactive controls (`ContextMenu`/`Menu`/`Submenu`, `DataTable`, `CommandPalette`, `Breadcrumb`) duplicated across ~3,200 LOC with behavioral drift (Studio `Breadcrumb` bypasses `headless::Button`; Studio `CommandPalette` hardcodes 5 result slots; Studio `DataTable`, `AssetGrid`, `AssetPickerPopover`, `Devtools`, `WorkbenchOutliner`, and `TimelineEditor` iterate full collections inline inside `scroll_view`).
3. **Engine & workspace technical debt**:
   - Pre-release internal `legacy_*` compatibility paths remain in `crates/fret-compiler/src/library_api.rs`, `crates/fret-compiler/src/semver_check.rs`, and `crates/fret-data/src/store/types.rs` (`SecretPayload::Text::legacy_view`).
   - 12 external Cargo dependencies (`wgpu`, `serde`, `dockspace`, `skrifa`, `bytemuck`, `png`, `pollster`, `tempfile`, etc.) drift across sub-manifests instead of inheriting from `[workspace.dependencies]`.
   - 6 `impl Drop` implementations in `crates/fret-host` synchronously call `worker.join()`, and 8 `.lock().ok()` sites in clipboard/files/popout silently degrade on poison instead of explicit recovery.

## Wave Plan

### `P53-W1`: Token/Motion/High-Contrast/Scrim Unification & Full `[i18n]` Wiring (`@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`)
- Eliminate redundant `high_contrast: Bool` skin plumbing across `@fret_ui/app` and `@fret_ui/hud_recipes` by reading `$AppTokens.contrast.high` / `$env.prefers_high_contrast` directly inside canonical skins.
- Introduce semantic `motion` tokens in `AppTokens` and a reusable `InteractiveSurfaceMotionSkin` replacing hardcoded `80ms`/`120ms`/`0ms` transition boilerplate across App components; normalize remaining hardcoded Game/HUD `font_size` expressions onto typography tokens.
- Extract a shared `ModalScrim` / overlay backdrop helper so `Dialog`, `ConfirmDialog`, `CommandPalette`, and `edge_overlays` share one single scrim/blur policy.
- Wire remaining built-in UI copy across `@fret_ui/app` and `@fret_ui/studio` into Fluent `.ftl` `[i18n]` catalogs (`en`, `fr`, `de`) while preserving optional host string overrides, validated with zero `unused_i18n_key` warnings via `fret l10n`.
- Mirror all edited `.fret`/`.ftl` files byte-for-byte into `kits/fret-ui-assets/assets/` and pass `parity` + `official_l10n`.

### `P53-W2`: Studio/App Component Convergence & Studio Virtualization (`@fret_ui/studio`)
- Eliminate structural drift across the 5 duplicated App/Studio controls:
  - Wire Studio `Breadcrumb` onto `headless::Button` (matching App semantics and keyboard navigation).
  - Replace Studio `CommandPalette`'s hardcoded 5-slot loop with true virtualized/bounded list projection matching App's `CommandPalette`.
  - Unify shared `Menu`/`ContextMenu`/`Submenu` item/row primitives and Studio `DataTable` row virtualization so Studio stops lagging behind App's `virtual_list` capabilities.
- Wire virtualization (`virtual_list` / `VirtualAssetGrid` / `tree_view`) or explicit `@bounded` contracts onto high-cardinality Studio containers (`DataTable`, `AssetPickerPopover`, `Devtools` element/store lists, `WorkbenchOutliner`, `LogConsole`) with large-dataset stress regressions.
- Add mechanical ratchets in `kits/fret-ui-assets/tests/craft_oracle/` and compiler/registry tests preventing un-virtualized unbounded lists, bypassed `headless::Button` triggers, and raw hardcoded English built-ins from creeping back.

### `P53-W3`: Engine Pre-Release Debt Cleanup, Workspace Dependency Convergence & Host `Drop`/Lock Hygiene (`crates/`, `kits/`)
- Audit and delete dead pre-release `legacy_*` compatibility paths in `fret-compiler` (`library_api.rs`, `semver_check.rs`) and `fret-data` (`SecretPayload::Text::legacy_view`) where no active v1 contract requires them.
- Consolidate the 12 drifting external Cargo dependencies (`wgpu`, `serde`, `dockspace`, `skrifa`, `bytemuck`, `png`, `pollster`, `tempfile`, etc.) into `[workspace.dependencies]` across root and `kits/` manifests where workspace inheritance applies cleanly, and audit empty `locale-*` features in `fret-datetime`/`fret-fluent`.
- Harden `fret-host` worker teardown (`clipboard`, `files`, `automation/transport`, `hot_reload`) with bounded/non-blocking cancellation and explicit `PoisonError` recovery instead of silent `.lock().ok()` permanent disablement.
- Lock regressions with `tools/check_boundaries.py` and targeted unit tests.

## Acceptance Gates
- `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `kits/Cargo.toml` + `fuzz/Cargo.toml` parity gates green.
- `parity` (byte-for-byte asset mirror), `official_l10n` (zero `unused_i18n_key`), `craft_oracle`, and real-GPU `gpu_goldens` green with visual inspection of any changed PNGs.
- `python3 tools/check_boundaries.py` and `python3 tools/check_docs.py` green.
- Independent fresh-context Codex adversarial audit with all confirmed P0/P1 and high-value P2 findings closed.
