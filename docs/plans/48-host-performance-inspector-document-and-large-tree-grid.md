# Plan 48: Host Multi-Pane Performance, Inspector Document Protocol & 100k Tree/Grid Scaling

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Tier A (`P48-W1` || `P48-W2`) -> Tier B (`P48-W3` || `P48-W4`) -> Adversarial Audit & Visual Verification -> Full CI-Parity Verification
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Engine Integration](../engine-integration.md), [Component Craft Standards](../component-craft-standards.md), [AGENTS.md](../../AGENTS.md)

## Goal

Eliminate host multi-pane CPU overhead during continuous 3D/editor interaction, introduce high-level Inspector and runtime panel protocols that remove boilerplate and subtle state drift, and scale `TreeView`, `TreeOutliner`, and `fret-grid` smoothly to 10,000–100,000 entities:

1. Wire first-class `SharedReadStore`, per-pane dirty scheduling, idle-pane `DrawList` reuse in `compose_dock`, per-pane wake attribution (`PaneWakeStats`: `wake_count`, `wake_reason`, `rebuilt_slots`) in `fret-devtools`, a `WindowChromeSlots::with_overlay` non-modal full-window hit-swallow runtime guard, a reusable runtime panel prepare/install/retire/claim protocol, and single-source `DockChromeTheme` derivation from Studio tokens.
2. Promote a high-level `InspectorDocument` trait + `InspectorSession::handle_action_with_document` (decoupled read-only projection and unified color-popup commit), fix `GestureEditCoalescer` partial-no-op batch merging and clarify `discard_pending_history` naming, and add in-place mutation helpers on `DataStore` (`update_in_place` / targeted record-field and list-element patching) to avoid unnecessary whole-table `UiValue` reconstruction.
3. Eliminate `5N` sibling traversal in `fret-base` `TreeView` for 100k-row unfiltered tail inserts via on-demand `set_size` and sibling-position evaluation, split `TreeOutliner`'s inline vs virtual row-pool data sources explicitly so large lists cannot silently bypass virtualization, and add suffix-preserving / middle-ellipsis display projection for narrow `OutlinerRow` and `AssetTile` captions.
4. Add lazy controlled selection expressions (`Explicit(keys) | AllExcept(scope, excluded)`) and keyed partial invalidation / segmented streaming data sources in `fret-grid`, guard multi-viewport external textures with device-generation validation, add a 10,000-entity interactive benchmark suite, and document downstream `[profile.dev.package]` debug-speed settings plus targeted pane invalidation in `docs/engine-integration.md`.

## Wave Partition

### Tier A (Disjoint Parallel Waves)

- **`P48-W1` (Host `SharedReadStore`, Per-Pane Dirty Scheduling, `PaneWakeStats`, Overlay Hit Guard & Panel Lifecycle Protocol)**:
  - Integrate `fret-data`'s `SharedReadStore` as a first-class multi-pane host facility in `crates/fret-host` so read-only shared state is published once instead of duplicated into every dock pane's `DataStore`.
  - Upgrade `compose_dock` to track per-pane dirty state and reuse cached per-pane `DrawList` slices for idle panes during high-frequency viewport frames (avoiding redundant `before_frame` work on quiescent siblings).
  - Expose per-pane `PaneWakeStats` (`wake_count`, `wake_reason` identifying the triggering `DataStore` key / input event / redraw request, and `rebuilt_slots`) in `crates/fret-devtools` and headless host test APIs so editors can assert `wakes[pane] == 0` under continuous viewport interaction.
  - Add a runtime/debug guard on `WindowChromeSlots::with_overlay(...)` verifying that non-modal overlay roots do not swallow full-window pointer hit-testing (requiring pass-through root hit semantics when no modal scrim is active).
  - Extract a reusable runtime panel lifecycle protocol (`prepare` / `install` / `retire` / `claim`) for multi-pane Studio hosts and derive `DockChromeTheme` cleanly from Studio theme definitions in `kits/fret-dockspace` to prevent cross-layer theme drift.

- **`P48-W2` (`InspectorDocument` Protocol, `GestureEditCoalescer` Hardening & `DataStore` In-Place Patching)**:
  - Add a high-level `InspectorDocument` trait and `InspectorSession::handle_action_with_document` in `crates/fret-inspector` decoupling read-only document projection from mutation, unifying color-popup preview/commit handling, and reducing custom editor glue.
  - Fix `GestureEditCoalescer` so batches containing partial no-op edits merge cleanly without dropping valid deltas or creating ghost history entries, and clarify `discard_pending_history` naming/contracts with regression tests.
  - Add targeted in-place mutation helpers on `DataStore` in `crates/fret-data` (record-field and list-element updates without cloning unchanged sibling entries) with allocation and dirty-key monotonicity tests.

### Tier B (Disjoint Parallel Waves After Tier A Merges)

- **`P48-W3` (`TreeView` 100k Tail-Insert Fast Path, `TreeOutliner` Virtual/Inline Split & Narrow Suffix-Preserving Truncation)**:
  - Optimize `fret-base` `TreeView` unfiltered tail inserts so appending to 100,000-row trees no longer performs `5N` sibling scans, moving `set_size` and sibling-position computation to on-demand evaluation with deterministic ordering and a11y parity tests.
  - Split `TreeOutliner`'s inline row mode and virtual row-pool data source explicitly in `@fret_ui/studio` (mirrored byte-for-byte into `kits/fret-ui-assets/assets/`) so binding a non-empty list cannot silently disable virtualization.
  - Add suffix-preserving / middle-ellipsis display projection for narrow `OutlinerRow` and `AssetTile` captions (preserving file extensions and trailing item disambiguators such as `A`/`B`/`C` within frozen `@fret(1)` syntax), verified with visual PNG captures.

- **`P48-W4` (`fret-grid` Lazy Selection & Partial Invalidation, Multi-Viewport Texture Guards, 10k Benchmark & Engine Guide)**:
  - Implement lazy controlled selection expressions (`Explicit(keys) | AllExcept(scope, excluded)`) and keyed partial invalidation / segmented streaming data sources in `kits/fret-grid`, keeping `Ctrl+A` + exclusion + filter/sort changes `O(1)` in memory and work.
  - Add device-generation and handle validation for multi-viewport `ExternalTextureDesc` registration in `crates/fret-wgpu` / `crates/fret-render` so stale viewport handles across GPU device rebuilds fail safely instead of binding invalid textures.
  - Add a repeatable 10,000-entity interactive benchmark (`benches/`) exercising tree scrolling, multi-select, live filtering, and single-pane dirty invalidation.
  - Update `docs/engine-integration.md` with recommended downstream `[profile.dev.package]` optimization blocks for fast Debug iteration and targeted pane invalidation patterns replacing broadcast sibling refreshes.

## Acceptance Criteria

- Idle dock panes record `wake_count == 0` and reuse cached `DrawList` output while an adjacent 3D/canvas viewport pane redraws continuously.
- `TreeView` 100k-row unfiltered tail-insert benchmark and unit tests verify linear total construction time without quadratic sibling rescans, and `TreeOutliner` virtual mode cannot be accidentally bypassed by inline props.
- `fret-grid` `AllExcept` selection + keyed partial invalidation passes unit, proptest, and 10k-row stress tests with zero full-dataset clones.
- All `registries/` edits are mirrored byte-for-byte into `kits/fret-ui-assets/assets/`, passing `fret fmt`, `parity`, visual PNG inspection via `read_file`, adversarial Codex P0/P1/P2 audit, and full CI-parity verification (Gates 1–4).
