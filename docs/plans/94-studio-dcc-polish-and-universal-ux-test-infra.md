# Plan 94 — Universal Automated UX Test Infrastructure & `@fret_ui/studio` DCC Polish Sweep

**Status:** Completed (Merged to `main` — Part 1 4-Pillar Universal UX Test Infrastructure + Part 2 `@fret_ui/studio` DCC Workbench Polish, all 19 Studio legacy defects and `KNOWN_PUMP_ALLOCATION_DEFECTS` cleared, 260/260 `craft_oracle` and 160/160 RTX 4090 GPU goldens green)  
**Specs:** [Component Craft Standards](../component-craft-standards.md), [Studio Visual Checklist](../studio-visual-checklist.md), [Core Contracts](../contracts.md), [ADR-0027](../adr/0027-compound-primitives-over-frozen-v1.md), [ADR-0029](../adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md)

## Goal

Eliminate manual "click around Gallery to find visual/interaction bugs" bottlenecks by building a **4-Pillar Universal Automated UX Test Infrastructure** in `kits/fret-test` and `kits/fret-ui-assets` that automatically sweeps every App, Studio, Game, and Gallery story, and then execute a comprehensive **`@fret_ui/studio` DCC Workbench Craft & Polish Sweep** (benchmarked against Blender, Figma, Linear, and Zed) in the upgraded ADR-0029 `@fret(1)` DSL.

## Part 1 — 4-Pillar Universal Automated UX Test Infrastructure

1. **Pillar 1 — Temporal Mid-Frame Oracle (`TemporalCraftOracle`, sampling `t = 0ms, 16ms, 50ms, settled`)**:
   - Goes beyond `pump_until_settled()` to inspect **non-settled intermediate frames** after opening any overlay (`Popover`, `Combobox`, `Menu`, `Dialog`, `Sheet`, `Drawer`, `AssetPickerPopover`, `ColorPickerPopover`), switching themes, switching tabs, or toggling disclosures.
   - **Zero-Ghost-Bleed Ratchet**: Opaque floating overlay panels covering dense UI must maintain panel opacity `>= 0.99` throughout enter animations (preventing translucent background text bleed).
   - **Atomic Appearance-Snap Ratchet**: Theme switches, route/tab reveals, and system contrast transitions must reach target palette on Frame 0 with zero color/shadow transition interpolation.

2. **Pillar 2 — Global Focus & Visual-Hierarchy Uniqueness Oracle (`SingleFocusOracle`)**:
   - Walks every painted node across active surfaces and layers after every click, open, Tab, and Arrow step:
     - At most **one** node holds keyboard focus;
     - At most **one** node paints a focus-ring outline/inset stroke (`$focus.color`) simultaneously in normal Light/Dark themes (eliminating double-focus-ring clashes between search inputs and active listbox/combobox rows).

3. **Pillar 3 — Real Host Input & Platform-Fallback Simulation Matrix (`HostInputOracle`)**:
   - Exercises real platform degradation paths (`Windows CursorGrabMode::Locked -> NotSupported` fallback to `Warp`, DPI scaling `1.0 / 1.25 / 1.5 / 2.0`, fractional wheels, IME preedit + blur/cancel):
     - Non-edge `DragNumber` / `ScrubNumber` press MUST NEVER warp a visible cursor away from press origin on Frame 0, MUST accumulate smooth monotonic deltas across edge wraps, and MUST restore exact press origin on release/Escape/blur.
   - Sweeps every story containing local modals/popovers at scroll offsets `0% / 50% / 100%` asserting zero painted quads/scrims/blur and zero hit-test or AccessKit leaks outside enclosing scroll clip bounds.

4. **Pillar 4 — Deterministic Interactive Story Chaos/Walk Harness (`InteractiveStorySweep`)**:
   - Seeded, zero-flakiness `fret-test` walker that automatically exercises every button, `SpinButton`/`DragNumber`, `Slider`, `SplitPanel`, `TextInput`, `Switch`, `Checkbox`, `Tab`, `Select`/`Combobox`/`AssetPicker`, and `ScrollView` across all official stories under Light / Dark / High Contrast / RTL / `2×` text scale.
   - Asserts after every transition: `0` evaluation faults, `0` panicked controllers, `0` overlapping sibling interactive controls, `<= 1` active focus ring, WCAG text contrast (`>= 4.5:1` normal / `>= 7:1` HC), `0 B` warmed steady-state frame allocations, and `WakeDemand::Parked` after settle.

## Part 2 — `@fret_ui/studio` Full DCC Workbench Craft & Polish Sweep

Executed directly in the upgraded ADR-0029 `@fret(1)` DSL (post-Plan 91):
- **Visual Hierarchy & Focus Discipline**: Audit every Studio component (`AssetPickerPopover`, `AssetReferenceField`, `ColorPickerPopover`, `ContextMenu`, `InspectorSection`, `PropertyRow`, `ScrubNumber`, `Vec3`, `SplitPanel`, `TreeOutliner`, `AssetGrid`, `LogConsole`, `TimelineEditor`, `NodeGraph`, `DockTabBar`, `ToolStrip`, `StatusBar`) against Blender / Figma / Linear / Zed for single-focus clarity, crisp hairline separation, anti-slop spacing rhythm, and consistent typography.
- **Tactile DCC Scrub & Direct Manipulation**: Refine `ScrubNumber` / `Vec3` / `CurveEditor` / `ColorPicker` drag feel, hover/dragging/pressed feedback, Shift fine-scrub / Ctrl snap precision, and zero-flicker numeric readout stability.
- **Zero-Ghost Overlay Motion**: Standardize Studio overlay enter/exit curves (opaque instant/micro-slide enter, clean exit retirement) and compact popover spacing across all Studio popovers and menus.
- **Gallery `Studio` & `Dual` Dogfooding**: Simplify redundant nested preview triggers in `studio/workspace.fret`, verify all 4 density themes (`Compact`, `Regular`, `Comfortable`, `Touch`) and all color themes (`Dark`, `Light`, `High Contrast`, `Zinc`, `Blue`, `Rose`, `Amber`) visually on RTX 4090 Vulkan.
