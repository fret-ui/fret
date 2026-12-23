# Plan 69: Modern Visual Elevation, Multi-Layer `box_shadow`, and Per-Item Toast Tones

- **Status**: Completed (Merged to `main`)
- **Goal**: Elevate `@fret_ui/app` from flat wireframe geometry to modern shadcn/ui New York / Linear / Apple visual craft by unlocking multi-layer `box_shadow` lists in `@fret(1)` (backed directly by the existing `SmallVec<[BoxShadow; 2]>` GPU/CPU renderer), projecting reactive per-item `ToastViewport` tones (`slot_tones`), eliminating flat/harsh control chrome (`OptionSkin`, `CalendarNavSkin`, `DatePicker`, `AppSidebar`), and validating on real RTX 4090 GPU captures across Light, Dark, High-Contrast, and RTL.

---

## Root Causes Diagnosed

1. **Single-shadow compiler bottleneck**: `fret-render` and `fret-wgpu` / `fret-cpu` already render arbitrary multi-layer `BoxShadow` stacks (`SmallVec<[BoxShadow; 2]>`) including `inset: true`, `spread`, and `blur`, while `fret-compiler/src/typecheck/expr/properties.rs` and `fret-data/src/runtime/mount/paint.rs` only accept a single shadow record. As a result, `themes/{light,dark,high_contrast}.fret` carried dead `String` shadow recipes (`overlay_recipe`, `control`, `solid`, `pressed`), Light overlays faded to near-invisible single-layer `#00000024` in premultiplied linear RGBA, and Dark overlays lacked subtle top `inset 0 1` rim highlights.
2. **Flat / harsh component chrome**:
   - `DatePicker` dialog used `OverlaySurfaceSkin` (zero shadow) instead of `ElevatedSurfaceSkin`.
   - `OptionSkin` (`select.fret`) painted a heavy `box_shadow: { inset: true, spread: 2px, color: $AppTokens.border.choice }` solid frame around active `Combobox` / `Select` rows.
   - `CalendarNavSkin` (`calendar.fret`) inherited bordered `AppControl`, boxing `<< < > >>` arrows instead of borderless Ghost icon triggers.
   - `OverlayTitleSkin` defaulted to oversized `size_lg` (16px) and `AppSidebar` `SidebarHint` used `ElevatedSurfaceSkin` instead of inverted `PopupSurfaceSkin(inverted: true)` and lacked an `inset` raised-canvas surface variant.
3. **Unprojected per-item `ToastViewport` tone**: `fret-base` projected per-item `data-tone` only as `OutputUse::Attribute`, which pure-static `.fret` skins cannot read, preventing `ToastCard` inside `ToastViewport` from tinting borders/backgrounds/icons per settled `ToastOutcome` (`Success` / `Error`).

---

## Architecture & Execution Waves

### Wave 1 (`P69-W1`): Multi-Layer `box_shadow`, `ToastViewport` `slot_tones`, and Theme Elevation Calibration
- **Owned files**:
  - `crates/fret-compiler/src/typecheck/expr/properties.rs`, `crates/fret-compiler/src/typecheck/nodes.rs`, `crates/fret-compiler/tests/**`
  - `crates/fret-data/src/runtime/mount/{paint.rs,style/props.rs,motion.rs}`, `crates/fret-data/src/schema/descriptor.rs`, `crates/fret-data/tests/**`
  - `crates/fret-base/src/controls/toasts.rs`, `crates/fret-base/src/runtime/value_outputs.rs`
  - `docs/fret-language-spec.md` (document multi-layer `box_shadow` list syntax & `<= 4` layer cap)
  - `registries/fret-ui-app/src/themes/{light,dark,high_contrast}.fret` (+ byte-for-byte mirrors in `kits/fret-ui-assets/assets/`)
