# Plan 52: `@fret_ui/game` & `recipes/hud` Combat HUD Craft, Fixed-Height Hotbar, Unified Inventory/Radial & Handheld 2× Ratchets

- **Status**: Planned
- **Priority**: P0
- **Execution Mode**: Tier A (`P52-W1` || `P52-W2`) -> Tier B (`P52-W3` || `P52-W4`) -> Adversarial Audit & Visual Verification -> Full CI-Parity Verification
- **Authoritative Specs**: [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [`@fret(1)` Language Spec](../fret-language-spec.md), [AGENTS.md](../../AGENTS.md)

## Goal

Close every verified P0/P1 combat-HUD layout, state-feedback, and component-ergonomics gap across `@fret_ui/game`, `recipes/hud`, `registries/stories/src/game/`, and `kits/fret-game`:

1. **Fix Immediate Story & Input-Pipeline P0/P1 Bugs**: Wire `PauseMenuShell` `on dismiss => set paused = false` in `pause_menu.fret` and Seat-2 `hud_kit_suite.fret` (verifying Esc/gamepad cancel targets only the initiating seat without leaking input back into combat), upgrade `ChatOverlay` with passive/self-send/pinned-bottom auto-follow plus scroll-up anchor preservation by message ID with an `"N new messages"` indicator (and IME commit / rejection draft retention tests), and unify Hotbar + `PromptLegend` key glyphs onto one per-seat active-device binding source from `kits/fret-game`.
2. **Fixed-Height `Hotbar` & Multi-Charge/Queue/Resource Separation**: Eliminate per-slot height jitter (`61.2 -> 68.2 -> 84.8 dp`) when slots enter cooldown, queueable, or resource-shortage states by reserving fixed track/badge geometry (or overlay layers), separate multi-charge/GCD availability from recharge progress (`blocking_fraction` adapter + dedicated charge badge, recharge rail, explicit `"Queue ready"` / `"Queued"` visuals, and host-supplied resource-shortage short/a11y labels replacing hardcoded `"OOM"`), and add full slot-chrome customization alongside `Hotbar.content` so text, icon-art, and stylized themes share identical semantics and hitboxes.
3. **Calm Combat HUD Composition & Handheld 2× Sightline Safety**: Redesign `tactical_hud` into distinct combat vs debug-overlay layers (hiding `PerfOverlay` behind an explicit debug toggle by default, aligning `PartyFrame` `VitalBar` widths across teammates, compressing `CastBar` to a compact single-line + rail, wiring `AuraStrip` priority + `+N` overflow from `kits/fret-game` so dispellable debuffs stay visible, and enforcing responsive height budgets across `960x540` at `1× / 1.25× / 1.5× / 2×` text scale with `0%` center-reticle occlusion and zero overlap across 4 party members, 20 auras, long objectives, and 2-line subtitles).
4. **End-to-End Multi-Cell `Inventory` Showcase, `RadialWheel` Directional Craft & Parameterized Game Localization**: Connect `kits/fret-game::InventoryGrid` (2×3 items, wall-adjacent rotation, collision highlights, `StatDiffCard` lower-is-better with non-color shape/word signifiers, shared item-appearance slot, single atomic commit & cancel/server-reject rollback) with keyboard/mouse/gamepad parity; upgrade `RadialWheel` default craft with directional sector highlight, pointer line, confirm-threshold tick, disabled-sector reason, and conditional cancel-to-center hint; parameterize all short visible & screen-reader strings (`OOM`, `Disabled`, rarity, duration, hold confirm/cancel, keybind conflict) for EN/ZH/DE/AR RTL; and tighten glyph-body contrast checks on complex backgrounds.

## Wave Partition

### Tier A (Disjoint Parallel Waves)

- **`P52-W1` (Story P0/P1 Fixes: `PauseMenuShell` Dismiss, `ChatOverlay` Auto-Follow/Anchor & Per-Seat Unified Prompts)**:
  - Fix `pause_menu.fret` and Seat-2 `hud_kit_suite.fret` to wire `PauseMenuShell` `on dismiss`, adding multi-seat regression tests verifying Esc/gamepad cancel closes only the initiating seat without leaking input into gameplay.
  - Upgrade `ChatOverlay` in `registries/recipes/hud/src/chat_overlay.fret` (and `hud_kit_suite.fret`) with explicit passive vs active-scroll modes: auto-scroll to newest entry when passive, self-sent, or already at bottom; preserve reading position by stable message ID when scrolled up and surface an `"N new messages"` jump indicator; cover 8+ message visibility, IME preedit non-submission, and failed-send draft retention.
  - Unify Hotbar key hints and `PromptLegend` onto a shared per-seat device/binding projection in `kits/fret-game` so switching between keyboard/mouse and gamepad updates both controls atomically.

- **`P52-W2` (Fixed-Height `Hotbar`, Multi-Charge/GCD Separation & Full Slot-View Customization)**:
  - Refactor `Hotbar` (`registries/recipes/hud/src/hotbar.fret`) and `slot_activation` so slot height remains strictly invariant across `idle`, `cooldown`, `queueable`, `queued`, `oom`/resource-shortage, and `disabled` states (reserving fixed track/badge space or overlay placement) and lock height invariance into `craft_oracle`.
  - Provide a first-party multi-charge/GCD projection helper in `kits/fret-game` separating `ready`/availability from `charges` count and `recharge_progress` (preventing partially charged ready abilities from being blocked by `cooldown > 0`), distinguish `"Queue ready"` vs `"Queued"` visually, and replace hardcoded `"OOM"` / `"Disabled"` strings with host-configurable short + screen-reader labels.
  - Standardize a 3-tier game-UI skinning ladder across `Hotbar` and sibling game slot components (`InventorySlotCard`, `CrossHotbar`): (1) first-class nullable `icon: AssetRef<Image>? = null` data fields with crisp text fallback when absent or loading, (2) `override part` paint/border/typography/motion styling, and (3) an optional full-slot `fill face(item, activation, selected)` wrapping the existing `slot content(item)` inside fixed-height geometry—verified with tests proving default icon, `override part`, `fill content`, and `fill face` keep identical node IDs, fixed hitboxes, focus order, disabled reasons, and seat actions.

### Tier B (Disjoint Parallel Waves After Tier A Merges)

- **`P52-W3` (Calm Combat HUD Layout, `AuraStrip` Priority Overflow & Handheld `960x540` `1×–2×` Sightline Ratchet)**:
  - Re-architect `tactical_hud.fret` and combat defaults: hide `PerfOverlay` behind a debug toggle by default, equalize `PartyFrame` `VitalBar` track widths, offer a compact single-line + rail `CastBar` variant whose completion banner never shifts the hotbar, and bind `AuraStrip` to `fret-game`'s priority/overflow projection (prioritizing dispellable debuffs and collapsing low-priority buffs into `+N`).
  - Enforce explicit vertical/horizontal budgets and graceful degradation across `960x540` Handheld at `1× / 1.25× / 1.5× / 2×` text scale (and `1280x720` Desktop + TV), keeping the center reticle zone unobstructed and eliminating inter-region collisions under stress (4 party members, 20 auras, long objective text, 2-line subtitles).
  - Add automated fullscreen layout + glyph-body contrast (sampling core glyph pixels over mixed light/dark backdrops, avoiding AA fringes) + multi-scale visual golden verification via `read_file`.

- **`P52-W4` (Full Multi-Cell `Inventory` Showcase, Directional `RadialWheel` Craft & Parameterized Game L10n)**:
  - Build a unified multi-cell `Inventory` showcase wiring `kits/fret-game::InventoryGrid` + `InventoryTransfer` + shared item-appearance slot + `StatDiffCard` (adding non-color shape/word signifiers for lower-is-better stats) covering pick-up of 2×3 items, wall rotation, conflict highlights, atomic transfer, cancel focus restoration, and server rejection rollback under mouse + gamepad.
  - Upgrade `RadialWheel` default presentation with active directional sector highlight, pointer line, confirm-threshold tick, disabled-sector reason display, and conditional cancel-to-center hint (plus 8-way / 16-way grouped stress coverage).
  - Add `[i18n]` Fluent `.ftl` catalogs (`en`, `fr`, `de`, plus CJK/AR RTL test fixtures) to `@fret_ui/game` and `@fret_ui/hud_recipes` so built-in UI copy and pluralized screen-reader announcements (`HoldAction`, `KeybindCapture`, `Hotbar`, `InventorySlotCard`, `VitalBar`, `CrossHotbar`) use `t(...)` defaults validated by `fret l10n`, while exposing optional host override props for game-specific terminology (`Mana`/`Ammo`/`Stamina`, custom rarities, narrative lines) and keeping 120 Hz numeric hot paths (damage numbers, live health, frame timers) allocation-free and decoupled from per-frame Fluent evaluation. Verify EN, ZH, long DE, and AR RTL (keeping physical buttons, compass bearings, and world coordinates physically ordered while mirroring text flow).

## Acceptance Criteria

- `PauseMenuShell` Esc/gamepad dismissal closes the dialog to `0` live overlays for the initiating seat only; `ChatOverlay` displays the latest message on send and preserves ID-anchored scroll position with an unread pill when reading history.
- `Hotbar` slot bounding boxes have `0.0 dp` height variance across `idle`, `cooldown`, `queueable`, `queued`, and resource-shortage states, and multi-charge + GCD transitions match `fret-game::hotbar` readiness across every tick boundary.
- Fullscreen `960x540` Handheld tests at `1×`, `1.25×`, `1.5×`, and `2×` text scale (with 4 party members, 20 auras, and 2-line subtitles) pass with zero region overlaps, zero clipped focus rings, and `0%` reticle-zone occlusion.
- All `registries/` additions and edits are mirrored byte-for-byte into `kits/fret-ui-assets/assets/`, passing canonical `fret fmt`, `parity`, `gpu_goldens`, visual PNG inspection via `read_file`, adversarial Codex P0/P1/P2 audit, and full CI-parity verification (Gates 1–4).
