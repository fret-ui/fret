# `@fret_ui/app` Visual & Interaction Polish Constitution (`shadcn/ui` Nova)

`@fret_ui/app` targets **`shadcn/ui` v4 Nova** (Radix Base + Neutral palette) as its default desktop/web application aesthetic. When auditing or polishing any App component, compare directly against upstream `shadcn/ui` (`apps/v4/registry/styles/style-nova.css` and `apps/v4/registry/bases/radix/ui/*.tsx`) rather than guessing generic desktop styling.

## 1. Default Density & Sizing (`app_regular` = Nova)

Desktop fine-pointer defaults (`1rem = 16dp`, 1× text scale). Keep `comfortable` for roomier Vega-like spacing (`36dp`/`40dp`) and `app_target($env.pointer_coarse, ...)` (`>= 44dp`) for coarse touch targets; never hardcode fixed `dp` heights that clip at 2× text scale.

| Surface / Control | Nova Default (`app_regular`) | Horizontal Padding / Spacing | Notes |
|---|---|---|---|
| **Button (`Md` / `Sm` / `Lg` / `Xs`)** | `32dp` / `28dp` / `36dp` / `24dp` | `pad_x: 10dp` (`Md`/`Lg`), `10dp` (`Sm`), `8dp` (`Xs`), `gap: 6dp` | Do not add `+ 2dp` to `Sm`; avoid bloated `16dp`/`24dp` horizontal padding. |
| **Input / SelectTrigger / ComboboxTrigger** | `32dp` (`Sm: 28dp`) | `pad_x: 10dp` (`pr-2 pl-2.5` on Select) | `radius: 10dp` (`rounded-lg`); Dark fill `input/30`, border `input`. |
| **TabsList / TabsTrigger** | List `32dp` (`tray_pad: 3dp`), Trigger `26dp` | Trigger `pad_x: 6dp`, `pad_y: 2dp` | Decouple `tab_height` / `segment_height` from `height_sm`. |
| **Menu / Select / Combobox Item** | `28dp` (`menu_row_height`) | `pad_x: 6dp`, `pad_y: 4dp`, `gap: 6dp` | Crisp compact rows inside `p-1` (`4dp`) popups. |
| **Command Input / Command Item** | Input `32dp`, Item `32dp` | Input wrapper `p-1 pb-0`; Item `pad_x: 8dp`, `pad_y: 6dp` | Never inflate modal command rows to `44dp` or header to `48dp`. |
| **Badge** | `20dp` (`h-5`), `font_weight: 500` | `pad_x: 8dp`, `pad_y: 2dp` | Pill radius by default (`rounded-4xl`). |
| **Switch** | Track `32×18.4dp`, Thumb `16dp` | Keep wrapper snug; do not pad to an overly tall box | Coarse pointer still honors `>= 44dp` hit area. |
| **Checkbox / Radio** | `16×16dp` (`radius: 4dp` / full) | Indicator SVG `14dp` | Keep `>= 3:1` resting edge contrast. |
| **Slider** | Track `4dp` (`h-1`), Thumb `12dp` (`size-3`) | Expand pointer hit area around thumb | Hover/focus/active `ring-3 ring-ring/50`. |
| **Table** | Header `40dp` (`h-10`), Body row `~36dp` (`p-2`) | `pad_x: 8dp`, `pad_y: 8dp` | Do not crush Table rows down to `28dp` menu density. |
| **Popover vs Menu Containers** | Popover `pad: 10dp` (`p-2.5`), Menu/Select `pad: 4dp` (`p-1`) | Popover `rounded-lg`, Dialog/Card/Command `rounded-xl` (`14dp`) | Match outer/inner concentric arcs cleanly. |

## 2. Visual Restraint Rules (Anti-Slop Guardrails)

These rules prevent the recurring regressions where mechanical contrast tests distort App components away from `shadcn/ui` Nova:

1. **No mechanical gray `.pressed` slabs or retro `inset` shadows.**
   - **`TabsTrigger` & `SegmentedControl`**: ZERO gray `.pressed` fill, ZERO `inset: true` shadow, ZERO `.active` border. Hover brightens text (`hover:text-foreground`); selected displays the calm elevated pill (`bg-background shadow-sm` in Light; `bg-input/30 border-input` / `#323232` elevated above `#262626` tray in Dark per `T17`); `:focus_visible` shows the 3dp soft halo.
   - **`Button`**: Restrained `1px` downward micro-press feel (`translate_y: 1px` on non-popup buttons) rather than heavy darkened inset chrome. Keep `Destructive` as Nova's soft red tint (`destructive/10` + red ink, hover `/20`) and reserve `DestructiveSolid` for high-emphasis solid red confirms.
   - **`SelectTrigger`, `Accordion`, `Checkbox`, `Toggle`**: No retro `inset` press shadows and no stray `selection_mark` border flash on press.
