# Plan 84 Wave E2: `@fret_ui/app` Remaining 10 Composite Compound Primitive Families

## Status

- **Priority**: P1
- **Status**: Completed (Merged to main)
- **Scope**: Complete the remaining 10 composite component families in `@fret_ui/app` (`app_sidebar`, `field`, `breadcrumb`, `pagination`, `checkbox_group`, `segmented_control`, `alert`, `empty_state`, `stepper`, `avatar`) using pure frozen `@fret(1)` DSL (zero Rust `crates/` edits), byte-for-byte mirrors under `kits/fret-ui-assets/assets/`, a comprehensive story module (`app.compound-wave-e2`), and a standalone RTX 4090 GPU golden test file (`compound_wave_e2.rs`).
- **Authoritative References**: [Compound Primitives Roadmap](../compound-primitives-roadmap.md), [Plan 73 (Spike)](./73-compound-primitives-vertical-spike-select-and-combobox.md), [Component Craft Standards](../component-craft-standards.md), [shadcn/ui Visual Checklist](../shadcn-visual-checklist.md), [Language Spec](../fret-language-spec.md)

---

## Exported Symbols Added per Component File

All 10 files are already transitively re-exported via `registries/fret-ui-app/src/core.fret` and `registries/fret-ui-app/src/index.fret`. Every existing config facade, prop signature, and `as export part` Mod ABI surface is preserved 100% intact.

