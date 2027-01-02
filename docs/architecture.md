# Fret Architecture

Fret is a pure-Rust, hostless, retained UI engine for desktop apps, 3D studio
workbenches, and in-game HUDs. Callers embed `fret-wgpu` in an existing render
pass, rasterize 2D UI with optional `fret-cpu`, or run native windows through
`fret-host`.

## Authoritative Documentation Map

| Document | Owns |
| --- | --- |
| [Architecture](#fret-architecture) | System topology, dependency direction, and frame dataflow. |
| [Core contracts](contracts.md) | Observable runtime, source, ABI, memory, and lifecycle guarantees. |
| [Engine integration](engine-integration.md) | Host setup, input routing, frame scheduling, and presentation. |
| [Language specification](fret-language-spec.md) | Frozen `@fret(1)` grammar, layout, typography, skins, themes, sensitive editor redaction, and physical path isolation for Mods. |
| [Package and ABI specification](fret-pkg-abi-spec.md) | `fret.toml`, `.fretb`, `.fretpak`, mount verification, and Mod evolution. |
| [Design system](design-system.md) | Token, skin, theme, interaction, and composition guidance. |
| [Component craft standards](component-craft-standards.md) | Component defaults, accessibility, motion, and authoring ratchets. |
| [UI semantics matrix](ui-semantics-matrix.md) | Capability coverage, ownership by layer, and implementation status. |
| [Testing](testing.md) | Source, compiler, loader, runtime, and visual verification. |
| [ADRs](adr/README.md) | Focused architectural decisions and their positive contracts. |
| [Implementation plans](plans/README.md) | Cutover status, dependencies, and acceptance criteria. |
| [Roadmap](roadmap.md) | Future product and ecosystem tracks. |

## Frame Pipeline

Fret runs one canonical `@fret(1)` v1 pipeline from lossless CST and flat Arena
HIR through zero-trust `.fretb` verification to retained rendering and
accessibility. [Arena-IR compiler ADR](adr/0028-arena-ir-compiler-and-query-engine.md) | [DSL & wire separation ADR](adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md)

```mermaid
flowchart LR
  Source["@fret(1) source + fret.toml"] --> Syntax["fret-syntax: lossless CST + GreenCursor"]
  Syntax --> Hir["fret-compiler: ItemTree + Arena HirModule + SourceMap"]
  Hir --> Query["QueryDb -> CompiledLibrary + Theme x Skin LUT + hir_lint"]
  Query --> Bundle[".fretb (0x01..=0x11) / .fretpak"]
  Bundle --> Loader["fret-loader: safe binary verification"]
  Loader --> Data["fret-data: validated mount, wire/scope cursors & DataStore"]
  Data -->|"Reconcile and flush bindings"| Core["fret-core: retained UiTree"]
  Host["Engine or app"] -->|"Input and frame time"| Core
  Host -->|"Host values and assets"| Data
  Controls["fret-base: 50-controller BaseRuntime"] --> Core
  Core -->|"Actions and cues"| Host
  Core -->|"Paint and damage"| Render["fret-render: shared DrawList ABI"]
  Render --> GPU["fret-wgpu: caller-owned pass"]
  Render --> CPU["fret-cpu: caller-owned pixels"]
  Core --> A11y["fret-a11y: AccessKit projection"]
```

`fret-syntax` selects the frozen revision, preserves source bytes, comments, and
spans in a lossless CST, and exposes a zero-per-node-allocation `GreenCursor`.
`fret-compiler` lowers each CST module once into an immutable `ItemTree`, a flat
typed Arena `HirModule`, and a `SourceMap`, then executes demand-driven semantic
resolution, `ComponentSummary` / `SlotSurfaceContract` DAG analysis, `Theme × Skin`
LUT specialization, fused post-LUT `hir_lint` checks (with explicit
`ProofStatus::Unknown` reporting), and deterministic `.fretb` ABI v1 ROM
emission through a session-owned `QueryDb` with structural item-level early
cutoff and immutable `CompiledLibrary` artifacts. Semantic passes never walk
`SyntaxNode` directly. `fret-loader` enforces `#![forbid(unsafe_code)]` and
verifies `.fretb` bundles (`0x01..=0x11`) and flat `.fretpak` archives using
supplied bytes, policy, and asset probes, strictly isolating Mods from App-only
sections (`0x0A..=0x0C`, `0x0F..=0x11`). The release path begins at the binary
verifier. It checks bounds, digests, section order, exact types, reserved bytes, wire and
scope tables, static theme patches, and admission budgets before runtime
attachment. `fret-data` settles bindings, binds nominal `@wire` and same-tree
`state_scope` tables in `O(1)` mount-cursor order, and reconciles the verified
program into the existing `UiTree`. The host supplies time, input, and platform
services, settles `UiAction`s, and routes `UiCue` feedback. Layout, text
shaping, paint extraction, and semantic projection read the same retained tree
incrementally.
[Source ADR](adr/0003-fret-source-model.md) | [Hostless runtime ADR](adr/0001-hostless-runtime.md) | [Arena-IR ADR](adr/0028-arena-ir-compiler-and-query-engine.md)

## Workspace Topology

| Layer | Crate | Responsibility |
| --- | --- | --- |
| Source | [`fret-syntax`](../crates/fret-syntax) | Lossless `@fret(1)` CST, `GreenCursor`, and recovery. |
| Compiler | [`fret-compiler`](../crates/fret-compiler) | Arena HIR (`ItemTree`, `HirModule`, `SourceMap`), session-owned `QueryDb`, `CompiledLibrary`, `Theme × Skin` LUT specialization, post-LUT `hir_lint`, canonical `.fretb` emission, formatting, and App/Mod ABI diffs. |
| Loader | [`fret-loader`](../crates/fret-loader) | `.fretb` (`0x01..=0x11`) and `.fretpak` verification independent of source parsing, including 50-controller wire, `state_scope`, and `@theme(patch:)` verification. |
| Data | [`fret-data`](../crates/fret-data) | Validated binding graphs, `DataStore`, mount-cursor `@wire`/`state_scope` attachment, localization, assets, and in-place `Survivor Map` reconciliation. |
| Runtime | [`fret-core`](../crates/fret-core) | Retained SoA `UiTree`, split rendered-host typography (`NodeTypographySlots`) vs lexical `ThemeScopePool`, `16 B` preorder `.concentric` paint stack, input, layout, text, motion, focus, and semantics. |
| Controls | [`fret-base`](../crates/fret-base) | `BaseRuntime`, 50-controller `CONTROL_TAGS` / `WireAttachment` bindings, ports, receipts, and virtualization. |
| Workbench | [`fret-canvas`](../crates/fret-canvas), [`fret-inspector`](../crates/fret-inspector), [`fret-devtools`](../crates/fret-devtools) | Hostless vector paint and hit testing, reflection and edit transactions, and opt-in runtime inspection. |
| Paint | [`fret-render`](../crates/fret-render) | `DrawList`, `UiSurface`, `DamageRegion`, and `PaintPayloadBuffer`. |
| Backend | [`fret-wgpu`](../crates/fret-wgpu), [`fret-cpu`](../crates/fret-cpu) | GPU recording and CPU rasterization of the same paint ABI. |
| Semantics | [`fret-a11y`](../crates/fret-a11y) | Incremental AccessKit projection and semantic action routing. |
| Host | [`fret-host`](../crates/fret-host) | Optional `winit` event loop and window seam, independent windows and popups, docking, clipboard, hot reload, and native accessibility adapters. |
| Platform adapters | [`fret-platform-windows`](../platform/fret-platform-windows), [`fret-platform-macos`](../platform/fret-platform-macos), [`fret-platform-linux`](../platform/fret-platform-linux) | Safe per-OS IME, native menus/dialogs/clipboard, persistent software presentation (`DIB`/`IOSurface`/`MIT-SHM`), and macOS `kqueue` hot-reload adapters. |

`fret-core` encapsulates Taffy. Public APIs use `fret_core::Direction` and Fret's
own layout types. The seven v1 topologies (`row`, `col`, `flow`, `grid`,
`grid_lanes`, `stack`, `frame`) project one `w` and one `h` sizing slot
per node onto the retained layout solver. [Layout ADR](adr/0015-incremental-layout.md) | [Language layout rules](fret-language-spec.md#2-six-unique-topology-primitives-native-rtl-closed-enums-and-single-slot-size-algebra)

Companion workspaces build on the root runtime.

- `kits/` provides vertical controls, the `fret-dockspace` bridge, and
  `fret-ui-assets`. Tooling includes `fret-cli`, `fret-lsp`, `fret-bindgen`, and
  `fret-test`. [Companion kits](../kits/README.md) | [Tooling ADR](adr/0024-validated-tooling.md)
- `registries/` contains the official UI sources. Their v1 package identities
  use the `@fret_ui` namespace and the manifest's export facade.
  [Registries](../registries/README.md) | [Source registry ADR](adr/0025-source-registries.md)
- `fuzz/` holds stateful oracle fuzzing and the pinned regression corpus.

The `platform/` layer houses OS-specific bindings used by the native host.
`fret-host` links `fret-platform-windows`, `fret-platform-macos`, and
`fret-platform-linux` through target-OS dependencies and owns input admission,
editor sessions, and presentation, while each adapter isolates its native OS
APIs (Windows IMM32/Win32/DIB, macOS AppKit/`NSTextInputContext`/`IOSurface`/`kqueue`,
Linux text input/Wayland & X11 clipboard/`MIT-SHM`/portals) behind safe Rust
interfaces. `ffi/` houses outward C ABI exports.
[Platform adapter ADR](adr/0026-platform-adapter-layer-and-windows-tsf-ime.md)

## Presentation Modes

The native host enables both `backend-wgpu` and `backend-cpu` by default
(`HostBackend::Auto` prefers hardware WGPU and falls back to software) while
keeping `source`, `hot-reload`, and `devtools` opt-in (`dev` bundle). The
`devtools` feature ships a precompiled `devtools.fretb` skin and is independent
of `source` (while `hot-reload` implies `source`). Single-backend
applications select `host-cpu` or `host-wgpu` on `fret` (or `default-features = false`
with `backend-cpu` or `backend-wgpu` on `fret-host`). Font, hot-reload, devtools, and
native accessibility options are independent of renderer selection.

| `UiSurface` mode | Where it renders |
| --- | --- |
| `ScreenOverlay` | Pixel-aligned orthographic coordinates for desktop UI, HUDs, and editor overlays. |
| `Offscreen` | Caller-owned texture targets for render-to-texture panels, cached layers, or meshes. |
| `WorldSpace3D` | Caller 3D passes with `view_proj * model`, depth testing, and planar ray picking. |

CPU and GPU consume one `DrawList` ABI. `QuadInstance` stores compact indices
into themed gradient and background-image records. `PaintPayloadBuffer` supplies
the read-only GPU SSBO and matching CPU payloads. `WgpuUiRenderer` shares device
resources and `UiPassState` owns per-surface preparation. `fret-wgpu` records into
the caller's pass and `fret-cpu` rasterizes into caller-owned pixels. Custom effects
and 3D draws enter through `CustomMaterial`, `RenderSlot`, or optional Vello
layers. [Shared DrawList ADR](adr/0021-shared-drawlist.md) | [Caller-owned GPU pass ADR](adr/0022-caller-owned-gpu-pass.md)

Embedded WebViews, video, and third-party 3D or map SDKs composite through
host-owned textures, `render_slot`, or `Viewport`. This keeps their clipping,
transforms, hit testing, and paint order under Fret's control. The host owns
independent windows and transient native popups.

For a docked primary window, `dockspace::host::LogicalHost` owns tabs, splits, and
contained floats. `fret-host` retains one content surface per pane and composites
visible panes, chrome, popups, and drag feedback in dockspace paint order. The same
committed placement drives pane input and window accessibility. [Docking contract](contracts.md#contract-3-unified-input-cues-semantics--dock-host-fret-core-fret-a11y-fret-host)

## Retained State, Interaction, and Verification

- **Styling, themes, and split typography vs lexical scope.** Typed `tokens`
  and `theme ... for` feed pure-static `skin` declarations supporting CVA
  `match` and `else when` ladders over a fixed 3-tier Layer 3 cascade with
  `auto_disabled_gate` decoupled from structural states (`.rtl`, `.first_item`,
  `.last_item`, `.high_contrast`). A `when` pseudo-state predicate reads one
  node in `O(1)` (`u32` `PseudoStateMask`), or reads an explicit intra-component
  `&handle.<state>` or same-tree `state_scope` (`scope::<name>.<state>`,
  forbidden across `@portal`). Components expose visual skinning exclusively
  through `as export part name: Skin<...>` and grant caller properties through
  `...root: Props<...>` (`Props<Control>`, `Props<Surface>`, and disjoint
  `...root<...>` partitions). Rendered-host typography (`NodeTypographySlots`,
  `8 B/node`) propagates from the rendered slot host parent (resetting to
  `theme_baseline` at `@portal` roots) with `.inherit`/`.transparent` sentinels
  and compile-time `SlotSurfaceContract` contrast checks, while lexical
  `@theme(apply: ...)` and deduplicated pure-static `@theme(patch: { ... })`
  (`0x11 ThemePatchTable`) and `context` stay strictly lexical
  with `0 B/node` `ThemeScopePool(u16)` overhead. Paint-domain `radius:
  .concentric` / `.parent_radius` resolves in a `16 B` preorder paint stack
  without perturbing Taffy layout.
  [Skin ADR](adr/0004-single-node-cascade.md) | [Theme ADR](adr/0007-lexical-themes.md) | [DSL & wire ADR](adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md)
- **Data and privacy.** `DataStore` settles declared dependency edges and the
  host settles domain actions. The compiler maps `secret: true` on an editor to
  `ROM_NODE_SECRET`. Core and the platform adapters enforce clipboard and
  accessibility redaction. The host classifies physical paths in `DataStore`.
  `PathPrivacy::Secret` denies every sandbox access, including allowlisted
  `KeyedTable` imports. Trusted reads require a secret editor. Live promotion
  immediately revokes other reads and animation `restart` triggers.
  [Reactive-state ADR](adr/0006-reactive-state.md) | [Privacy ADR](adr/0033-sensitive-control-redaction-and-physical-mod-isolation.md)
- **Controls, 50-controller wire separation, and lifecycle.** Headless
  controllers own interaction, focus, write eligibility, receipts, and semantics.
  Structural role binding uses nominal `wraps headless::<Controller>::<Role>`
  and `@wire(headless::<Controller>::<Role>)`, lowered to a fixed `2 B` ROM
  `WireAttachment` across all 50 built-in controllers (`0 B/node` RAM) and
  strictly separated from visual/Mod `as export part` names. Required controlled
  ports use `inout x: T` (`<=>`), zero-slot optional relays use `inout? x: T`
  (`<=>?`), and explicit local uncontrolled slots use `inout x: T = state(expr)`.
  A compatible reload applies the `Survivor Map` in place—verifying
  `AttachmentCompatibility` across wire roles, wire owners, and `state_scope`
  watch slots—and preserves eligible focus, drafts, scroll, IME preedit, and
  motion. Retired nodes leave input and accessibility immediately and can retain
  bounded exit paint. Virtualized pools preserve business keys independently of
  reused slots.
  [Reload ADR](adr/0005-keyed-reconciliation.md) | [Control ADR](adr/0012-skin-agnostic-controls.md) | [Lifecycle ADR](adr/0013-retained-lifecycle.md) | [Virtualization ADR](adr/0014-keyed-virtualization.md) | [DSL & wire ADR](adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md)
- **Input and commands.** Retained ownership governs pointer capture, 3D picking,
  IME key ownership, and per-seat focus. `ScopeTree` owns opening generations
  and focus, modal, dismissal, and command ancestry. `LayerStack` owns paint
  order and placement geometry. A geometry update preserves the opening.
  Deferred work checks its issuer's credential in the owning `TreeId`.
  Opt-in `RoutingTrace` records decisions such as zero-overflow scroll chaining.
  [Routing and credential lifetimes](adr/0018-unified-input-routing.md#credential-lifetimes) | [Scoped commands](adr/0019-scoped-commands.md)

The boundary checker enforces safe Rust, dependency direction, minimal embedding
and LSP dependency closures, the Taffy boundary, and `BUILTIN_WGSL_MANIFEST`.
The root, kits, and fuzz workspaces keep `chrono` out of their dependency graphs.
Control verification covers interaction across independent skins (L1), incremental
updates applied to a live AccessKit consumer tree (L2), and shrinkable `UiOp` or
family-specific sequences checked against stateful invariants (L3). The stateful
harness uses `ddmin` to shrink replays while preserving their failure signature.
[Boundary checker](../tools/check_boundaries.py) | [Verification](testing.md)
