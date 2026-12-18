# Fret Implementation Plans

This is Fret's canonical execution index. It owns active plan status and dependency order. The
[Core Language & Layout Specification](../fret-language-spec.md) (`v1.0-final`) and
[Package & Binary ABI Specification](../fret-pkg-abi-spec.md) (`v1.0-final`) are the frozen technical
truth; [ADRs](../adr/README.md) own architectural decisions;
[component craft standards](../component-craft-standards.md) own UI UX benchmarks; and the
[roadmap](../roadmap.md) tracks longer-term ecosystem explorations.

## Active Plan Index

| # | Plan Document | Priority | Execution Mode | Status | Authoritative Specs |
| --- | --- | --- | --- | --- | --- |
| **39** | [39-expressive-graphics-liveops-and-gpu-debug-hygiene.md](./39-expressive-graphics-liveops-and-gpu-debug-hygiene.md) | P0 | Tier A (`P39-W1` \|\| `P39-W2`) → Tier B (`P39-W3` \|\| `P39-W4`) | **In Progress** | [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Engine Integration](../engine-integration.md) |
| **38** | [38-window-overlay-popup-bridge-and-studio-polish.md](./38-window-overlay-popup-bridge-and-studio-polish.md) | P0 | Tier A (`P38-W1` \|\| `P38-W2`) → Tier B (`P38-W3` \|\| `P38-W4`) | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Component Craft Standards](../component-craft-standards.md) |
| **37** | [37-core-slimming-reconciler-and-external-driver.md](./37-core-slimming-reconciler-and-external-driver.md) | P0 | Tier A (`P37-W1` \|\| `P37-W2` \|\| `P37-W3` \|\| `P37-W4`) → Tier B (`P37-W5`) | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Roadmap](../roadmap.md) |
| **36** | [36-cross-platform-host-capabilities.md](./36-cross-platform-host-capabilities.md) | P0 | Tier A (`P36-W1` \|\| `P36-W2` \|\| `P36-W3`) → Tier B (`P36-W4`) | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Roadmap](../roadmap.md) |
| **35** | [35-command-menus-drag-springs-and-scalable-selection.md](./35-command-menus-drag-springs-and-scalable-selection.md) | P0 | Tier A (`P35-W1` \|\| `P35-W2` \|\| `P35-W3`) → Tier B (`P35-W4`) | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Roadmap](../roadmap.md) |
| **34** | [34-component-capabilities-and-multi-plan-roadmap.md](./34-component-capabilities-and-multi-plan-roadmap.md) | P0 | Tier A (`P34-W1` \|\| `P34-W2` \|\| `P34-W3`) → Tier B (`P34-W4`) | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [Component Craft Standards](../component-craft-standards.md), [Roadmap](../roadmap.md) |
| **33** | [33-ci-split-seam-fixes-and-studio-convergence.md](./33-ci-split-seam-fixes-and-studio-convergence.md) | P0 | `P33-W1` \|\| `P33-W2` \|\| `P33-W3` \|\| `P33-W4` | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Component Craft Standards](../component-craft-standards.md) |
| **32** | [32-component-capability-wiring-and-polish.md](./32-component-capability-wiring-and-polish.md) | P0 | Tier A (`P32-W1` \|\| `P32-W2` \|\| `P32-W3` \|\| `P32-W4`) → Tier B (`P32-W5` \|\| `P32-W6` \|\| `P32-W7`) | **Completed (Merged to `main`)** | [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [Language Spec](../fret-language-spec.md) |
| **31** | [31-macos-ci-component-seams-and-wasm-size.md](./31-macos-ci-component-seams-and-wasm-size.md) | P0 | `P31-A1` (macOS CI Fixes) \|\| `P31-A2` (IME Deferral, Remote Selection & Dual-Inspector E2E) \|\| `P31-B` (Transition Mid-Frame Contrast, Lint & Locale Glyphs) \|\| `P31-C` (Wasm Size, Parley Dictionary Hook & Hygiene) | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [Component Craft Standards](../component-craft-standards.md), [Engine Integration](../engine-integration.md) |
| **30** | [30-gpu-atlas-batching-and-rating-craft.md](./30-gpu-atlas-batching-and-rating-craft.md) | P1 | `P30-A` (GPU Glyph Atlas Reclamation & Batch-Break Craft) \|\| `P29-D` → `P30-B` (Official `Rating` Control & Native Dock A11y Actions) \|\| `P30-C` (Optional `kits/fret-editor` Rich-Text Seam) | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [ADR-0023](../adr/0023-measured-cache-admission.md), [Component Craft Standards](../component-craft-standards.md) |
| **29** | [29-zero-alloc-scroll-dcc-craft-and-lsp.md](./29-zero-alloc-scroll-dcc-craft-and-lsp.md) | P0 | `P29-B` (DCC Graph/Timeline Craft & Zero-Alloc Curve) \|\| `P27-C`/`P28-B` → `P29-A` (0-Alloc Scroll Layout & Paint Fast Path) \|\| `P29-C` (Dock/DateTime/Incremental LSP) \|\| `P29-D` (Text/IME/A11y TreeGrid & Pin/Slider Precision) | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [Component Craft Standards](../component-craft-standards.md) |
| **28** | [28-component-maturity-and-remote-selection.md](./28-component-maturity-and-remote-selection.md) | P0 | `P28-C` (Table/Grid Adapter Bench & Borrowed Window) \|\| `P27-A`\|`P27-B` → `P28-A` (Remote Selection, `Enter` Arbiter, Async A11y & Overlay Exit) → `P28-B` (Registry Templates, i18n `a11y_label`, Visual & Conformance Matrix) | **Completed (Merged to `main`)** | [Component Craft Standards](../component-craft-standards.md), [ADR-0012](../adr/0012-skin-agnostic-controls.md) |
| **27** | [27-engine-foundations-and-core-slimming.md](./27-engine-foundations-and-core-slimming.md) | P0 | `P27-A` (Command/History/Profiler) \| `P27-B` (Mount/Reload & Control Slimming) → `P27-C` (Engine Contract Suite, `fret` Facade & Pre-1.0 API Gate) | **Completed (Merged to `main`)** | [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Roadmap](../roadmap.md) |
| **26** | [26-studio-workbench-architecture.md](./26-studio-workbench-architecture.md) | P0 | `S1-A` (Core & Kit Editor Foundations) \| `S1-B` (Studio Workbench P0/P1 & Visual Overhaul) → `S2` (Multi-Doc Panels, Host Chrome & 1 MiB Debug Stack) | **Completed (Merged to `main`)** | [Engine Integration](../engine-integration.md), [Component Craft Standards](../component-craft-standards.md) |
| **25** | [25-component-and-infra-craft.md](./25-component-and-infra-craft.md) | P0 | `C1` (Core Infra + Lints) \| `C3` (DateTime) → `C2` (Carousel + App Overlays/Display) \| `C4` (Specialized Forms) → `C5` (Studio Core) \| `C6` (Studio Kits) → `C7` (Game UI & HUD) | **Completed (Merged to `main`)** | [Component Craft Standards](../component-craft-standards.md), [Language Spec](../fret-language-spec.md) |
| **24** | [24-wave-d14-abstractions.md](./24-wave-d14-abstractions.md) | P0 | Phase 1 (`D14-A` \| `D14-B` \| `D14-C`) → Phase 2 (`D14-D` \| `D14-E` \| `D14-F`) → Phase 3 (`D14-G` + Audit) | **Completed (Merged to `main`)** | [Language Spec](../fret-language-spec.md), [Pkg & ABI Spec](../fret-pkg-abi-spec.md) |
| **23** | [23-fret-v1-cutover.md](./23-fret-v1-cutover.md) | P0 | Wave 1 (`1A` \| `1B`) → `W2` → `W3` → `W4` → `W5` → `W6` → `W7` | **Completed (Merged to `main`)** | [Language Spec](../fret-language-spec.md), [Pkg & ABI Spec](../fret-pkg-abi-spec.md) |

## Historical Baseline (Plans 01–22 — Completed & Archived in Git History)

Plans `01` through `22` (covering the pre-v1 kernel, Taffy/Parley/wgpu/CPU renderers, headless
`BaseRuntime` controls, Studio dock/canvas/inspector/DevTools, official App/Studio/Game registries,
3D HUD showcases, adversarial fuzzing, official website, and post-freeze ratchets) were completed
and merged to `main` prior to the `@fret(1)` `v1.0-final` specification freeze. Their markdown files
were pruned from `docs/plans/` to keep active context crisp and remain preserved
in full in Git history (`git log -- docs/plans/`).