| # | Component File | New / Promoted Exported Symbols | E207 Disambiguation, Part Scoping & Compatibility Notes |
| --- | --- | --- | --- |
| 1 | `app_sidebar.fret` | `SidebarCollapsible` (enum), `SidebarProvider`, `Sidebar`, `SidebarHeader`, `SidebarContent`, `SidebarFooter`, `SidebarGroup`, `SidebarGroupLabel`, `SidebarMenu`, `SidebarMenuItem`, `SidebarMenuButton`, `SidebarTrigger`, `SidebarInset` | Zero collisions with `AppSidebarVariant`, `AppSidebarItem`, `AppSidebar`. Controller-less layout parts use scoped names (`sidebar_content`, `sidebar_group`, `sidebar_group_label`) to avoid colliding with ancestor overlay/disclosure/collection controllers. `SidebarMenuTrigger` uses `SidebarMenuButtonSkin` (`>= 3:1` active selection contrast across Light/Dark/HC) and renders a compact `$Icons.file` fallback when `icon == null` in the collapsed `.Icon` rail. |
| 2 | `field.fret` | `InputGroupAddonAlign` (enum), `FieldRoot`, `FieldLabel`, `FieldDescription`, `FieldError`, `FieldContent`, `FieldSeparator`, `InputGroup` (backwards-compatibly enhanced), `InputGroupAddon`, `InputGroupButton`, `InputGroupText`, `InputGroupInput` | `FieldRoot` forwards `valid: invalid ? false : null` to `headless::Field` so `invalid: true` blocks `Form` submission even when `error: ""`, and keeps `a11y_label` before `...root` so caller `described_by` / `labelled_by` propagates to nested controls. `FieldError` separates caller-owned static `message`/`errors` (non-inert `role: .alert`, never overwritten by `Field` projection) from bare `FieldError()` controller-owned `error`/`error_text` (populated automatically on `required` / `FieldRoot(error: ...)` and cleared on recovery). `InputGroupInput` keeps unbacked `inout value: String` with `state local_value: String = default_value ?? ""` forwarded via `value <=>? value ?? local_value`, defaults `label: String? = null` so `FieldLabel` cleanly labels it, and `InputGroupButton(size: .Icon)` falls back to `$Icons.check` when `icon == null`. |
| 3 | `breadcrumb.fret` | `BreadcrumbRoot`, `BreadcrumbList`, `BreadcrumbItem`, `BreadcrumbLink` (promoted from private), `BreadcrumbPage`, `BreadcrumbSeparator`, `BreadcrumbEllipsis` | `BreadcrumbItem` exports scoped `as export part breadcrumb_item` (avoiding `item` collision inside choice/toolbar controllers). Existing private `BreadcrumbLink` was promoted to `export component BreadcrumbLink` with defaulted `label`/`disabled`, `...root`, and default `slot` preserving legacy `Breadcrumb` byte-for-byte. |
| 4 | `pagination.fret` | `PaginationRoot`, `PaginationContent`, `PaginationItem`, `PaginationLink`, `PaginationPrevious`, `PaginationNext`, `PaginationEllipsis` | Controller-less layout parts use scoped names (`pagination_content`, `pagination_item`). `PaginationLink` forwards `selected: active` to `PressButton` for `>= 3:1` active selection contrast across Light, Dark, and High Contrast. `PaginationNext` and `PaginationPrevious` unify labeled `.Md` and icon-only `.Icon` modes on a single `Button` root (`E411`-clean). |
| 5 | `checkbox_group.fret` | `CheckboxGroupRoot<K>`, `CheckboxGroupSelectAll`, `CheckboxGroupItem<K>` | `CheckboxGroupRoot<K>` uses unbacked pure-relay `inout value: List<K>` + `default_value: List<K>? = null` (T1) and relays typed `event change(List<K>)` (`on change(keys: next) => emit self::change(next)`). |
| 6 | `segmented_control.fret` | `SegmentedControlRoot<K>`, `SegmentedControlItem<K>` | `SegmentedControlRoot<K>` uses unbacked pure-relay `inout value: K?` + `default_value: K? = null` (T1) and relays typed `event change(K?)` (`on change(key: next) => emit self::change(next)`). `SegmentedControlItem<K>` mounts `SegmentItemIndicatorSkin` as `as export part indicator` (`RADIO_PARTS::INDICATOR`) with crisp single-node opacity/scale transition (`0ms` in HC / reduced motion; `@flip` is intentionally NOT used across sibling `SegmentedControlItem` instances because `@flip(key: ...)` is component-instance-namespaced per the language spec) and `accent.selection_mark` border separation (`>= 3:1` in Light/Dark) plus `accent.primary` / `text.on_accent` in HC. |
| 7 | `alert.fret` | `AlertRoot`, `AlertTitle`, `AlertDescription`, `AlertAction` | Zero E207 collisions (distinct from `AlertDialog*` in `confirm_dialog.fret`). `AlertRoot` omits `a11y_label` to satisfy `live_region_label_masks_body`, exports scoped `alert_icon`, and propagates `alert_tone` via context so `AlertDescription` matches semantic ink while keeping `selectable: true`. |
| 8 | `empty_state.fret` | `EmptyMediaVariant` (enum), `EmptyRoot`, `EmptyHeader`, `EmptyMedia`, `EmptyTitle`, `EmptyDescription`, `EmptyContent` | Zero E207 collisions with existing `EmptyState` / `Empty`. `EmptyContent` exports scoped `as export part empty_content`. `EmptyRoot` supports optional resting dashed border (`bordered: Bool`) with `corner_smoothing`. |
| 9 | `stepper.fret` | `StepperItemState` (enum), `StepperRoot`, `StepperItem`, `StepperTrigger`, `StepperIndicator`, `StepperTitle`, `StepperDescription`, `StepperSeparator` | `StepperRoot` wraps children in a `role: .list` container inside `role: .navigation` so `StepperItem` (`role: .listitem`, scoped `as export part stepper_item`) always has a valid `list` parent. `StepperTrigger` exposes localized completed status (`t("fret-ui-app-completed")`) via `a11y_description`. `StepperIndicator` (scoped `as export part stepper_indicator`) uses elastic `max(24dp, 1.75rem)` height and `clamp(..., .fit, .unbounded)` width so multi-digit numbers (`8`, `88`, `888`) never clip at 2x text scale, and vertical `StepperSeparator` aligns dynamically to `$AppTokens.space.xs + max(24dp, 1.75rem) * 0.5`. |
| 10 | `avatar.fret` | `AvatarSize` (enum), `AvatarRoot`, `AvatarImage`, `AvatarFallback`, `AvatarBadge`, `AvatarGroup` | `AvatarRoot` leaves its outer `stack` unclipped while `AvatarFallback` (`z_index: 0`) and `AvatarImage` (`z_index: 1`, rendered only when texture is valid) clip themselves circularly and stack deterministically regardless of child declaration order; `AvatarBadge` (`z_index: 2`, `anchor: .bottom_end`) paints above both with a `2px` `surface.base` ring cutout. `AvatarGroup` exports scoped `as export part avatar_group`. |

