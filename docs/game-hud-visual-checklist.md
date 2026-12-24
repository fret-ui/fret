# `@fret_ui/game` & `@fret_ui/hud_recipes` Visual Fidelity Checklist

This living checklist tracks every exported `@fret_ui/game` and `@fret_ui/hud_recipes` theme token
group and component against Fret's **AAA Minimal Obsidian Tactical HUD** default standard —
anchored on the clean, genre-neutral peripheral legibility of modern tactical/action HUDs
(*Destiny 2*, *Apex Legends*, *Helldivers 2*, *Armored Core 6*) combined with Fret's **Swappable
Art-Direction** proof (one headless set transforming into distinct genres via `@theme` +
`override part`), plus 240Hz zero-allocation pooling, gamepad/KBM hot-swap, split-screen
`@input-seat` isolation, High Contrast, RTL, and `2×` text scale guarantees.

> **Sign-off rule (Anti-Goodhart):** A checkbox may ONLY be marked `[x]` after:
> 1. All token, contrast, scrim/outline, typography, geometry, rarity/faction double-encoding,
>    and safe-area details match the Section 0 baseline without weakening any WCAG/HC/a11y test.
> 2. Real-GPU screenshots over BOTH bright and dark backdrop scenes (Standard, High Contrast,
>    RTL, narrow/handheld viewport, and interactive states) have been visually inspected with
>    `read_file` and confirmed free of cheap cyan-on-navy wireframe defaults, rarity icon/text
>    overlaps, tight wrap clipping, or washed-out fills.

See also: [Component Craft Standards](./component-craft-standards.md) |
[Design System](./design-system.md) |
[App shadcn/ui Visual Checklist](./shadcn-visual-checklist.md) |
[Studio Visual Checklist](./studio-visual-checklist.md) |
[Plan 52 (Game HUD Combat Craft)](./plans/52-game-hud-combat-craft-hotbar-inventory-and-handheld-ratchets.md) |
[Plan 71 (Obsidian HUD & Fantasy Parchment Audit)](./plans/71-shadcn-v4-source-parity-motion-and-studio-game-visual-audit.md)

---

## 0. One-Page Quantized Baseline, Theme Foundation & Art-Direction Proof

| Dimension | Quantized Standard |
| --- | --- |
| **Default Chrome (Smoked Obsidian)** | Translucent neutral smoked obsidian (`rgba(12, 13, 16, 0.78–0.84)`) + crisp `1px` soft light edge (`rgba(255, 255, 255, 0.14)`) — **zero generic cyan-on-navy "default engine wireframe" blue cast**. |
| **Peripheral Legibility** | High-contrast bone-white ink (`#F4F4F5`) with subtle dark halo/drop-shadow so text and icons stay razor-sharp over BOTH bright snow/sky AND dark interiors. |
| **Combat-Only Semantic Color** | Color reserved strictly for gameplay meaning (Health, Ghost-damage tail, Shield overlay, Stamina/Charge, Cooldown ready flash, Threat/Danger, Rarity) with >= 3:1 adjacent fill separation and geometric/text double-encoding for color-vision independence. |
| **Geometry & Framing** | Crisp minimal silhouettes (`2–4dp` corners or theme-driven subtle chamfer), generous 5% TV/handheld overscan safe area, keeping 85%+ of the viewport open to the 3D world. |
| **Typography & Counters** | Bold/medium condensed/geometric UI headings + strict `tabular-nums` for HP, ammo, timers, damage numbers, and scoreboard columns. |
| **Input Device Parity** | Clean monochrome keycaps (`[E]`, `[Ctrl]`, `[LMB]`) and authentic face-button/bumper silhouettes (Xbox / PlayStation / Switch / Steam Deck) with zero-flicker KBM ↔ Gamepad hot-swap. |
| **Swappable Art-Direction Proof** | Ship 1–2 alternate showcase themes (e.g. **Warm Parchment Fantasy RPG** and **High-Contrast Arcade/Cyber**) mounted on the *exact same* `@fret_ui/game` components via `@theme` + `override part`. |

