# Plan 28: Component Maturity, Remote Selection, Localized A11y & Table Adapter Benchmarks

> **Status**: Completed (All 3 waves `P28-C`, `P28-A`, and `P28-B` audited, visually verified on RTX 4090 GPU, and merged to `main`)
> **Scope**: Harden default App, Studio, and Kit components against the four desktop/engine stress axes — remote data replacement, host rejection, IME composition, and interrupted exit animations — while measuring and optimizing the `fret-table` / `fret-grid` adapter seam on 10k–1M row workloads.

---

## Operating Principles

1. **Measure Before Adding Abstractions.** Benchmark `kits/fret-table` and `kits/fret-grid` across 10k, 100k, and 1M flat and grouped tree rows (Gridloom projection, Fret window assembly, node-pool binding, layout/paint) before introducing borrowed/reusable-buffer window APIs; retain owned snapshots for async consumers.
2. **Single Owner per Ambiguous Input.** Route `Enter` arbitration (IME preedit vs active tag chip vs highlighted option vs creatable item vs form submission) through a small, pure, table-tested decision enum inside `fret-base` without introducing an external state-machine framework or new crates.
3. **Host-Owned Async & Localization, Core Stays Pure.** Keep remote fetching, cancellation, and Fluent locale tables in the host/registries; pass query revisions, structured announcement events, and i18n fallbacks cleanly across `fret-base` without adding Fluent or ambient locale dependencies to `fret-core`.
4. **Byte-for-Byte Mirror & Strict Visual QA.** Mirror every `.fret` edit across `registries/` into `kits/fret-ui-assets/assets/`, pass `parity` + all 15 craft lints at `"deny"`, and visually inspect updated RTX 4090 GPU PNGs before merging.

---

## Wave Roadmap (`P28-C` || `P27-A` | `P27-B` → `P28-A` | `P28-B`)

| Wave | Focus Area | Disjoint File Boundary | Key Deliverables | Status |
| --- | --- | --- | --- | --- |
| **P28-C** | Table & Grid Adapter Benchmarks, Borrowed Window & Compound Selection | `kits/fret-table/**`, `kits/fret-grid/**` | 10k/100k/1M flat & grouped tree-table 4-stage benchmark + allocation baseline (`T10`), reusable-buffer/borrowed window projection API where measured hotspot justifies it, compound variable-height selection/anchor test (`T11`), `fret-grid` cross-cell alloc & marquee/recycle coverage (`T22`) | Completed |
| **P28-A** | Remote Selection, Pure `Enter` Arbiter, Async A11y & Overlay Exit Completion | `crates/fret-base/src/controls/collection/**`, `crates/fret-base/src/controls/layers/**`, `crates/fret-base/src/overlay.rs`, `crates/fret-base/tests/**` | Decoupled selected-tag metadata & query-revision staleness (`T01`–`T06`), pure `EnterDecision` arbiter (`T04`), remote-safe localized live-announcement hook (`T05`), `OpeningId`-keyed read-only overlay exit-completion notification (`T07`, `T08`, `T20`) | Completed |
| **P28-B** | Registry Templates, i18n `a11y_label`, Visual Distinction & Conformance Matrix | `registries/fret-ui-app/**`, `registries/fret-ui-studio/**`, `registries/fret-ui-game/**`, `kits/fret-ui-assets/**`, `kits/fret-test/**` | Native `headless::Combobox` + `TagInput` `RowKey`-matched `selected_items` & authoritative 4-state `loading`/error/retry/empty mutual exclusion (`T01`/`T02`), localized `a11y_label`s across App/Studio/Game (English fallback), App light/dark/HC selected-vs-pressed distinction & >3:1 close-button contrast (`T18`), Menu >4-level depth diagnostic + actionable CommandPalette fallback & recursive Studio ContextMenu (`T15`), Studio `AssetPickerPopover` motion consistency + 35ms reopen matrix (`T08`), compact/125%–150%/2×/RTL/i18n DockTabBar & Game HUD visual polish (`T19`, `T21`) | Completed |

---

## Acceptance Scenarios (`T01`–`T22`)

- **`T01`–`T06` (Remote Selection, Loading & IME Arbitration)**: Paged remote `TagInput` retains visible/removable chips across query pages without polluting option count; empty `loading` / error / retry / 0-result states are visually and semantically distinct; out-of-order `A → B → A` responses (`3, 1, 2`) honor only revision `3`; Chinese IME `Enter` commits preedit only and never double-fires option selection or form submit; same-count different-key replacements re-anchor highlight and announce once in the host locale; host-rejected chip removal restores chip and preserves query/focus.
- **`T07`, `T08`, `T20` (Overlays & Motion Interruption)**: Recycled trigger destruction never traps or steals focus; `Tooltip` / `Popover` / `Menu` / `Drawer` / `Toast` 35ms mid-exit reopen runs continuously across 60Hz, 120Hz, 100ms long frames, and reduced motion with zero stale-layer hit-testing, duplicate announcements, or post-idle redraws; read-only exit-completion notifications are `OpeningId`-scoped so stale exits never clear reopened content.
- **`T10`, `T11`, `T22` (Table & Grid Adapter Scaling)**: Measured 10k/100k/1M row flat and grouped tree-table baselines (alloc counts/bytes, P50/P95/P99, resident/peak memory) across idle, 1px scroll, cross-row scroll, sort, filter, and group toggle; variable-height mid-column selection & anchor preservation across sort/filter/collapse/recycle + `Shift+PageDown`; `fret-grid` cross-cell allocation & resize/marquee/seat-change verification.
- **`T12`–`T19`, `T21` (Desktop, Studio & Game Matrix)**: Multi-select relative scrub cancel/commit/undo (`T12`), HDR ColorPicker invalid-hex recovery (`T13`), multi-seat Chinese IME TreeOutliner rename (`T14`), >4-level dynamic menu depth diagnostic + CommandPalette fallback (`T15`), async form validation recipes (`T16`), DateField leap-day/locale coverage (`T17`), light/dark/HC selected-vs-focus distinction (`T18`), Studio narrow/125%–150%/2×/RTL/i18n overflow & accessibility (`T19`), and multi-seat gamepad/touch HoldAction & Inventory recovery (`T21`).
