# Plan 71: shadcn/ui v4 Source-Code Parity, Desktop Motion Craft & Studio/Game Full Visual Audit

- **Status**: Completed (Merged to `main`)
- **Goal**: Bring `@fret_ui/app` to source-verified `shadcn/ui` v4 New York (Zinc Light & Dark) visual and motion parity (including all 25 remaining long-tail components and native-desktop micro-interaction feel), complete the full 38-item `@fret_ui/studio` Neutral Graphite visual audit (skipping deferred Plan 64 `NodeGraph`), and complete the full 35-item `@fret_ui/game` + `@fret_ui/hud_recipes` Smoked Obsidian Tactical HUD & Fantasy Parchment RPG alternate art-direction audit — backed by a 3-layer mechanical + RTX 4090 visual coverage net.

---

## Core Aesthetic & Verification Principles (Non-Negotiable)

1. **Authentic Default Aesthetics First — Never Distort Light/Dark for Legacy Contrast Tests**:
   - Default Light and Dark themes in `@fret_ui/app` MUST match authentic `shadcn/ui` v4 New York Zinc aesthetics (clean single-layer `bg-accent` / `surface.elevated` active rows, 3dp/50% soft focus halo, borderless/lightweight popover search headers, crisp Tailwind v4 `shadow-md`/`shadow-lg` recipes).
   - Heavy high-contrast borders, left active bars, zero-blur opaque surfaces, and instant 0ms motion belong strictly in `@high_contrast` / `.high_contrast` (and `reduced_motion`). Any pre-shadcn test asserting heavy contrast chrome on normal Light/Dark themes MUST be updated to test `.high_contrast` while asserting authentic cleanliness on normal Light/Dark.
2. **Source-Code SSOT (Zero Guessing)**:
   - `@fret_ui/app` token, proportion, radius, shadow, and motion updates follow exact `shadcn/ui` v4 (`new-york-v4` / `vega` / `tw-animate-css@1.4.0` / `sonner` / `cmdk`) measurements adapted for Fret's premultiplied linear-light renderer and native desktop ergonomics (zero-alloc `@flip` springs, `DragSpring`, RTL, 2× text scale, `0 Hz / 0 B` steady-state park).
3. **3-Layer Anti-Blind-Spot Verification Net**:
   - **Layer 1 (CI-Locked Static Anatomy & Anti-Regression Oracles)**: Enforce 100% exported component coverage plus structural geometry/style assertions (baseline height parity, concentric radii, zero heavy left-bar/inset-box/double-border artifacts in normal Light/Dark, strict WCAG contrast in `.high_contrast`).
   - **Layer 2 (CI-Locked Deterministic Virtual-Clock Motion Oracles)**: Verify asymmetric enter/exit durations, 0-lag press feedback, mid-flight reversal continuity (C0/C1 without teleport jumps), `reduced_motion` & `.high_contrast` instant snap, and post-settle `0 Hz` / `0 B` steady state.
   - **Layer 3 (RTX 4090 Multi-State Contact Sheets & 5-Frame Motion Filmstrips)**: Render dense component-family Contact Sheets (`Default | Hover | Focus | Pressed/Active | Invalid | Disabled` across Light/Dark/HC + RTL/2×/narrow) and `0/32/64/120/200ms` Motion Filmstrips on RTX 4090; visually inspect every PNG before checking off `[x]` in `docs/{shadcn,studio,game-hud}-visual-checklist.md`.

---

## Execution Waves (3-Way Parallel Disjoint T0 Worktrees)

### Wave 1A (`P71-W1A`) — `@fret_ui/app` shadcn/ui v4 Source Parity, Motion Craft & 25 Long-Tail Components
- **Owned**:
  - `registries/fret-ui-app/**` (+ byte-for-byte mirror `kits/fret-ui-assets/assets/fret-ui-app/**`)
  - `registries/stories/src/app/**` (+ byte-for-byte mirror `kits/fret-ui-assets/assets/stories/src/app/**`)
  - `crates/fret-host/examples/gallery/**`
  - `kits/fret-ui-assets/tests/craft_oracle/{app,app_interaction,app_paint,app_perfection,app_shell,button_geometry,collection_feedback}.rs`
  - `kits/fret-ui-assets/tests/registries/**` (app-scoped tests only)
  - `kits/fret-ui-assets/tests/gpu_goldens/{registries.rs,specimen.fret}`