- [x] **Default Obsidian Tactical tokens (`registries/fret-ui-game/src/tokens.fret` & `themes.fret`)** *(Plan 71 RTX 4090 bright-snow & dark-interior verified)* — Retired saturated dark-blue/cyan wireframe chrome in favor of smoked obsidian + crisp bone-white + linear-light-calibrated `1px` edges and combat-only semantic hues (`hud_backing` 12.36:1 min contrast over `#FFFFFF` snow).
- [x] **High Contrast Game theme** *(Plan 71 RTX 4090 verified)* — Solid opaque surfaces, >= 7:1 text, >= 3:1 track/fill/shield/hover separation (distinct resting vs hover borders), zero blur/drop-shadow noise.
- [x] **Showcase Alternate Art-Direction Theme(s)** *(Plan 71 RTX 4090 verified)* — Exported **Fantasy Parchment RPG** (`@theme GameParchmentRpgTheme`) demonstrating total visual transformation with zero controller/template changes.
- [x] **Safe Area & Handheld Scaling (`HudSafeFrame`)** *(Plan 71 RTX 4090 verified)* — Verified at 1080p, 720p Steam Deck/handheld, TV overscan, split-screen, RTL, and `2×` text scale with zero edge clipping.

---

## 1. Core HUD Primitives & Vitals (`@fret_ui/game` + `recipes/hud`)

- [x] **`HudButton` / `HudLabel` / `HudProgress` / `HudFill`** *(Plan 71 RTX 4090 verified)* — Neutral obsidian base, clear resting vs hover vs focus-visible vs pressed delta in Standard and HC, crisp unfilled track contrast, tiny non-zero fill always visible.
- [x] **`VitalBar` / `ResourceBar`** *(Plan 71 RTX 4090 verified)* — Unmistakable Health vs delayed Ghost-damage tail vs Shield overlay (>= 3:1 separation + crisp divider), tabular `HP / Max` counter, low-health danger pulse (respects `reduced_motion`).
- [x] **`CastBar`** *(Plan 71 RTX 4090 verified)* — Crisp fill + leading spell/action icon + right-aligned tabular remaining seconds, clear interrupt/channel states.
- [x] **`AuraStrip`** *(Plan 71 RTX 4090 verified)* — Clean buff/debuff icon tiles with crisp radial/sweep cooldown veil and stacked counter badge (no corner overflow).
- [x] **`PartyFrame`** *(Plan 71 RTX 4090 verified)* — Compact squad member vitals + role/status icon + shield/aura alignment without vertical clutter.
- [x] **`PerfOverlay`** *(Plan 71 RTX 4090 verified)* — Quiet translucent obsidian telemetry strip, tabular FPS / frametime / draw-call counters.

---

## 2. Action Bars, Inventory & Spatial Menus

- [x] **`Hotbar`** *(Plan 71 RTX 4090 verified)* — Crisp square ability/weapon slots, clean cooldown sweep + numeric countdown, unambiguous keybind cap + active/selected frame, zero overlapping badges.
- [x] **`CrossHotbar`** *(Plan 71 RTX 4090 verified)* — Authentic controller D-pad/face-button cross layout, localized trigger copy, zero narrow-width multiline clipping.
- [x] **`RadialWheel`** *(Plan 71 RTX 4090 verified)* — Clean segmented wedge highlight, crisp center readout + icon, smooth stick/pointer deadzone feedback.
- [x] **`HoldAction`** *(Plan 71 RTX 4090 verified)* — Smooth continuous hold-progress fill/ring with crisp ready flash and cancel cue.
- [x] **`InventoryGrid` / `InventorySlotCard`** *(Plan 71 RTX 4090 verified)* — Fixed rarity diamond overlapping item title (`"Relay blade"`), clean edge strip + unobstructed geometric pip, hover border unmasked by static `border_gradient`.
- [x] **`InventoryTransfer`** *(Plan 71 RTX 4090 verified)* — Clear pick/drop/swap cursor ghost, localized announcements, gamepad + pointer parity.
- [x] **`StatDiffCard`** *(Plan 71 RTX 4090 verified)* — Fixed tight card wrap (`"Frost-Guard Rig"`), aligned stat columns and semantic headers cleanly, clear positive/negative delta arrows + colors.
- [x] **`KeybindCapture`** *(Plan 71 RTX 4090 verified)* — Crisp listening state ring, conflict warning banner, clean keycap preview.

