# Plan 34: Studio Seam Closure, Table/Scroll/Token Craft, Dock Bridge & Secret Reveal

> **Status**: Completed (Merged to `main`, Tier A: `P34-W1` || `P34-W2` || `P34-W3` -> Tier B: `P34-W4` + post-merge audit closure)
> **Scope**: Close remaining everyday component and workbench capability gaps without introducing a `v1.0` freeze or cross-version compatibility layer. Also pins the dependency-ordered sequence for Plans 34–38 so downstream tracks build on finished contracts instead of rewriting them.

---

## Multi-Plan Sequence (Plans 34–38)

| Plan | Theme | Key Dependency Rationale | Status |
| --- | --- | --- | --- |
| **34** | Studio Seam Closure, Table/Scroll/Token Craft, Dock Bridge & Secret Reveal | Closes Plan 33 residue and everyday interactive gaps before larger infrastructure tracks | **Completed** |
| **35** | Command Menus, Direct Drag Springs & Scalable Selection | Builds reusable `MenuRegistry` (placement/group/order/submenu) + unified built-in/app shortcut collision catalog over existing `CommandDescriptor`/`ContextKey`/`EditHistory<T>` **before** Plan 36's native macOS `NSMenu`; adds direct zero-trail drag springs + parameterized `ScrollBounce`, O(1) `SelectionModel::AllExcept` + hybrid host-managed table sort/filter, and Tier B cross-node selectable document scope + cross-field form validation | **Next** |
| **36** | Cross-Platform Host Capabilities | HTML5 `DragEvent` / native file dialog (`ExternalFileDrop` decoupled from `Vec<PathBuf>`), dynamic `DndAction` rejection, Wayland z-order drop targeting; macOS `NSMenu` (backed by Plan 35 `MenuRegistry`) + OS/browser `EyeDropper`; `gilrs` + browser Gamepad API polling, `SeatId`-parameterized browser ARIA/IME, and activatable game input action stack | **Planned** |
| **37** | Core Slimming & Live-Window Automation | Runs after Plans 34–36 settle host/base/data contracts: `fret-base` `ControlledChannel<T>` + `TypedProps` (plus disclosure Space-release unification), `fret-data` unified mount (`build.rs`) + reload (`reload.rs`) reconciler, `fret-host` staged `shell/driver/input.rs` + `AppHost` example migration, and opt-in `FRET_DRIVER=stdin\|socket` + `fret-test` `within(scope)` diagnostics | **Planned** |
| **38** | Expressive Graphics & LiveOps | Native `.wesl` custom material authoring, offscreen VRAM/tile-bandwidth `FrameStats`, `vello_cpu`/`velato`/`glifo` and `WorldSpace3D` MSDF evaluation, declarative inline sprites, incremental asset bundles, and flagship HUD demo migration | **Planned** |

---

## Plan 34 Wave Roadmap

Tier A ran three strictly file-disjoint waves in parallel; Tier B ran `P34-W4` (`Secret` `EditBuffer` visual reveal) after Tier A merged (keeping `crates/fret-core/src/text/` and privacy invariants isolated).