- **Scope**:
  - Extend `box_shadow` to accept either a single shadow record `{ ... }`, `null`, or a bounded list literal/expression `[{ ... }, ...]` (`<= 4` layers, `[]` clears shadows). Preserve full Mod budget enforcement (charge every layer's `blur_radius_dp` and `offscreen_layers`). Motion sampling picks the first layer matching the lane's `inset` polarity.
  - Expose reactive `slot_tones: List<String>?` (`OutputUse::Value`) on `headless::ToastViewport` in physical `item` declaration order. Keep one entry per authored slot, using `"neutral"` for unoccupied slots, so components can read `slot_tones?.[slot_index]` directly even when the viewport is collapsed or fewer items are visible. Update the projection on enqueue, settlement (`ToastOutcome::Success` / `Error`), and dismissal.
  - Replace dead `String` shadow recipes in `AppTokens` (`light.fret`, `dark.fret`, `high_contrast.fret`) with calibrated linear-light-aware multi-layer elevation tokens (`shadow.control_key`, `shadow.control_ambient`, `shadow.popup_key`, `shadow.popup_ambient`, `shadow.modal_key`, `shadow.modal_ambient`, `shadow.rim_top`, `shadow.rim_solid`) that stay zero/transparent in High-Contrast (`#00000000`), and refine soft translucent focus halo + New York density/typography polish.
- **Hard Invariants**: Zero changes to `DrawCmd <= 64`, `NodeKind <= 48`, WGSL shaders (`5` files), or steady-state `0 B` heap allocation.

### Wave 2 (3-Way Parallel Disjoint T0 Worktrees)
- **`P69-W2A` — Overlays, Choices & Dynamic Toast Tones**:
  - **Owned**: `registries/fret-ui-app/src/components/{overlay_motion,popup_chrome,popover,tooltip,menu,select,combobox,command_palette,toast,list_row}.fret` (+ mirrors & targeted tests).
  - **Scope**: Upgrade `ElevatedSurfaceSkin` (`.Popup` / `.Modal`) and `PopupSurfaceSkin` to 2–3 layer shadows (Dark `inset 0 1` rim highlight + crisp key shadow + soft ambient shadow; Light calibrated key + ambient; HC crisp 0-shadow border); remove `inset spread: 2px` solid box from `OptionSkin`; refine `OverlayTitleSkin` (`size_md` / semibold) & `CommandPalette` / `Menu` / `Popover` spacing; wire `ToastViewport`'s `ToastCard` to `slot_tones` so queued/settled `Success` / `Error` / `Warning` / `Info` items render distinct icons, borders, and tints dynamically.
- **`P69-W2B` — DatePicker, Calendar & Form Chrome**:
  - **Owned**: `registries/fret-ui-app/src/components/{date_picker,calendar,button,card,field,tabs,segmented_control}.fret` (+ mirrors & targeted tests).
  - **Scope**: Upgrade `DatePicker` popup to `ElevatedSurfaceSkin`; refactor `CalendarNavSkin` to borderless Ghost triggers with subtle hover tint (keeping HC border intact); give `Card` / `Button` / `Tabs` / `SegmentedControl` tactile 2-layer subtle shadows (`inset` top rim on dark solid buttons + subtle key/ambient lift on raised pills and cards) while preserving WCAG contrast and High-Contrast overrides.
- **`P69-W2C` — `AppSidebar` `inset` Surface Ladder & Flagship SaaS Workbench Verification**:
  - **Owned**: `registries/fret-ui-app/src/components/{app_sidebar,resizable}.fret`, `registries/stories/src/app/app_shell.fret` (+ mirrors & GPU capture tests in `kits/fret-ui-assets/tests/gpu_goldens/`).
  - **Scope**: Add `AppSidebarVariant` (`.Default` / `.Inset`) enabling a raised rounded main-canvas container over a quiet sidebar rail; switch `SidebarHint` to inverted `PopupSurfaceSkin(inverted: true)`; upgrade the `app.app_shell` story into a high-density SaaS Workbench showcase exercising sidebar `inset` canvas, elevated popovers, calendar/date-picker, grouped combobox, and dynamic-tone toasts; capture RTX 4090 Light/Dark/High-Contrast/RTL PNGs for visual inspection.

---

## Verification & Acceptance

1. Unit & compiler tests for multi-layer `box_shadow` (single record, 2–4 layer list, `[]`, `null`, `> 4` rejection, Mod blur/offscreen budget accounting, animation lane sampling).
2. `fret-base` & `fret-test` conformance tests for `ToastViewport` `slot_tones` across enqueue, `ToastOutcome::Success`/`Error` settle, expand/collapse, and dismiss.
3. Mirror parity (`fret-ui-assets --test parity`), full `gpu_goldens` + `fret-test` golden suites on RTX 4090, and visual inspection via `read_file` of Light/Dark/High-Contrast/RTL before/after captures.
4. Adversarial Codex `audit` on Plan 69 diff, triage and fix all confirmed P0/P1 + high-value P2 findings, full CI-parity gate, and push to `origin/main`.
