# Plan 51: `@fret_ui/app` Modern Visual Craft, Geometry Ergonomics, Cohesive Densities & Composable Recipes

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Tier A (`P51-W1` || `P51-W2`) -> Tier B (`P51-W3` || `P51-W4`) -> Adversarial Audit & Visual Verification -> Full CI-Parity Verification
- **Authoritative Specs**: [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [`@fret(1)` Language Spec](../fret-language-spec.md), [AGENTS.md](../../AGENTS.md)

## Goal

Elevate `@fret_ui/app` to a calm, legible "Modern" desktop application design system with clear visual hierarchy, predictable layout ergonomics, cohesive multi-tier densities, and reusable page-composition recipes—while keeping App, Studio, and Game cleanly specialized and preserving every headless interaction, keyboard, IME, RTL, and contrast contract:

1. **Control Geometry & Layout Ergonomics**: Fix recurring layout friction by adding first-class `block` full-width layout propagation on `Button` (covering both `PressButton` and `HoldButton` without width shift across disabled/loading states), trailing track alignment with wrapping logical-direction labels on `Switch`, explicit `FieldMessageMode` (`Auto | Reserve | ReplaceHint`) on `Field`/`Input`/`NumberField`/`Select`/`Combobox` unifying native validation, explicit errors, slots, and async server errors, plus `equal_width` equal-column segments on `SegmentedControl`.
2. **Visual State Hierarchy & Explicit High-Contrast Semantics**: Calm down static selection on `SegmentedControl` and `Tabs` (raised card + hairline border + accent text instead of heavy solid-black double-bordered pills that visually compete with primary actions and keyboard focus), upgrade `Slider` to an `18dp` circular pill thumb with an optional value/formatter slot, give `ProgressBar` a dedicated `8dp` track without mutating `Meter`/`SparkBar`, and replace fragile color-equality heuristics (`border.strong == text.primary`) with an explicit high-contrast semantic token and distinct `border.input` vs decorative `border.default` roles.
3. **Cohesive `AppTokens` & 3-Tier `AppDensityTokens` Scale**: Adopt the calibrated Modern palettes (mist-white + indigo default `light`, layered deep-slate + lavender `dark`, and warm paper + pine-green `pine_light` showcase/stress-test theme) and wire complete `Compact` (`22/26/30/34/38/28 dp`), `Regular` default (`24/30/36/40/44/32 dp`), and `Comfortable` (`28/34/40/44/48/40 dp`) density metrics across heights, padding, rows, menus, and icon containers while scaling cleanly with text zoom and coarse pointers.
4. **Composable App Patterns & Task-Focused Showcase Recipes**: Ship reusable `@fret_ui/app` composition building blocks (`PageHeader`, `SettingsRow`, `ActionBar`, `FieldGroup`, `ListRow`) and pair the exhaustive `Gallery` coverage screen with focused flagship workflow examples (Export Preview, Preferences, and List-Detail) verified across 100%/125%/150%/200% zoom, LTR/RTL, keyboard-only navigation, CJK wrapping, and GPU visual goldens.

## Wave Partition

### Tier A (Disjoint Parallel Waves)

- **`P51-W1` (Control Geometry Probe & Ergonomics: `Button`, `Switch`, `Field`, `SegmentedControl`, `Slider`, `ProgressBar`)**:
  - Add first-class `block: Bool = false` width propagation to `Button` (applied cleanly to both outer surface and interactive trigger across `PressButton` and `HoldButton`), with layout + click-edge + disabled/loading width-stability tests.
  - Upgrade `Switch` rows to flexible wrapping label columns (`w: 1fr`, `overflow_wrap: .anywhere`, logical direction) so sibling settings switches align along the trailing edge while supporting inline content-width toolbar usage.
  - Replace `Field`'s unconditional `1.375rem` blank error chasm with a typed `FieldMessageMode` (`Auto | Reserve | ReplaceHint`) propagated through `Input`, `NumberField`, `Select`, and `Combobox`, merging built-in validation, explicit error strings, error slots, and deferred server errors into one effective message state while preserving `labelled_by`, `described_by`, `aria_errormessage`, and non-duplicating live regions.
  - Add `equal_width: Bool = false` to `SegmentedControl`, upgrade `Slider` to an `18dp` circular thumb with a non-overlapping value slot, and give `ProgressBar` an explicit `8dp` track height isolated from `Meter`/`SparkBar`.
  - Lock exact trigger widths, sibling switch track alignment, and field rhythm gaps into headless `FretTester` layout probes.

- **`P51-W2` (`AppTokens` Semantic Split, Explicit High-Contrast Flag & Full 3-Tier `AppDensityTokens`)**:
  - Separate decorative dividers (`border.subtle` / `border.default`) from required editable input boundaries (`border.input` / `border.strong`) in `AppTokens`, and add an explicit high-contrast semantic flag/token so component skins never infer high contrast from `$AppTokens.border.strong == $AppTokens.text.primary`.
  - Define cohesive 3-tier `AppDensityTokens` (`app_compact`, default `app_regular`, `app_comfortable`) scaling `height`, `height_xs..xl`, `row_height`, padding, segmented tray metrics, and menu row heights together while honoring local `size` overrides and text-zoom expansion.
  - Calm down `SegmentedControl` and `Tabs` static checked styling (raised surface + fine border + accent text, uniform `600` weight to prevent width jitter, crisp distinct focus ring, explicit high-contrast branch).

### Tier B (Disjoint Parallel Waves After Tier A Merges)

- **`P51-W3` (Modern Palettes `light` / `dark` / `pine_light`, Contrast Verification & Golden Refresh)**:
  - Roll out the calibrated Modern `light` (mist-white `#F6F7FA` canvas, `#FFFFFF` raised surface, `#5146D6` indigo accent) and `dark` (`#12141B` canvas, `#1C1F29` raised surface, `#B3AEFF` lavender accent with `#15132E` on-accent ink) palettes across `@fret_ui/app`, plus `pine_light` (`#F4F4EE` / `#FFFEFA` / `#11604F`) as a first-party alternate brand theme proving zero-branch skinning.
  - Keep every contrast and craft invariant green without lowering thresholds: palette normal/strong border checks, text-selection contrast against both canvas and text, progress/slider track border contrast, solid-button selected/pressed/focus readability, and 180dp 2x RTL 8-segment keyboard/layout stress cases.
  - Visually inspect rendered CPU/GPU PNGs across light, dark, pine, high-contrast, narrow, and 2x RTL via `read_file`, and deliberately update affected visual goldens.

- **`P51-W4` (Composable App Patterns & Task-Focused Flagship Workflows)**:
  - Ship reusable `@fret_ui/app` composition components (`PageHeader`, `SettingsRow`, `ActionBar`, `FieldGroup`, `ListRow`) with clean slots for icons, labels, helper copy, units, status, and trailing controls.
  - Keep `Gallery` as the exhaustive component-state coverage harness while adding task-focused flagship examples (Export Preview, Preferences with immediate rollback & multi-window sync, and virtualized List-Detail) demonstrating zero-boilerplate App authoring.
  - Add end-to-end keyboard-first + pointer regression suites across 100%/125%/150%/200% zoom, CJK/German long-label wrapping, RTL, IME preedit non-submission, and async error/retry recovery.

## Acceptance Criteria

- Headless geometry probes assert full-width `Button(block: true)` trigger rectangles (including left/right edges, `HoldButton`, loading, and disabled), uniform trailing `Switch` track alignment, and predictable `FieldMessageMode` (`Auto | Reserve | ReplaceHint`) spacing.
- All palette, selection, track, focus-ring, 180dp 2x RTL 8-segment, and high-contrast automated tests pass without relaxing any contrast threshold.
- Switching between `light`, `dark`, `pine_light`, `high_contrast`, and `compact`/`regular`/`comfortable` densities preserves identical component trees, values, focus order, and interaction outcomes with zero behavior forks.
- All `registries/` additions and edits are mirrored byte-for-byte into `kits/fret-ui-assets/assets/`, passing canonical `fret fmt`, `parity`, `gpu_goldens`, visual PNG inspection via `read_file`, adversarial Codex P0/P1/P2 audit, and full CI-parity verification (Gates 1–4).