| Tier | Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- | --- |
| **A** | **P34-W1** | Studio & `fret-devtools` / `fret-inspector` Seam Closure | `crates/fret-devtools/**`, `registries/fret-ui-studio/src/components/{devtools,inspector_section,workbench_inspector}.fret` (+ mirrors), `kits/fret-ui-assets/tests/registries/component_behavior/studio.rs` | Wired `DevToolsElementPoolRow` chevron expand/collapse to `fret.devtools.toggle-branch` via lightweight `row &branch_toggle` (zero per-row `BaseRuntime`); resolved bare row-template names in `ElementRows` and `DevTools::matches_skin` via `MountedBlueprint::resolve_entry_template`; added `disabled: Bool = false` and `toggle(expanded: Bool)` forwarding on `InspectorSection` and retired `SyncedInspectorSection` / `InspectorSectionTrigger` | **Done** |
| **A** | **P34-W2** | Table Scroll Anchors, One-Axis Wheel Folding & Token WCAG Guardrail | `kits/fret-table/**`, `kits/fret-cli/src/tokens*`, `kits/fret-cli/tests/**` | Preserved existing discrete-only one-axis wheel folding contract (`pro_input.rs` forbids folding 2D trackpad scroll); extended `fret-table` `TableRowKey` reading-anchor preservation across grouped/filtered/sorted views with sticky-group inset handling (`ReadingAnchor` + `Table::window_at_row`) and pre-resize capture; expanded `fret tokens check` WCAG contrast checks for `accent.text` across all `surface.*` slots | **Done** |
| **A** | **P34-W3** | `DockTabBar` <-> `fret-dockspace` Bridge & `fret-editor` Bridge | `kits/fret-dockspace/**`, `kits/fret-editor/**` | Added declarative `DockTabBarProjection` / `DockTabBarAction` / `DockReorderEdge` in `kits/fret-dockspace` matching `@fret_ui/studio::DockTab` exact-key payloads and routing `change`/`close`/`confirmed_close` back into `Dockspace`; added `EditorPosition`/`EditorRange` `UiValue` codecs in `kits/fret-editor` | **Done** |
| **B** | **P34-W4** | Secret-Safe `PasswordInput` Visual Reveal | `crates/fret-core/src/text/**`, `crates/fret-data/src/runtime/mount/**`, `crates/fret-base/src/**`, `crates/fret-compiler/src/typecheck/nodes.rs`, `registries/fret-ui-app/src/components/password_input.fret` (+ mirror), `kits/fret-ui-assets/tests/registries/visual_qa/text_inputs.rs` | Added `TextEditConfig::reveal_masked` + `TextPresentation::revealed` / `display_presentation()` preserving `SemanticsFlags::SECRET`, zeroized buffers, and `TextEditConfig::preserves_session` across structural reloads; added double-SipHash private cache fingerprinting so unchanged revealed repaints reuse layout without retaining plaintext; wired `PasswordRevealToggle wraps headless::Toggle` (`reset_on_disable: true`) on `PasswordInput` | **Done** |

---

## Completion Notes & Audit Triage

Post-merge adversarial review surfaced **0 P0 / 3 P1 / 7 P2** items (9 fixed on `main`, 1 deferred):
- **Fixed**:
  - `P1.1` / `P2.7`: Corrected `docs/roadmap.md` Parley layout-release wording (Parley 0.14 `LayoutData::text` is dropped on re-mask/prune/unmount rather than scrubbed in place) and `text.on_accent` pairing scope.
  - `P1.2`: Added `Toggle` `reset_on_disable` (`reset-on-disable`) with `UiTree` ancestor-disabled detection and unmount retirement reset, and switched `PasswordRevealToggle` to `headless::Toggle` so disabling or revoking `allow_reveal` never auto-re-reveals latched state.
  - `P1.3` / `P2.1`: Added sticky-group inset capture/restore via `gridloom_core::group::sticky_stack_at` across `prepare_projection` and `window_at_row`, and captured `pending_anchor` before `set_viewport` so viewport growth does not clamp `scroll_y` before capture.
  - `P2.2` / `P2.3`: Made `DockTabBarProjection::from_group` fall back past disabled selected tabs and allowed `apply_confirmed_close` after save + projection refresh clears `dirty`.
  - `P2.4`: Kept revealed layouts resident across unchanged repaints via keyed 128-bit double-SipHash fingerprinting (`entry.text` stays zeroized) while evicting stale revealed entries in `prune_removed`.
  - `P2.6`: Resolved `skin.element_row` aliases inside `DevTools::matches_skin` to match `ElementRows::mount`.
  - Reload session preservation: Added `TextEditConfig::preserves_session` in both `UiTree::set_text_input` and `fret-data`'s reload planner (`plan.rs`) so toggling `allow_reveal` (structural branch + `reveal_masked`) never retires the active password occupant or clears the draft.
- **Deferred**:
  - `P2.5`: Unifying `Disclosure` Space-key release activation with `Button`/`Toggle` is queued for Plan 37's `fret-base` slimming pass so existing disclosure tests and contracts update cleanly in one wave.

---

## Verification & Acceptance Gates

- **Per-wave**: Byte-for-byte `fret-ui-assets --test parity`, `fret fmt` (with `.fret-transaction.lock` removed), `fret check --deny-warnings --root registries <manifest>` (via `kits/Cargo.toml` `-p fret-cli`), `cargo fmt --all -- --check`, Clippy (`-D warnings`) on touched crates, and targeted nextest suites.
- **Merged `main`**: Full affected root/kit/fuzz/ffi/bevy suites (strictly serial), Clippy (`-D warnings`), `rustdoc -D warnings`, `wasm32-unknown-unknown` checks, `check_boundaries.py`, `check_docs.py`, `cargo package --locked --no-verify` + `check_package.py`, real-GPU `gpu_goldens`, post-merge adversarial P0/P1/P2 audit, and full `git log -p` privacy/attribution scan.
