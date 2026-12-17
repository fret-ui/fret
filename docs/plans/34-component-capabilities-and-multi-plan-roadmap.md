# Plan 34: Studio Seam Closure, Table/Scroll/Token Craft, Dock Bridge & Secret Reveal

> **Status**: In Progress (Tier A: `P34-W1` || `P34-W2` || `P34-W3` -> Tier B: `P34-W4`, off `12cbc7215b`)
> **Scope**: Close remaining everyday component and workbench capability gaps without introducing a `v1.0` freeze or cross-version compatibility layer. Also pins the dependency-ordered sequence for Plans 34–38 so downstream tracks build on finished contracts instead of rewriting them.

---

## Multi-Plan Sequence (Plans 34–38)

| Plan | Theme | Key Dependency Rationale | Status |
| --- | --- | --- | --- |
| **34** | Studio Seam Closure, Table/Scroll/Token Craft, Dock Bridge & Secret Reveal | Closes Plan 33 residue and everyday interactive gaps before larger infrastructure tracks | **In Progress** |
| **35** | Infrastructure, Motion & Multi-Block Selection | Lands `CommandDescriptor` / `ContextKey` / `UndoHistory<T>` **before** Plan 36's native macOS `NSMenu` so `NSMenu` projects from one single source; adds declarative `FLIP`, zero-trail drag springs, injected-clock `ScrollBounce`, cross-node selectable document scope, and `SelectionModel::AllExcept` | **Planned** |
| **36** | Cross-Platform Host Capabilities | HTML5 `DragEvent` / native file dialog (`ExternalFileDrop` decoupled from `Vec<PathBuf>`), dynamic `DndAction` rejection, Wayland z-order drop targeting; macOS `NSMenu` (backed by Plan 35 `CommandDescriptor`) + OS/browser `EyeDropper`; `gilrs` + browser Gamepad API polling, `SeatId`-parameterized browser ARIA/IME, and activatable game input action stack | **Planned** |
| **37** | Core Slimming & Live-Window Automation | Runs after Plans 34–36 settle host/base/data contracts: `fret-base` `ControlledChannel<T>` + `TypedProps`, `fret-data` unified mount (`build.rs`) + reload (`reload.rs`) reconciler, `fret-host` staged `shell/driver/input.rs` + `AppHost` example migration, and opt-in `FRET_DRIVER=stdin\|socket` + `fret-test` `within(scope)` diagnostics | **Planned** |
| **38** | Expressive Graphics & LiveOps | Native `.wesl` custom material authoring, offscreen VRAM/tile-bandwidth `FrameStats`, `vello_cpu`/`velato`/`glifo` and `WorldSpace3D` MSDF evaluation, declarative inline sprites, incremental asset bundles, and flagship HUD demo migration | **Planned** |

---

## Plan 34 Wave Roadmap

Tier A runs three strictly file-disjoint waves in parallel; Tier B runs `P34-W4` (`Secret` `EditBuffer` visual reveal) after Tier A merges (keeping `crates/fret-core/src/text/` and privacy invariants isolated).

| Tier | Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- | --- |
| **A** | **P34-W1** | Studio & `fret-devtools` / `fret-inspector` Seam Closure | `crates/fret-devtools/**`, `registries/fret-ui-studio/src/components/{devtools,inspector_section,workbench_inspector}.fret` (+ mirrors), `kits/fret-ui-assets/tests/registries/component_behavior/studio.rs` | Wire `DevToolsElementPoolRow` chevron expand/collapse to `fret.devtools.toggle-branch` without per-row `BaseRuntime` overhead; resolve bare row-template names in `ElementRows` via `MountedBlueprint::resolve_entry_template` while preserving qualified names; add `disabled: Bool = false` and toggle/open-change forwarding on `InspectorSection` and retire `SyncedInspectorSection` inside `workbench_inspector.fret` | **In Progress** |
| **A** | **P34-W2** | Table Scroll Anchors, One-Axis Wheel Folding & Token WCAG Guardrail | `crates/fret-core/src/layout/scroll.rs`, `crates/fret-core/src/input/pointer.rs` (if needed), `crates/fret-core/tests/**`, `kits/fret-table/**`, `kits/fret-cli/src/tokens*`, `kits/fret-cli/tests/**` | Fold vertical wheel deltas onto single-axis horizontal scroll containers without breaking nested vertical scroll or phased trackpad sessions; extend `fret-table` scroll anchoring across non-flat views with an explicit `TableRowKey` anchor policy preserving first visible row + intra-row offset across prepend, sort, filter, and grouping with deterministic fallback when the key disappears; add automated WCAG contrast guardrails for custom accent token pairings in `fret tokens check` | **In Progress** |
| **A** | **P34-W3** | `DockTabBar` <-> `fret-dockspace` Bridge & `fret-editor` Bridge | `kits/fret-dockspace/**`, `registries/fret-ui-studio/src/components/dock_tab_bar.fret` (+ mirror), `kits/fret-editor/**` | Add a declarative projection helper in `kits/fret-dockspace` mapping dock groups/tabs/dirty/closable/reorder edges to exact-key `@fret_ui/studio::DockTab` `UiValue` payloads (without depending on `fret-ui-assets`) and routing `change`/`close` actions back into `DockWorkspace`; audit and close low-risk `DockTabBar` / `kits/fret-editor` adoption gaps with targeted tests | **In Progress** |
| **B** | **P34-W4** | Secret-Safe `PasswordInput` Visual Reveal | `crates/fret-core/src/text/**`, `crates/fret-data/src/runtime/mount/**`, `crates/fret-base/src/controls/**`, `crates/fret-compiler/src/typecheck/nodes.rs`, `registries/fret-ui-app/src/components/password_input.fret` (+ mirror), `kits/fret-ui-assets/tests/registries/component_behavior/app.rs` | Add a masked-display presentation toggle in `TextPresentation` / `EditBuffer` keeping `SemanticsFlags::SECRET` and `zeroize` intact so plaintext never enters `DataStore`, AccessKit, or Mods; wire an optional reveal toggle button (default off, reusing `$Icons.eye` / `$Icons.eye_off`) on `PasswordInput` and preserve zero-plaintext audit guarantees | **Pending** |

---

## Verification & Acceptance Gates

- **Per-wave**: Byte-for-byte `fret-ui-assets --test parity`, `fret fmt` (with `.fret-transaction.lock` removed), `fret check --deny-warnings --root registries <manifest>` (via `kits/Cargo.toml` `-p fret-cli`), `cargo fmt --all -- --check`, Clippy (`-D warnings`) on touched crates, and targeted nextest suites.
- **Merged `main`**: Full affected root/kit/fuzz/ffi/bevy suites, Clippy (`-D warnings`), `rustdoc -D warnings`, `wasm32-unknown-unknown` checks, `check_boundaries.py`, `check_docs.py`, `cargo package --locked --no-verify` + `check_package.py`, real-GPU `gpu_goldens` (inspect any pixel diff visually and verify on macOS Metal if PNGs change), post-merge adversarial P0/P1/P2 audit, and full `git log -p` privacy/attribution scan.