- **Scope**:
  1. **Themes, Elevation & Motion Foundation (`themes/{light,dark,high_contrast}.fret`, `overlay_motion.fret`)**:
     - Calibrate Zinc Light/Dark tokens (`accent.subtle`, `surface.elevated`, `focus.halo_width: 3dp`, `focus.halo_alpha: 0.50`, independent `focus.ring_color` vs `focus.edge_color`, Tailwind v4 `shadow-xs`/`shadow-sm`/`shadow-md`/`shadow-lg` recipes, full motion token set + complete `high_contrast.fret` 0ms instant overrides).
     - Upgrade `PopupMotionSkin` (enter `150ms cubic_bezier(0.25, 0.1, 0.25, 1.0)` `scale 0.95 -> 1` + opacity + directional 8dp where placement is known; fast exit `100ms cubic_bezier(0.4, 0.0, 1.0, 1.0)` `scale 1 -> 0.95`), `ModalMotionSkin` (`200ms / 120ms`, `scale 0.95 -> 1`), and `Button` hover (`120ms ease_out`) + 0ms `translate-y: 1px` tactile press detent (disabled on popup triggers, toggles, and joined groups).
  2. **P0 Visual Deviations**:
     - `OptionSkin` (`select.fret`): remove 2px left bracket & permanent selected row bg in normal Light/Dark (keep clean single-layer `surface.elevated` active/hover, `radius: 6dp`, `8dp` pad_x, checkmark expresses selection; keep strong border/bar strictly in `.high_contrast`).
     - `CommandPalette` / `CommandOptionSkin` (`command_palette.fret` + `gallery/mod.rs:604`): remove 2px inset border shadow in normal Light/Dark (keep strong border in `.high_contrast`), calibrate modal search header `48dp` / icon `20dp` / option `44dp` / width `512dp` / gap `0dp`, emit `UiValue::Null` when shortcut is absent and guard `if hint != ""`.
     - `Combobox` (`combobox.fret`): replace full shadowed `FieldSkin` inside popover with a dedicated lightweight `ComboboxSearchSkin` (`h >= 32dp`, `shadow: null`, subtle border/bg or hairline search header).
     - `FieldSkin` (`field.fret`): `pad_x: 12dp`, `shadow-xs`, 3dp/50% focus ring (`20%`/`40%` invalid ring), calm hover transition; update legacy contrast tests fighting shadcn Light/Dark.
  3. **Core Control Proportion & Motion Refinements**:
     - `Button` (`Sm: 32dp`, `radius: 8dp`), `Switch` (`32×18.4dp` visual track, `16dp` thumb, `14dp` travel `@transition(prop: .x, duration: 150ms)`), `Checkbox` (`14dp` check), `RadioGroup` (`12dp` gap), `Slider`/`RangeSlider` (white thumb + 4px ring/50), `Tabs`/`SegmentedControl` (`r10 p3` tray, `14/500` trigger, `r7` concentric pill, HC guard on `.Underline`), `Dialog`/`ConfirmDialog` (`512dp`, `r10`, `18/600` title), `Sheet`/`Drawer` (distinguish `Sheet` square single-edge border vs `Drawer` rounded + larger handle), `Popover`/`Tooltip`/`Menu`/`Toast` (`356dp`, `p16`, `r10`, `.Neutral` -> `surface.overlay`).
  4. **All 25 Unchecked Long-Tail App Components (`docs/shadcn-visual-checklist.md`)**:
     - Actions: `IconButton`, `HoldButton`, `ButtonGroup`, `Toggle`, `ToggleGroup`, `ActionBar`, `Toolbar`.
     - Forms: `Form`, `PasswordInput`, `PinInput`/`SecretPinInput`, `FileDropzone`.
     - Choices: `Rating`.
     - Nav: `Breadcrumb`, `Pagination`, `Stepper`, `PageHeader`.
     - Feedback/Display: `Alert`, `Tag`, `Avatar`, `Accordion`/`Collapsible` (`py16`, `500`, remove heavy `AppControl` box, `reveal_duration: 200`, chevron `200ms` rotate), `Progress`/`ProgressBar`/`Meter`/`SparkBar`/`CapacityMeter`/`Spinner` (`150ms` `scale_x`, `1000ms` spin, remove harsh resting track border), `Skeleton` (`r8`, borderless, `1000ms` alternate pulse), `Empty`/`EmptyState`, `Carousel`.
     - Date/Time: `DateField`/`DateSegments`/`TimePicker`/`TimeSegments`.
  5. **CI Verification Net**: Add static anatomy/anti-regression + deterministic virtual-clock motion tests in `craft_oracle/app_perfection.rs` (and extend `specimen_review` for RTX 4090 Contact Sheets & Motion Filmstrips).

### Wave 1B (`P71-W1B`) — `@fret_ui/studio` Neutral Graphite Workbench & 38-Item Visual Audit
- **Owned**:
  - `registries/fret-ui-studio/**` (+ byte-for-byte mirror `kits/fret-ui-assets/assets/fret-ui-studio/**`)
  - `registries/stories/src/studio/**` (+ byte-for-byte mirror `kits/fret-ui-assets/assets/stories/src/studio/**`)
  - `kits/fret-ui-assets/tests/craft_oracle/{studio.rs,studio_narrow_panes.rs}`
