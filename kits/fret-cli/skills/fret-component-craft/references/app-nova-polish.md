# `@fret_ui/app` Visual, Wiring & Exemplar Constitution (`shadcn/ui` v4 Nova)

`@fret_ui/app` targets **`shadcn/ui` v4 Nova** (Base UI / Radix anatomy + Neutral palette) as its default desktop/web application aesthetic and serves as the canonical `@fret(1)` best-practice reference codebase.

When auditing or polishing any App component, compare directly against upstream `shadcn/ui`:
- Visual rules: `apps/v4/registry/styles/style-nova.css` (`/* MARK: <Component> */`)
- Theme palette: `apps/v4/registry/themes.ts` (`neutral` light & dark OKLCH tokens)
- Component anatomy & slots: `apps/v4/registry/bases/base/ui/<component>.tsx` (primary — closest to Fret's headless architecture) and `apps/v4/registry/bases/radix/ui/<component>.tsx` (cross-check)

## 1. Default Density, Geometry & Elevation (`app_regular` = Nova)

Desktop fine-pointer defaults (`1rem = 16dp`, 1× text scale, base `--radius: 0.625rem = 10dp`). Keep `comfortable` for roomier Vega-like spacing (`36dp`/`40dp`) and `app_target($env.pointer_coarse, ...)` (`>= 44dp`) for coarse touch targets; never hardcode fixed `dp` heights that clip at 2× text scale.

| Surface / Control | Nova Default (`app_regular`) | Padding / Spacing / Radius | Nova Visual Signature |
|---|---|---|---|
| **Button (`Md` / `Sm` / `Lg` / `Xs` / `Icon*`)** | `32dp` / `28dp` / `36dp` / `24dp`; Icon squares match each tier | `pad_x: 10dp` (`Md`/`Lg`/`Sm`), `8dp` (`Xs`), `gap: 6dp` (`Xs`/`Sm`: `4dp`); `radius: lg` (`10dp`), `Xs`/`Sm`: `md` (`8dp`) | `font_weight: 500`; NO resting drop shadow on Outline; `Destructive` is **soft red tint** (`destructive/10` + red ink, hover `/20`, dark `/20`→`/30`); `DestructiveSolid` for solid red confirms; `Link` variant with hover underline; `1px` downward micro-press on non-popup buttons (`active:not-aria-[haspopup]:translate-y-px`). |
| **ButtonGroup** | Matches member height | `gap: 0dp` joined; `radius: lg` on outer ends via pure `@item_group` | Use `@item_group` (`.first_item`/`.last_item`) — ZERO `-1px` negative-margin + `overflow: .clip` corner-slicing hacks. |
| **Input / InputGroup / SelectTrigger / ComboboxTrigger** | `32dp` (`Sm: 28dp`) | `pad_x: 10dp`, `pad_y: 4dp`; `radius: lg` (`10dp`) | NO resting drop shadow; Light `bg: transparent/input`, Dark `bg: input/30`, border `border.input`; `focus_visible` crisp `border.focus` + `3dp` soft `ring/50`; `aria-invalid` danger border + `3dp` danger halo. |
| **Card (`Default` / `Sm`)** | `--card-spacing`: `16dp` (`Sm: 12dp`) | `pad_y`/`gap`/`pad_x`: `16dp` (`Sm: 12dp`); `radius: xl` (`14dp`) | `ring-1` (`$AppTokens.border.ring` = `foreground/10`) + **zero resting drop shadow**; `CardTitle` `size_lg` (`1rem`) `font_weight: 500` (`Sm`: `size_md`); `CardFooter` flush bottom `bg: $AppTokens.surface.muted_subtle` (`muted/50`) + `border_top` + concentric bottom radius. |
| **Dialog / AlertDialog** | `max_w: 384dp–512dp` clamped to `100vw - 32dp` | `pad: 16dp` (`p-4`), `gap: 16dp` (`gap-4`), `radius: xl` (`14dp`) | `bg: surface.overlay`, `ring-1` (`border.ring`), translucent `scrim` (`#0000001A` + `4dp` blur), `DialogTitle` `size_lg` (`1rem`) `font_weight: 500`, `DialogFooter` flush bottom `bg: surface.muted_subtle` (`muted/50`) + `border_top`; `DialogClose` ghost `icon-sm` top-end; `AlertDialogMedia` `40dp` (`size-10`) `bg-muted rounded-md`. |
| **TabsList / TabsTrigger** | List `32dp` (`tray_pad: 3dp`), Trigger `26dp` (`fit` width — NO forced `72dp` floor!) | Trigger `pad_x: 6dp`, `pad_y: 2dp`, `gap: 6dp`; `radius: .concentric` inside `radius.lg` tray | Hover brightens ink (`text.primary`) without heavy gray hover slabs; active segmented pill uses calm elevated surface (`surface.tab_active` + `shadow-sm`) with `@flip(mode: .redraw)` spring glide; underline mode uses transparent strip + crisp bottom indicator. |
| **Accordion / Collapsible** | Trigger `pad_y: 10dp` (`py-2.5`), Content `pad_bottom: 10dp` (`pb-2.5`) | `radius: lg` (`10dp`), `font_weight: 500`, hairline `not-last` bottom divider | Hover underlines trigger title cleanly; chevron rotates smoothly; content expands via Tier 3 `Reveal` (`reveal_duration: 200ms`, `0ms` in reduced motion/HC). |
| **Menu / Select / Combobox / Popover** | Menu/Select/Combobox item `28dp` (`pad_x: 6dp`, `pad_y: 4dp`, `gap: 6dp`); Popover `pad: 10dp`, `gap: 10dp` | Menu/Select container `pad: 4dp` (`p-1`), `radius: lg`, item `radius: .concentric` | `bg: surface.overlay`, `ring-1` (`border.ring`) + subtle `shadow-md`; `PopoverTitle` `font_weight: 500`. |
| **Command / CommandDialog** | Input `32dp`, Item `32dp`, Viewport `max_h: 288dp` (`max-h-72`) | Outer `rounded-xl p-1`, Input inset pill `rounded-lg bg-input/30`, Item `pad_x: 8dp`, `pad_y: 6dp` | Default `show_close_button = false`; NO unrequested keyboard-hint footer; concentric `radius: .concentric` active highlight; borderless right-aligned muted shortcuts (`⌘K`). |
| **Badge** | `20dp` (`h-5`), `font_weight: 500`, `size_xs` | `pad_x: 8dp`, `pad_y: 2dp`, `gap: 4dp`, **pill radius by default** (`rounded-4xl`) | Variants: `Default`/`Solid` (`primary`), `Secondary` (`secondary`), `Destructive` (soft red tint), `Outline` (`border` + transparent), `Ghost`; plus semantic status tones when explicitly requested. |
| **Alert** | Compact card banner | `pad_x: 10dp` (`px-2.5`), `pad_y: 8dp` (`py-2`), `gap: 2dp`, `radius: lg` | Calm `bg: surface.raised` (`bg-card`) + `1px` border; `Destructive` uses `bg-card` + red ink (preserving calm Nova neutrality rather than loud pastel blocks, with semantic tint opt-in if needed); `AlertTitle` `font_weight: 500`. |
| **Switch** | Track `32×18.4dp` (`Sm: 24×14dp`), Thumb `16dp` (`Sm: 12dp`) | Snug wrapper (coarse pointer honors `>= 44dp` hit area) | NO resting track shadow; crisp spring glide on thumb (`x` + subtle press `scale_x`). |
| **Checkbox / Radio** | `16×16dp` (`radius: 4dp` / full circle) | Indicator SVG `14dp` / centered `8dp` solid dot | NO resting drop shadow; `>= 3:1` resting edge contrast (`border.choice`); smooth `100ms–120ms` indicator pop-in. |
| **Slider** | Track `4dp` (`h-1`), Thumb `12dp` (`size-3`) | Expand pointer `hit_slop` around track & thumb (`>= 44dp` coarse) | Crisp `1px` `border-ring` white thumb; `ring-3 ring-ring/50` on hover, focus-visible, and active drag; NO heavy resting drop shadow. |
| **Table** | Header `40dp` (`h-10`), Body row `~36dp` (`p-2`) | `pad_x: 8dp`, `pad_y: 8dp` | Hairline row borders (`not-last:border-b`), subtle `muted/50` hover/selected row tint, resting discoverable column resize handle (`T18`). |

## 2. Visual Restraint Rules (Anti-Slop Guardrails)

1. **No mechanical gray `.pressed` slabs, retro `inset` shadows, or legacy New York drop-shadow bloat.**
   - **`TabsTrigger` & `SegmentedControl`**: ZERO gray `.pressed` fill, ZERO `inset: true` shadow, ZERO `.active` border. Hover brightens text (`text.primary`); selected displays the calm elevated pill (`#FFFFFF` + `shadow-sm` in Light; `#323232` elevated above `#262626` tray in Dark per `T17`); `:focus_visible` shows the `3dp` soft halo.
   - **`Button`**: Restrained `1px` downward micro-press (`translate_y: 1px` on non-popup buttons) rather than heavy darkened inset chrome. Keep `Destructive` as Nova's soft red tint and reserve `DestructiveSolid` for high-emphasis solid red confirms.
   - **`Card`, `Input`, `SelectTrigger`, `Checkbox`, `Switch`, `Slider`, `Accordion`, `Toggle`**: No resting New York `shadow-xs` / stacked drop shadows, no retro `inset` press shadows, and no stray `selection_mark` border flash on press.
2. **No stark white `.selected` borders in Dark mode.**
   - Never apply `border_color: $AppTokens.accent.selection_mark` as a full box border around selected `Button`s, `SidebarMenuButton`s, or `TabsTrigger`s in normal themes. Express selection through soft surface elevation (`surface.elevated`, `surface.tab_active`), typography weight (`500`), subtle shadow, or dedicated check/indicator marks.
   - Reserve hard `selection_mark` / `border.strong` borders strictly for **High Contrast** (`when .high_contrast`), where `>= 3:1` non-text and `>= 7:1` text contrast are mandatory.
3. **Calm `ring-1` elevation hierarchy & translucent scrim.**
   - `Card`, `Dialog`, `AlertDialog`, `CommandDialog`, `Popover`, `DropdownMenu`, `ContextMenu`, `Select`, `Combobox`, and `HoverCard` use `$AppTokens.border.ring` (`ring-foreground/10`) + crisp `rounded-lg`/`rounded-xl` geometry rather than thick dark borders.
   - Modal `scrim` stays light and airy (`#0000001A` = 10% black + `4dp` backdrop blur); automatically step up scrim opacity and drop blur when `$env.prefers_reduced_transparency` or `$env.prefers_high_contrast` is active.
4. **Paint-domain `.concentric` radii & pure `@item_group` everywhere.**
   - Use paint-domain `radius: .concentric` / `.parent_radius` (and logical edge-pair radii `radius_start`/`radius_end`/`radius_top`/`radius_bottom`) instead of manual `radius - pad` subtraction.
   - For joined `ButtonGroup`, `ToggleGroup`, and segmented `PinInput` strips, attach pure `@item_group` and style structural `.first_item` / `.last_item` corners cleanly across Light, Dark, High Contrast, LTR, RTL, horizontal, and vertical orientations (structural `.first_item`/`.last_item` rules stay exempt from `auto_disabled_gate`).
   - If `@item_group`, `.concentric`, `&handle.<state>`, `@state_scope`, or `Reveal` exposes a compiler or runtime bug, **escalate and fix the engine/compiler** rather than falling back to `-1px` hacks.
5. **Exemplar `@fret(1)` Wiring Hygiene.**
   - Every compound Root with optional controlled state (`default_*`) MUST use zero-slot `inout?` (`<=>?`), NEVER `inout x: T = state(...)` (`T1`).
   - Forward every headless event (`export on { ... }`, `T2`) and default-bearing slot (`export slot` / `fill => slot`, `T3`).
   - Partition outer/inner scroll-shell props cleanly via `...root<Layout - pad, ...>` (`T20`) so borders and focus halos are never clipped at fractional DPI.
   - Keep `chrome.fret` (`FocusSkin`, `CloseButtonSkin`, `AppTextSkin`, `AppControl`) cleanly separated from `button.fret`, and keep each component module focused and copy-paste readable.

## 3. Single-Component Subagent Verification Protocol

Every single-component polish pass MUST complete all 4 checks before sign-off:

1. **Static & Lint Gate**:
   - `fret fmt --check <file>`
   - `fret check registries/fret-ui-app --deny-warnings`
2. **Real-GPU Visual Matrix (via `fret preview --backend gpu` or `gpu_goldens`)**:
   - Capture PNGs across **Light**, **Dark**, **High Contrast**, **RTL**, **2× text scale**, and key interactive states (**rest**, **hover**, **pressed**, **focus-visible**, **open/checked/selected**, **invalid**, **disabled**).
   - Visually inspect EVERY captured PNG with `read_file` (including zoomed corner/divider crops where relevant) and verify zero clipping, zero overlap, zero dual focus rings, zero washed-out borders, and authentic Nova proportions.
3. **Behavioral, Wiring & Motion Proof**:
   - Exercise controlled (`<=>`), uncontrolled (`default_*`), keyboard nav, focus return, dismissal, `PointerLease::claim_pressed`, single-turn Frame-1 live redraw, `0ms` reduced-motion/HC snap, `WakeDemand::Parked`, and `0 B` steady-state frame allocations via `craft_oracle` / `completeness_matrix` / `gpu_goldens`.
4. **Sync & Ledger Closure**:
   - Mirror `registries/` -> `kits/fret-ui-assets/assets/` via `python3 tools/sync_registries.py` and pass `parity`.
   - Record any newly discovered systemic trap as a `hir_lint` or oracle ratchet, and mark the component `[x]` in `docs/shadcn-visual-checklist.md`.

## 4. Theme-Wide 12-Scene GPU Contact Verification Set

For theme-wide or multi-wave sign-offs, inspect real-GPU PNGs via `read_file` across all 12 core scenes:
1. `Button` full `variant × size` matrix + attached `ButtonGroup` (including 4× zoomed corners, focused HC Solid, and first-item selected/invalid)
2. `Input` + `InputGroup` + `Select` + `Combobox` side by side (Light & Dark)
3. `Tabs` (default pill & underline) + `SegmentedControl` (rest, hover, pressed, selected, focus-visible)
4. `AppSidebar` navigation items (current, hover, focus-visible, collapsed icon rail)
5. `CommandDialog` with grouped icons & borderless shortcuts
6. `DropdownMenu` & `ContextMenu` (nested submenus, check/radio items, destructive item)
7. `Dialog`, `AlertDialog`, `Sheet`, `Drawer` (translucent scrim + `bg-muted/50` footer + scrollable long body)
8. `Card`, `Alert`, `Badge`, `Empty`
9. `Checkbox`, `RadioGroup`, `Switch`, `Slider`
10. `Table` (header 40dp, body ~36dp, selection, hover, resting resize handle)
11. `Calendar` & `DateTimePicker`
12. High Contrast full interactive control sheet (`>= 3:1` non-text & `>= 7:1` primary text contrast everywhere)