---

## Key Architecture, Skin, Layout, RTL & 2x Scale Decisions

1. **Unbacked Pure-Relay `inout` + `default_value` & Typed Event Relays**:
   - `CheckboxGroupRoot<K>` and `SegmentedControlRoot<K>` declare unbacked `inout value` without default initializers so omitted bindings forward cleanly to `headless::CheckboxGroup` / `headless::RadioGroup` `default_value` and relay typed payloads (`event change(List<K>)` and `event change(K?)`).
   - Because native `text_input` has `default_prop: None`, `InputGroupInput` keeps unbacked `inout value: String` (never triggering `W_REDUNDANT_INOUT_SHADOW_STATE`) and initializes `state local_value: String = default_value ?? ""`, forwarding `value <=>? value ?? local_value using .change` so caller `<=>` and read-only `:` bindings take precedence while omitted bindings fall through to `local_value`.
2. **Controller-Scoped Mod Parts & Collision Isolation**:
   - Controller-less display and layout primitives never export bare controller part names (`content`, `item`, `indicator`, `group`, `group_label`, `icon`), using component-scoped names (`sidebar_content`, `sidebar_group`, `sidebar_group_label`, `pagination_content`, `pagination_item`, `empty_content`, `breadcrumb_item`, `stepper_item`, `stepper_indicator`, `avatar_group`, `alert_icon`) so nesting inside `Dialog`, `Collapsible`, `CheckboxGroupRoot`, `Select`, or `Toolbar` never hijacks ancestor controller parts.
3. **Single-Node Selection Transition on `SegmentedControlItem<K>`**:
   - Per [Language Spec](../fret-language-spec.md) (`@flip`), keyed `@flip` namespaces by component instance and does not hand off across sibling component instances. While legacy `SegmentedControl` uses `@flip` across its single-instance `for` loop, `SegmentedControlItem<K>` uses a crisp single-node opacity + scale transition on `SegmentItemIndicatorSkin` that snaps instantaneously (`0ms`) under `.high_contrast` and `.reduced_motion`.
4. **Lexical Typography Inheritance Across `slot` Fills & Inverted Surfaces (High Contrast)**:
   - Frozen `@fret(1)` preserves lexical typography inheritance across `slot` fills ([Component Craft Standards](../component-craft-standards.md)): setting `color:` on a container does **not** override the inherited lexical color of bare caller-authored `text(...)` placed inside a `slot`. In High Contrast, where `$AppTokens.accent.primary` and `$AppTokens.text.primary` are both `#FFFFFF`, bare caller `text(...)` on an inverted surface would render 1:1 white-on-white.
   - Accordingly, `SegmentedControlItem` (`label`, `icon`), `StepperIndicator` (`step`, `icon`, check glyph), and `AvatarBadge` (`icon`, `label`) render their primary copy and glyphs **lexically inside the component** with explicit `$AppTokens.text.on_accent` / `*_on_solid` ink, and provide `inverted_surface` context (`StepperIndicator`: `is_active`, `AvatarBadge`: `true`, `SegmentedControlItem`: `inverted` prop) so nested `Kbd` adapts automatically. Callers authoring custom slotted `text(...)` or icons on inverted surfaces must pass explicit `$AppTokens.text.on_accent` / `*_on_solid` color rather than relying on cross-slot container color inheritance.
5. **2x Text Scale, Selected Contrast (`>= 3:1`) & RTL Logical Geometry**:
   - `AvatarSize` maps `.Sm => 1.5rem`, `.Default => $AppTokens.avatar.size` (`2rem`), `.Lg => 2.5rem`; `StepperIndicator` uses `h: max(24dp, 1.75rem)` and elastic `w: clamp(max(24dp, 1.75rem), .fit, .unbounded)` so `8`, `88`, `888` never clip at 2x scale; `SidebarProvider` defaults `expanded_width` to `min(320dp, max(240dp, 15rem))`.
   - Active `SidebarMenuButton`, active `PaginationLink` (`selected: active`), and selected `SegmentedControlItem` maintain `>= 3:1` visual separation across Light, Dark, and High Contrast.
   - All horizontal padding, margins, borders, and anchors use logical properties (`pad_start`, `margin_start`, `border_end`, `anchor: .bottom_end`), and chevrons use `mirror_rtl: true`.