2. **No stark white `.selected` borders in Dark mode.**
   - Never apply `border_color: $AppTokens.accent.selection_mark` (pure `#fafafa` white in Dark) as a full box border around selected `Button`s, `SidebarMenuButton`s, or `TabsTrigger`s in normal themes. Express selection through soft surface elevation (`bg-secondary`, `bg-sidebar-accent`, `bg-muted`), typography weight (`500`/`600`), subtle shadow, or dedicated check/indicator marks.
   - Reserve hard `selection_mark` / `border.strong` borders strictly for **High Contrast** (`when .high_contrast`), where explicit high-contrast boundaries are mandatory.
3. **Calm elevation hierarchy (`ring-1` + translucent scrim).**
   - Resting `Button`, `Input`, and `SelectTrigger` do not stack heavy drop shadows.
   - `Card`, `Dialog`, `AlertDialog`, and `CommandDialog` use subtle `ring-1` (`foreground/10` hair-stroke) + clean `rounded-xl` geometry rather than thick borders + dark shadows.
   - Modal `scrim` stays light and airy (`#0000001A` = 10% black + `4dp` backdrop blur); automatically step up scrim opacity when `$env.prefers_reduced_transparency` or `$env.prefers_high_contrast` disables blur.
4. **Concentric corner geometry & pure `@item_group` everywhere.**
   - Prefer paint-domain `radius: .concentric` / `.parent_radius` (optionally with per-corner overrides like `radius_start: 4dp`) and logical edge-pair radii (`radius_start`, `radius_end`, `radius_top`, `radius_bottom`) so nested corners automatically compute `max(0, outer_radius - min(border_h + pad_h, border_v + pad_v))` in a `16 B` preorder paint stack without touching Taffy layout (e.g., `Command` `14dp - 4dp = 10dp`, `Tabs` `10dp - 3dp = 7dp`, `Menu` `10dp - 4dp = 6dp`).
   - For joined `ButtonGroup` and `ToggleGroup` strips, attach pure `@item_group` and style structural `.first_item` / `.last_item` corners cleanly across Light, Dark, High Contrast, LTR, RTL, horizontal, and vertical orientations (structural `.first_item`/`.last_item` rules stay exempt from `auto_disabled_gate` so disabled end-items never lose outer rounding), keeping all 4 outer corners continuous and unclipped.
   - Express variant matrices cleanly via CVA `match` and 3-tier `when`/`else when` ladders (relying on automatic `auto_disabled_gate` for `.hover`/`.pressed` and Tier 3.2 `when .disabled && .focus_visible` for focusable `aria-disabled` buttons), and use pure-static `@theme(patch: { ... })` when a sub-surface needs static local token overrides.
5. **Modern `Command` / `CommandDialog` Anatomy.**
   - Outer shell `rounded-xl p-1`, top search input rendered as a soft inset pill (`h: 32dp`, `rounded-lg`, `bg-input/30`, no harsh full-width horizontal rule underneath).
   - Default `show_close_button = false` and **no unrequested keyboard-hint footer** crowding the list.
   - Viewport `max_height = 288dp` (`max-h-72`) so rows are never sliced in half at default heights; items `32dp` tall with leading `16dp` muted icon, group headings (`Navigation`, `Actions` in muted `text-xs font-medium`), `1px` group separators, concentric `rounded-lg` active highlight inside dialogs, and borderless muted right-aligned shortcuts (`⌘K`).

## 3. Mandatory App Polish Visual Verification Set

Before signing off on an `@fret_ui/app` polish pass, visually inspect RTX 4090 PNGs via `read_file` for every changed family (and all 12 core scenes for theme-wide passes):
1. `Button` full `variant × size` matrix + attached `ButtonGroup` (including 4× zoomed corners, focused HC Solid, and first-item selected/invalid)
2. `Input` + `Select` + `Combobox` side by side (Light & Dark)
3. `Tabs` (default pill & underline) + `SegmentedControl` (rest, hover, pressed, selected, focus-visible)
4. `AppSidebar` navigation items (current, hover, focus-visible, collapsed icon rail)
5. `CommandDialog` with grouped icons & borderless shortcuts
6. `DropdownMenu` & `ContextMenu` (nested submenus, check/radio items, destructive item)
7. `Dialog`, `AlertDialog`, `Sheet`, `Drawer` (translucent scrim + scrollable long body)
8. `Card`, `Alert`, `Badge`, `Empty`
9. `Checkbox`, `RadioGroup`, `Switch`, `Slider`
10. `Table` (header 40dp, body ~36dp, selection, hover, resting resize handle)
11. `Calendar` & `DateTimePicker`
12. High Contrast full interactive control sheet (verifying `>= 3:1` non-text & `>= 4.5:1` text contrast everywhere)