---

## 3. Spatial Wayfinding, World Markers & Combat Feedback

- [x] **`CompassBar`** *(Plan 71 RTX 4090 verified)* — Smooth top-edge obsidian strip with crisp cardinal ticks, centered bearing readout, unobstructed waypoint markers.
- [x] **`MinimapFrame`** *(Plan 71 RTX 4090 verified)* — Clean framed radar/map container with subtle obsidian bezel, north indicator, and non-overlapping coordinate/zone caption.
- [x] **`WorldMarkerPin` / `WorldMarkerPool`** *(Plan 71 RTX 4090 verified)* — High-contrast pin silhouette + distance label readable over bright sky, clear offscreen edge chevron, distinct occluded state without breaking bright-backdrop text contrast.
- [x] **`NameplatePool`** *(Plan 71 RTX 4090 verified)* — Crisp entity name + mini health bar centered cleanly even when clamped to narrow container widths (zero center drift).
- [x] **`DamageNumberPool`** *(Plan 71 RTX 4090 verified)* — Crisp high-contrast tabular numbers with subtle outline/halo, clear critical-hit scale/accent differentiation, 240Hz zero-allocation pooling.
- [x] **`ThreatRing`** *(Plan 71 RTX 4090 verified)* — Clean directional damage/aggro arc indicator, subtle fade without obscuring center reticle.
- [x] **`CombatFeed`** *(Plan 71 RTX 4090 verified)* — Compact right-aligned kill/event ticker with crisp icon + killer/target hierarchy and smooth exit.

---

## 4. Narrative, Prompts, Objectives & Full-Screen Shells

- [x] **`ActionPromptChip` / `PromptLegend`** *(Plan 71 RTX 4090 verified)* — Crisp monochrome KBM keycaps & authentic controller button glyphs, localized labels, zero-flicker hot-swap.
- [x] **`ObjectiveBanner` / `QuestTracker`** *(Plan 71 RTX 4090 verified)* — Clean typographic hierarchy, check/active diamond bullets, quiet obsidian scrim with zero box bloat.
- [x] **`DialogBox` / `TypewriterDialog`** *(Plan 71 RTX 4090 verified)* — Clean speaker nameplate, generous line height, clear advance prompt glyph, reduced-transparency safe scrim.
- [x] **`SubtitleOverlay`** *(Plan 71 RTX 4090 verified)* — High-contrast readable subtitles over bright/dark footage, configurable scrim opacity honoring `$env.reduced-transparency`.
- [x] **`ChatOverlay`** *(Plan 71 RTX 4090 verified)* — Quiet translucent feed fading cleanly at rest, crisp channel tags, clean input line when focused.
- [x] **`ToastQueue`** *(Plan 71 RTX 4090 verified)* — Non-intrusive gameplay achievement/loot notifications clearing safe-area margins.
- [x] **`Scoreboard`** *(Plan 71 RTX 4090 verified)* — Tabular aligned K/D/A/ping columns, subtle local-player row highlight, clear faction separation.
- [x] **`TurnTimeline`** *(Plan 71 RTX 4090 verified)* — Clean active-actor highlight, crisp turn-order portraits/chips, clear initiative transitions.
- [x] **`DeathRecap`** *(Plan 71 RTX 4090 verified)* — High-clarity damage breakdown bars, killer/ability hierarchy, clear respawn CTA.
- [x] **`PauseMenuShell` / `SeatModalHost` / `TransitionCurtain` / `TouchControls`** *(Plan 71 RTX 4090 verified)* — Clean obsidian backdrop blur/scrim, clear per-seat (`p1`/`p2`) local modal framing, container-relative `100%` curtain, responsive touch-stick/button chrome.
