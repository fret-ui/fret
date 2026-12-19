# Plan 45: Component Craft — Overlays, DateTime, Studio Transactions & Narrow Layouts

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Parallel Disjoint Waves (`P45-W1` || `P45-W2` || `P45-W3` || `P45-W4`) -> Adversarial Audit & Visual Verification -> Full CI-Parity Verification
- **Authoritative Specs**: [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [`@fret(1)` Language Spec](../fret-language-spec.md), [AGENTS.md](../../AGENTS.md)

## Goal

Resolve 14 verified component craft defects (`7 P1 + 7 P2`) discovered in the Phase 2 deep component sweep across `@fret_ui/app` overlays, `kits/fret-datetime`, `kits/fret-graph`, `kits/fret-timeline`, `kits/fret-dopesheet`, `crates/fret-inspector`, and `@fret_ui/studio` panels, and ratchet three recurring failure modes into permanent automated oracles (`D-01` overlay reachability, `D-02` read-only mutation guard, `D-03` narrow-content containment).

## Wave Partition

- **`P45-W1` (`@fret_ui/app` Overlays & Popup Geometry — `2 P1 + 2 P2` + `D-01`)**:
  - `A-01` (P1): `Dialog` allocates remaining height to its scrollable body via flex/grid without subtracting a hardcoded `9.5rem` estimate that collapses to `0dp` at 2× font scale on short viewports (`480x280dp`).
  - `A-02` (P1): `Sheet` / `Drawer` move unbounded `description` text into the scrollable body region so long descriptions never crush `body` or push the close button out of the viewport.
  - `A-03` (P2): Floating `Toast` anchors to the surface viewport rather than a non-origin local host container across all 6 placements in LTR and RTL.
  - `A-04` (P2): `Select`, `Combobox`, `TagInput`, and `Autocomplete` clamp non-positive `max_popup_height` / `results_height` to at least one reachable option row (matching `CommandPalette`).
- **`P45-W2` (`kits/fret-datetime` & `TimePicker` — `2 P1 + 2 P2` + `D-02` / `D-03`)**:
  - `B-01` (P1): Read-only `DateTimePicker` / `Calendar` omit mutating `ACTIVATE` from day cells and enforce `Interaction::Edit` at the action receiver while keeping month/year browsing available.
  - `B-02` (P1): Controlled `DatePicker::blur()` cancels active IME preedit before returning early for controlled open state.
  - `B-03` (P2): `Calendar::focus_date()` validates `RangePending` endpoints via `allows_endpoint()` so `active_date()` never drops to `None`.
  - `B-04` (P2): `TimePicker` / `DateTimePicker` numeric segments and AM/PM adapt cleanly inside `180dp` narrow panels at 2× font scale in LTR and RTL.
- **`P45-W3` (Graph, Timeline & Dopesheet Editor Transactions — `3 P1 + 1 P2` + `D-02`)**:
  - `C-01` (P1): `NodeGraph` keyboard port focus and wire creation require current selection membership instead of starting from a deselected `range_head`.
  - `C-02` (P1): `NodeGraph` suppresses auto-repeats of held arrow keys cancelled by `Escape` until `KeyUp` so cancelled nudges cannot re-arm and commit.
  - `C-03` (P1): `Dopesheet::handle_tree_event` cancels active mutating drag previews and restores baseline with zero commits when `READ_ONLY` or `DISABLED` is toggled mid-drag.
  - `C-04` (P2): `Timeline` `Ctrl+C` copies visible selected keys even on locked tracks (without breaking CurveEditor hidden-track isolation or paste's locked-track protection).
- **`P45-W4` (`fret-inspector` ColorPicker Multi-Seat & Studio `LogConsole` — `2 P2` + `D-03`)**:
  - `C-05` (P2): `ColorPicker` plane/rail keyboard edits check `can_interact_for_seat` using the event's actual `seat` so secondary seats are not blocked by a primary-seat sibling focus trap.
  - `C-06` (P2): `LogConsole` message column removes its `6rem` min-width floor when wrapped inside narrow (`180dp`, 2×) panels so `message` and `detail` stay inside the viewport.

## Acceptance Criteria

- All 14/14 verified defects fixed with dedicated regression tests and `D-01`/`D-02`/`D-03` automated oracles.
- All modified `.fret` files under `registries/` mirrored byte-for-byte into `kits/fret-ui-assets/assets/` passing `parity` and canonical `fret fmt`.
- Visual PNG captures for `Dialog` short 2×, `Sheet` long description 2×, `Toast` offset host, `TimePicker` narrow 180dp 2×, and `LogConsole` narrow 180dp 2× inspected via `read_file`.
- Adversarial Codex P0/P1/P2 audit and full CI-parity verification green.
