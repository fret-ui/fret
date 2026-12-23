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
[Plan 52 (Game HUD Combat Craft)](./plans/52-game-hud-combat-craft-hotbar-inventory-and-handheld-ratchets.md)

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

- [ ] **Default Obsidian Tactical tokens (`registries/fret-ui-game/src/tokens.fret` & `themes.fret`)** — Retire saturated dark-blue/cyan wireframe chrome in favor of smoked obsidian + crisp bone-white + linear-light-calibrated `1px` edges and combat-only semantic hues.
- [ ] **High Contrast Game theme** — Solid opaque surfaces, >= 7:1 text, >= 3:1 track/fill/shield/hover separation (no identical resting/hover white borders!), zero blur/drop-shadow noise.
- [ ] **Showcase Alternate Art-Direction Theme(s)** — At least one contrasting theme preset (e.g. Fantasy Parchment RPG) demonstrating total visual transformation with zero controller/template changes.
- [ ] **Safe Area & Handheld Scaling (`HudSafeFrame`)** — Verified at 1080p, 720p Steam Deck/handheld, split-screen, RTL, and `2×` text scale with zero edge clipping.

---

## 1. Core HUD Primitives & Vitals (`@fret_ui/game` + `recipes/hud`)

- [ ] **`HudButton` / `HudLabel` / `HudProgress` / `HudFill`** — Neutral obsidian base, clear resting vs hover vs focus-visible vs pressed delta in Standard and HC, crisp unfilled track contrast, tiny non-zero fill always visible.
- [ ] **`VitalBar` / `ResourceBar`** — Unmistakable Health vs delayed Ghost-damage tail vs Shield overlay (>= 3:1 separation + crisp divider), tabular `HP / Max` counter, low-health danger pulse (respects `reduced_motion`).
- [ ] **`CastBar`** — Crisp fill + leading spell/action icon + right-aligned tabular remaining seconds, clear interrupt/channel states.
- [ ] **`AuraStrip`** — Clean buff/debuff icon tiles with crisp radial/sweep cooldown veil and stacked counter badge (no corner overflow).
- [ ] **`PartyFrame`** — Compact squad member vitals + role/status icon + shield/aura alignment without vertical clutter.
- [ ] **`PerfOverlay`** — Quiet translucent obsidian telemetry strip, tabular FPS / frametime / draw-call counters.

---

## 2. Action Bars, Inventory & Spatial Menus

- [ ] **`Hotbar`** — Crisp square ability/weapon slots, clean cooldown sweep + numeric countdown, unambiguous keybind cap + active/selected frame, zero overlapping badges.
- [ ] **`CrossHotbar`** — Authentic controller D-pad/face-button cross layout, localized trigger copy, zero narrow-width multiline clipping.
- [ ] **`RadialWheel`** — Clean segmented wedge highlight, crisp center readout + icon, smooth stick/pointer deadzone feedback.
- [ ] **`HoldAction`** — Smooth continuous hold-progress fill/ring with crisp ready flash and cancel cue.
- [ ] **`InventoryGrid` / `InventorySlotCard`** — Fix rarity diamond overlapping item title (observed on `"Relay blade"`), keep rarity as clean bottom/left edge strip + unobstructed geometric pip, ensure hover border never masked by static `border_gradient`.
- [ ] **`InventoryTransfer`** — Clear pick/drop/swap cursor ghost, localized announcements, gamepad + pointer parity.
- [ ] **`StatDiffCard`** — Fix tight card wrap (`"Frost-Guard Rig"`), align stat columns and semantic headers cleanly, clear positive/negative delta arrows + colors.
- [ ] **`KeybindCapture`** — Crisp listening state ring, conflict warning banner, clean keycap preview.

---

## 3. Spatial Wayfinding, World Markers & Combat Feedback

- [ ] **`CompassBar`** — Smooth top-edge obsidian strip with crisp cardinal ticks, centered bearing readout, unobstructed waypoint markers.
- [ ] **`MinimapFrame`** — Clean framed radar/map container with subtle obsidian bezel, north indicator, and non-overlapping coordinate/zone caption.
- [ ] **`WorldMarkerPin` / `WorldMarkerPool`** — High-contrast pin silhouette + distance label readable over bright sky, clear offscreen edge chevron, distinct occluded state without breaking bright-backdrop text contrast.
- [ ] **`NameplatePool`** — Crisp entity name + mini health bar centered cleanly even when clamped to narrow container widths (zero center drift).
- [ ] **`DamageNumberPool`** — Crisp high-contrast tabular numbers with subtle outline/halo, clear critical-hit scale/accent differentiation, 240Hz zero-allocation pooling.
- [ ] **`ThreatRing`** — Clean directional damage/aggro arc indicator, subtle fade without obscuring center reticle.
- [ ] **`CombatFeed`** — Compact right-aligned kill/event ticker with crisp icon + killer/target hierarchy and smooth exit.

---

## 4. Narrative, Prompts, Objectives & Full-Screen Shells

- [ ] **`ActionPromptChip` / `PromptLegend`** — Crisp monochrome KBM keycaps & authentic controller button glyphs, localized labels, zero-flicker hot-swap.
- [ ] **`ObjectiveBanner` / `QuestTracker`** — Clean typographic hierarchy, check/active diamond bullets, quiet obsidian scrim with zero box bloat.
- [ ] **`DialogBox` / `TypewriterDialog`** — Clean speaker nameplate, generous line height, clear advance prompt glyph, reduced-transparency safe scrim.
- [ ] **`SubtitleOverlay`** — High-contrast readable subtitles over bright/dark footage, configurable scrim opacity honoring `$env.reduced-transparency`.
- [ ] **`ChatOverlay`** — Quiet translucent feed fading cleanly at rest, crisp channel tags, clean input line when focused.
- [ ] **`ToastQueue`** — Non-intrusive gameplay achievement/loot notifications clearing safe-area margins.
- [ ] **`Scoreboard`** — Tabular aligned K/D/A/ping columns, subtle local-player row highlight, clear faction separation.
- [ ] **`TurnTimeline`** — Clean active-actor highlight, crisp turn-order portraits/chips, clear initiative transitions.
- [ ] **`DeathRecap`** — High-clarity damage breakdown bars, killer/ability hierarchy, clear respawn CTA.
- [ ] **`PauseMenuShell` / `SeatModalHost` / `TransitionCurtain` / `TouchControls`** — Clean obsidian backdrop blur/scrim, clear per-seat (`p1`/`p2`) local modal framing, container-relative `100%` curtain, responsive touch-stick/button chrome.