- **Scope**:
  - Calibrate `themes/dark.fret` to pure neutral Zed Graphite (`#141416`/`#18181B`/`#1E1E22`/`#27272A`/`#323238`/`#3F3F46` with crisp linear-light-calibrated 1px opaque hairlines — eliminating 5%-alpha invisible borders and blue-purple tint), `themes/light.fret`, and `themes/high_contrast.fret`.
  - Polish all 38 unchecked items in `docs/studio-visual-checklist.md` (**explicitly skipping deferred Plan 64 `NodeGraph`**): remove stray vertical hairline under `WorkbenchInspector` header, align `38%/62%` Inspector split, clean `ScrubNumber` fill bar without stray bottom underline, fix `LogConsole` bottom clipping at compact 860px height, refine `DockTabBar` (including clean pinned-tab affordance matching `dockspace 0.11.1`), `WorkbenchTitlebar`, `SplitPanel`, `StatusBar`, `MenuBar`, `ToolStrip`, `IconButton`/`ToggleButton`, `Breadcrumb`, `StudioScrollArea`, `Vec2/3/4Row`, `ColorField`/`ColorPicker*`, `AssetReferenceField`/`PreviewInspector`, `TreeOutliner`/`WorkbenchOutliner`, `AssetGrid`, `DataTable`, `ReorderableList`, `CommandPalette`, `ContextMenu`, `DopesheetEditor`, `TimelineEditor`/`CurveEditor`, `CanvasEditors`, `FrameHistoryBarChart`/`ProfilerFlameGraph`, `DevTools`, and Studio `Gallery`.

### Wave 1C (`P71-W1C`) — `@fret_ui/game` & `@fret_ui/hud_recipes` Smoked Obsidian Tactical HUD & 35-Item Audit
- **Owned**:
  - `registries/fret-ui-game/**` (+ byte-for-byte mirror `kits/fret-ui-assets/assets/fret-ui-game/**`)
  - `registries/recipes/hud/**` (+ byte-for-byte mirror `kits/fret-ui-assets/assets/recipes/hud/**`)
  - `registries/stories/src/game/**` (+ byte-for-byte mirror `kits/fret-ui-assets/assets/stories/src/game/**`)
  - `kits/fret-ui-assets/tests/craft_oracle/{hud.rs,game_menu.rs}`
  - `kits/fret-ui-assets/tests/gpu_goldens/game_hud.rs`
- **Scope**:
  - Retire saturated cyan-on-navy wireframe defaults (`#0B1420`/`#ADE8D9`) in `registries/fret-ui-game/src/tokens.fret` & `themes.fret` for **Smoked Obsidian Tactical HUD** (translucent smoked obsidian surfaces, bone-white `#F4F4F5` ink with dark halo over bright & dark backdrops, crisp `1px` edge, combat-only semantic hues for Health/Ghost-damage/Shield/Stamina/Threat/Rarity).
  - Polish High Contrast Game theme (solid opaque surfaces, >= 7:1 text, >= 3:1 resting vs hover border separation, zero blur).
  - Ship an exported **Fantasy Parchment RPG** alternate `@theme` preset proving swappable art direction on the exact same headless components.
  - Fix `InventorySlotCard` rarity diamond overlapping `"Relay blade"` (clean edge strip + unobstructed geometric pip; hover border never masked by static `border_gradient`) and fix `StatDiffCard` tight wrap on `"Frost-Guard Rig"`.
  - Polish all 35 unchecked items in `docs/game-hud-visual-checklist.md` across desktop 1080p, 720p handheld, split-screen, bright & dark backdrops, High Contrast, RTL, and `2×` text scale.

---

## Integration, Visual Sign-Off & Gates

1. Sequential zero-conflict merge of `P71-W1A`, `P71-W1B`, `P71-W1C` into `main` + verify 100% byte-for-byte mirror parity (`cargo test --manifest-path kits/Cargo.toml -p fret-ui-assets --test parity`).
2. Render RTX 4090 Contact Sheets (App, Studio, Game — Light/Dark/HC/RTL/Parchment) + 5-Frame Motion Filmstrips (`0/32/64/120/200ms`) + Gallery captures, visually inspect **every PNG** with `read_file`, update `visual_gallery.md`, refresh any verified GPU goldens, and check off `[x]` across `docs/{shadcn,studio,game-hud}-visual-checklist.md` ONLY for visually verified items (keeping deferred `NodeGraph` unchecked).
3. Run adversarial Codex `audit` (`astra + high`), triage and fix all confirmed P0/P1 + high-value P2 findings.
4. Pass full strict CI-parity across all workspaces (`fmt`, `clippy -D warnings`, `rustdoc -D warnings`, root + kits + fuzz tests, RTX 4090 `gpu_goldens`, `wasm32`, `check_boundaries.py`, `check_docs.py`, privacy 0-leak scan), mark Plan 71 `Completed (Merged to main)`, and push `origin/main`.