---

## Deliverables

1. **10 Updated `@fret_ui/app` Component Files + Byte-for-Byte Mirrors**:
   - `registries/fret-ui-app/src/components/{app_sidebar,field,breadcrumb,pagination,checkbox_group,segmented_control,alert,empty_state,stepper,avatar}.fret`
   - `kits/fret-ui-assets/assets/fret-ui-app/src/components/{app_sidebar,field,breadcrumb,pagination,checkbox_group,segmented_control,alert,empty_state,stepper,avatar}.fret`
2. **New Catalog Story + Byte-for-Byte Mirror**:
   - `registries/stories/src/app/compound_wave_e2.fret` (`@story("app.compound-wave-e2")`)
   - `kits/fret-ui-assets/assets/fret-ui-stories/src/app/compound_wave_e2.fret`
3. **Standalone GPU Golden Test File (ready for integration wiring in `gpu_goldens.rs`)**:
   - `kits/fret-ui-assets/tests/gpu_goldens/compound_wave_e2.rs` — covers Light, Dark, High-Contrast, RTL geometry, 2x text scale, strict in-bounds text-free border/fill + separate foreground ink contrast checks, `FRET_P84_E2_CAPTURE_DIR` optional PNG export, `FieldRoot(invalid: true)` form blocking, `FieldError` custom/list/auto-required/recovery modes, `InputGroupInput` omitted/read-only/two-way binding modes, cross-controller nesting part-collision isolation, `CheckboxGroupRoot` source + `.fretb` contracts, `SegmentedControlRoot` typed events + HC label/icon contrast + reduced-motion instant settle, `AvatarImage`/`AvatarFallback` both declaration orders, `Stepper` 2x multi-digit + completed semantics + `role: .list`, iconless collapsed `SidebarMenuButton`, and `WakeDemand::Parked`.
4. **This Plan Document**: `docs/plans/84-compound-primitives-wave-e2.md`.

---

## Verification Summary

- `fret fmt` on all 11 modified/added `.fret` files (zero `.fret-transaction.lock` leftovers) and `rustfmt --edition 2024 --check` on `compound_wave_e2.rs`: **PASS**.
- SHA-256 byte-for-byte mirror verification across all 11 `registries/` <-> `kits/fret-ui-assets/assets/` pairs: **11/11 PASS**.
- `fret check registries/fret-ui-app`, `fret check registries/stories`, and `fret check registries/stories/src/app/compound_wave_e2.fret`: **PASS** (0 errors, 0 new warnings).
- `cargo nextest run -p fret-compiler --test registries app_library_compiles_cleanly`: **PASS**.
- `cargo nextest run --manifest-path kits/Cargo.toml -p fret-ui-assets --test parity`: **PASS (25/25)**.
- Real RTX 4090 GPU golden suite (`kits/fret-ui-assets/tests/gpu_goldens/compound_wave_e2.rs`, verified with temporary `mod compound_wave_e2;` wiring and restored cleanly): **PASS**, captured PNGs visually inspected.
- `python tools/check_boundaries.py` & `python tools/check_docs.py`: **PASS**.

### Integration Follow-Up (Deferred by Disjoint Wave Scope)

When merging Wave E2 with concurrent waves on `main`, wire the shared append-only registration files:
- Register `app.compound-wave-e2` in `registries/stories/fret.toml`, `registries/stories/src/index.fret`, `kits/fret-ui-assets/tests/parity.rs`, and `crates/fret-compiler/tests/registries/registry_stories.rs`.
- Add `#[path = "gpu_goldens/compound_wave_e2.rs"] mod compound_wave_e2;` to `kits/fret-ui-assets/tests/gpu_goldens.rs` and run real-GPU `gpu_goldens`.
- Update `crates/fret-compiler/tests/registries/registry_app.rs`, `kits/fret-ui-assets/tests/completeness_matrix/app_matrix.rs`, `kits/fret-ui-assets/tests/registries/catalog.rs`, `docs/plans/README.md`, and `docs/compound-primitives-roadmap.md`.
