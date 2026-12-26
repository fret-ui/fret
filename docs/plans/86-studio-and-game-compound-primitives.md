# Plan 86 — Cross-Registry Compound Primitives (`@fret_ui/studio` S1–S2 & `@fret_ui/game` G1–G2)

**Status:** Completed (Merged to `main`)  
**Specs:** [ADR-0027](../adr/0027-compound-primitives-over-frozen-v1.md), [Compound Primitives Tracker](../compound-primitives-roadmap.md), [Component Craft Standards](../component-craft-standards.md), [Studio Visual Checklist](../studio-visual-checklist.md), [Game & HUD Visual Checklist](../game-hud-visual-checklist.md)

## Goal

Roll out composable `@fret(1)` compound primitives across `@fret_ui/studio` (DCC workbench controls and popovers) and `@fret_ui/game` (120 Hz combat and tactical HUD primitives) over the frozen `v1.0-final` language and ABI, inheriting dynamic virtualization (Plan 79), `popLayout` exit reflow and tactile motion (Plan 80), Sortable DnD (Plan 81), two-key chords (Plan 83), and wide-gamut OKLCH/P3/APCA color (Plan 85).

## Shipped Waves

1. **Wave G1 (`@fret_ui/game` Combat & Inventory — `ce8781adc4`)**:
   - Compound primitives across `CombatVitals*`, `CastBar*`, `AuraStrip*`, `InventoryGrid*`/`ItemSlot*`, and `PartyFrame*`, plus retained 120 Hz `AuraTimerMount` numeric bindings (`0 B` steady-state, zero extra layout, `WakeDemand::Parked`).
2. **Wave G2 (`@fret_ui/game` Tactical HUD & Seat-Local Modal Isolation — `88ec9eb27e`)**:
   - Compound primitives across `PauseMenuShell*`, `ObjectiveBanner*`, `Scoreboard*`, `DeathRecap*`, `StatDiffCard*`, `TurnTimeline*`, `PromptLegend*`, and `WorldMarkerPin*` with seat-local modal isolation, plus `game.compound-g2` story and GPU/craft oracles.
3. **Wave S1 (`@fret_ui/studio` 39 Base Workbench Primitives — `d171fbe86e`)**:
   - 39 compound primitives across `DockTabBar*`, `TreeOutliner*`, `PropertyRow*`, `InspectorSection*`, `MenuBar*`, `ContextMenu*`, and `ToolStrip*`, plus `studio.compound-s1` story, craft oracles (`border_start_text_clearance`, `resize_handle_discoverability`, `dock_tab_reflow`), 16/16 Codex audit fixes, and 5 RTX 4090 visual proofs.
4. **Wave S2 (`@fret_ui/studio` 46 Popover & Workbench Primitives + OKLCH/P3/APCA Color Seam — `d5703ed0bd`)**:
   - 46 compound primitives across `ColorPickerPopover*`, `AssetPickerPopover*`, `AssetGrid*`, `AssetTile*`, `CommandPalette*`, `LogConsole*`, `StatusBar*`, and `WorkbenchTitlebar*`, wired to `fret-inspector`'s OKLCH / Display P3 / APCA / HDR color seam (`0 B` continuous plane/hue/alpha/EV drag and `0 B` / `0.0 px` drift virtual row recycling), `studio.compound-s2` story, 21/21 Codex audit fixes, and 5 RTX 4090 visual proofs.

## Verification

- All four waves cleared fresh-context Codex adversarial audits, RTX 4090 Vulkan visual inspection (`read_file`), byte-for-byte registry mirror sync (`tools/sync_registries.py --check`), `fret-compiler` registry suites, `fret-host --example gallery` (52/52), `fret-ui-assets` parity & completeness matrices, dual Clippy `-D warnings`, `tools/check_boundaries.py`, and `tools/check_docs.py`.
