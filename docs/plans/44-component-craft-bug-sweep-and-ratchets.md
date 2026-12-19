# Plan 44: Component Craft Zero-Bug Sweep & Systemic Ratchets

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Tier A (`P44-W1` || `P44-W2`) -> Tier B (`P44-W3` || `P44-W4`) -> Adversarial Audit & Visual Verification -> Full CI-Parity Verification
- **Authoritative Specs**: [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [`@fret(1)` Language Spec](../fret-language-spec.md), [AGENTS.md](../../AGENTS.md)

## Goal

Resolve all 16 verified remaining defects (`6 P1 + 10 P2`) discovered in the repository-wide component craft sweep across `@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, `registries/recipes/hud`, `fret-base`, `fret-inspector`, and studio/game kits, and lock systemic traps into compiler lints, contrast matrices, and visual PNG checks.

## Wave Partition

### Tier A (`P44-W1` || `P44-W2` — Disjoint)
- **`P44-W1` (Headless Controls, Gamepad Reorder, InputCapture, RangeSlider & MenuBar)**:
  - `RangeSlider` Push collision validates `Interaction::Edit` on every displaced neighbor thumb (blocking/clamping against `READ_ONLY`/`DISABLED` thumbs).
  - `TreeView`, `Grid`, and `Table` shoulder-button (`L1`/`R1`) reorder and Grid `GamepadSouth` selection accept real host `InputEvent::GamepadButton` preserving `seat`/`pressed`/`repeat` without double-firing.
  - `KeybindCapture` serializes distinct numeric codes for `PointerButton::Other(code)` (e.g. `Mouse(Other(4))` vs `Mouse(Other(5))`) instead of collapsing them.
  - `MenuBar` cancels bare-Alt candidates on pointer press/drag or focus changes on the same surface & seat.
  - `Table` row toggle/group expand suppress key repeats (`repeat=true`), and `PageDown`/`PageUp` fall back toward the nearest enabled row/cell when the page boundary is disabled.
- **`P44-W2` (Studio Outliner, AssetPicker Multi-Seat & Timeline CurveEditor)**:
  - `OutlinerRow` keys outer identity on raw `RowKey` and inner rename session on `label` (eliminating heterogeneous `10u64` vs `"10"` and separator collisions), plus adds a `fret check` DSL lint ratchet for stateful loops keyed by interpolated `RowKey` strings.
  - `CurveEditor` `I`/`Insert`/`Ctrl+D` filter out hidden Event tracks consistently with cut/delete/navigation.
  - `AssetPicker::request` and `dispatch_semantic` validate interaction permissions against the action's actual `seat` rather than hardcoded `PRIMARY`.

### Tier B (`P44-W3` || `P44-W4` — Disjoint)
- **`P44-W3` (`@fret_ui/app` DataTable Sortable & Dark Selection Checkmark Contrast)**:
  - `DataTable` separates sort indicator display (`aria_sort` & chevron) from interactive click/keyboard triggers when `sortable=false` (static and dynamic).
  - Dark theme `Select`, `Combobox` (`ChoiceRow`), and `Menu` selection checkmarks achieve `>= 3:1` non-text contrast across selected, active, and pressed states, locked into contrast matrix tests and visually verified PNGs.
- **`P44-W4` (`@fret_ui/game` & HUD Recipes — `HoldAction`, `VitalBar`, `CompassBar`, `KillFeed`)**:
  - `HoldAction` decouples progress source from prompt/confirmation visibility and accessible labeling so external `progress` + `reduced_motion` never drops the second-confirmation prompt.
  - `VitalBar` provides high-contrast visual separation between current health and damage ghost across default, segmented, critical, RTL, and `hud_high_contrast` themes, verified visually via PNGs.
  - `CompassBar` declarative mark positioning matches `project_compass` available-width math (no narrow-width `200dp` clipping) and hides empty/offscreen pooled slots from AccessKit (`aria_hidden`, restored on detach/rebind).
  - `KillFeed` projects the newest visible window when capacity exceeds the 6 HUD `CombatFeed` slots while preserving chronological order inside the window.

## Acceptance Criteria

- All 16/16 verified component craft defects resolved with dedicated regression tests and systemic DSL/contrast ratchets.
- All modified files under `registries/` mirrored byte-for-byte into `kits/fret-ui-assets/assets/` passing `fret-ui-assets --test parity` and canonical `fret fmt` formatting.
- Visual PNG captures for dark choice checkmarks (`Select`/`Menu`), `VitalBar` high-contrast/default, and `CompassBar` narrow width inspected via `read_file`.
- Adversarial Codex P0/P1/P2 audit and full CI-parity verification green.

## Completion Summary

- **Merged Waves**: `P44-W1` (`bef6734dcc`), `P44-W2` (`2fe870c61f`), `P44-W4` (`7fa44a13cb`), `P44-W3` (`277d01b721`), adversarial audit fix wave `p44-fix` (`190dedbe41`, covering authored `aria_hidden` rebind restoration, `MenuRadio` & `Rating` dark selection-mark contrast, and `TypeAlias` unwrapping in `duplicate_or_shadowed_key`), and `HoldAction` `!ready` confirmation flash scoping (`8cf5108ea0`).
- **Verification**: Root fast nextest `5,708/5,708`, `editor` `126/126`, `gallery` `37/37`, all 10 real-GPU `fret-wgpu` suites, `kits` workspace nextest `2,234/2,234` (including `parity` `25/25`), `fret-ui-assets` `gpu_goldens` `62/62`, `fuzz` corpus `32/32`, Clippy `-D warnings` & `cargo fmt --check` across all 3 workspaces, `rustdoc -D warnings`, `wasm32-unknown-unknown` checks, pure `opt-level = 0` 1 MiB stack gate (`editor` `1/1` + `deep_blueprint` `4/4`), `check_boundaries.py` (`86/86`), and `check_docs.py`.
