# Plan 50: Fret Tooling Ratchets — Typed Bindgen Workflow, `fret audit-layout`, Static Lints & Cross-Component Stress Gate

- **Status**: Completed (Merged to `main`)
- **Priority**: P0
- **Execution Mode**: Tier A (`P50-W1` || `P50-W2`) -> Tier B (`P50-W3` || `P50-W4`) -> Adversarial Audit & Full CI-Parity Verification
- **Authoritative Specs**: [`@fret(1)` Language Spec](../fret-language-spec.md), [Package & Binary ABI Spec](../fret-pkg-abi-spec.md), [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [AGENTS.md](../../AGENTS.md)

## Goal

Turn recurring real-world application and DCC editor defects into automatic compile-time, lint-time, and headless-audit guardrails across `fret-compiler`, `fret-cli`, `fret-bindgen`, `fret-tooling`, and `fret-host` without altering the frozen `@fret(1)` grammar:

1. **Typed Host <-> `.fret` Contract & Dead-Code Lints**: Elevate `fret-bindgen` into a first-class `build.rs` and CI workflow (paired with multi-file modular `.fret` composition guidance that eliminates Rust-side source string splicing), and add `unused_extern`, `dead_action`, runtime `unseeded_extern` diagnostics, and module dead-code lints (`unused_import`, `dead_skin`, `dead_component`).
2. **Offscreen Layout Audit (`fret audit-layout`) & Overlay/Truncation Guardrails**: Ship `fret audit-layout` wrapping `fret preview --check --oracle` across a multi-resolution × multi-DPI matrix (`1280x800`, `1440x900`, `1920x1080` × `1.0x`, `1.5x`, `2.0x`), add a **Sibling Truncation Collision Oracle** (flagging sibling labels whose truncated visible text collides, e.g., repeated `Power…`), add a narrow single-line container text `truncate`/`max_lines: 1` lint, and add an `overlay_in_pane_surface` lint catching `CommandPalette`, `Modal`, or full-window dismiss backdrops placed inside regular dock pane templates.
3. **List Performance, Design-Token Discipline & A11y Lints**: Add `for_missing_stable_key` (rejecting omitted or index-based keys), `unbounded_scroll_for_loop` (requiring virtualization or explicit bounded-list metadata using existing `@fret(1)` lint/attribute conventions), opt-in Design Token discipline lints (`no_raw_color` exempting `#0000`, `no_raw_font_size`, `no_raw_radius`), and `icon_only_control_missing_a11y_label`.
4. **Scope-Aware Shortcuts, Remote Selection Gate & Cross-Component Stress Suite**: Ship a scope-aware `ShortcutCatalog::conflicts()` analyzer (flagging same-scope collisions while allowing mutually exclusive scopes cleanly), a reusable host `RemoteSelectionGate` helper guarding stale async responses, and a single end-to-end cross-component stress suite exercising all critical seams simultaneously.

## Wave Partition

### Tier A (Disjoint Parallel Waves)

- **`P50-W1` (First-Class `fret-bindgen` Workflow, Host Contract Lints & Module Dead-Code Lints)**:
  - Polish `kits/fret-bindgen` code generation (typed `DataStore` setters/getters, typed `Action` enums, deterministic output, `--check` CI drift mode) and add runnable `build.rs` + modular multi-file `.fret` decomposition recipes to documentation and examples.
  - Add compiler lints in `crates/fret-compiler` for `unused_extern`, `dead_action`, `unused_import`, `dead_skin`, `dead_component`, and shadowed-slot fills (e.g., filling both an outer `face` slot and a shadowed inner default `content` slot), respecting public exports and `fret.toml` entrypoints.
  - Upgrade compiler diagnostics `E412` and `E410`: replace raw hex bitmasks in `E412` (`style capabilities 0x01 exceed the granted set 0x2a`) with human-readable part name, offending property, required capability, granted capability names, and a `related_spans` jump to the `export part` declaration; upgrade `E410` to print the target slot parameter signature and suggest named binder syntax when unambiguous.
  - Fix `docs/fret-language-spec.md` §6 examples (replacing invalid sub-path imports with real package exports and cleanly separating App vs Mod packages) and lock them into an automated compiler test in CI; add an `fret-lsp` code action generating explicit prop and `export part` forwarding declarations for wrapper components without altering frozen `@fret(1)` grammar.
  - Add an opt-in / debug runtime diagnostic in `crates/fret-data` / `crates/fret-host` reporting `unseeded_extern` keys referenced by mounted templates when missing from the host `DataStore` at mount/validate time.

- **`P50-W2` (`fret audit-layout`, Sibling Truncation Collision Oracle, Narrow Single-Line Text Lint & `overlay_in_pane_surface` Lint)**:
  - Add `fret audit-layout` to `kits/fret-cli` (and shared engine in `kits/fret-tooling`) executing headless pure-CPU layout verification across configurable resolution × DPI matrices (defaulting to `1280x800`, `1440x900`, `1920x1080` × `1.0x`, `1.5x`, `2.0x`), checking clip overflow, zero-extent interactive hitboxes, single-line height overflow, and truncation collisions.
  - Implement the **Sibling Truncation Collision Oracle** in `kits/fret-tooling` to detect when two or more visible sibling text nodes truncate to identical rendered strings.
  - Add static compiler lints for dynamic `text(...)` inside narrow single-line bars (`h <= 40dp`) missing `max_lines: 1` or truncation, and `overlay_in_pane_surface` flagging `CommandPalette`, `Modal`, or full-bleed dismiss backdrops authored inside non-overlay pane roots.

### Tier B (Disjoint Parallel Waves After Tier A Merges)

- **`P50-W3` (`for` Stable-Key & Virtualization Lints, Opt-In Design Token Lints & Icon-Only A11y Lint)**:
  - Implement `for_missing_stable_key` (rejecting missing keys and loop-index keys) and `unbounded_scroll_for_loop` (warning when `scroll_view` renders a `for` loop over an `extern` list without virtualization or explicit bounded-list annotation/lint metadata conforming to frozen `@fret(1)` rules).
  - Implement opt-in Design Token discipline lints configurable via `fret.toml` / CLI (`no_raw_color` exempting transparent `#0000`, `no_raw_font_size`, `no_raw_radius`) while keeping existing zero-warning defaults clean for apps opting out.
  - Implement `icon_only_control_missing_a11y_label` catching interactive buttons/toggles lacking visible text descendants and `a11y_label`, and audit official registries so all first-party `@fret_ui/*` packages pass cleanly with zero false positives.

- **`P50-W4` (Scope-Aware `ShortcutCatalog::conflicts()`, `RemoteSelectionGate` Helper & End-to-End Cross-Component Stress Gate)**:
  - Upgrade `ShortcutCatalog::conflicts()` to evaluate shortcut scope overlap so identical chords in mutually exclusive scopes (e.g., distinct document/panel scopes) report zero false positives while same-scope or overlapping-scope collisions are surfaced deterministically.
  - Promote a reusable host `RemoteSelectionGate` helper (generation-stamped async response filter preventing stale query/selection callbacks from clobbering newer user intent) with unit tests and documentation.
  - Add a unified cross-component stress integration test combining 100k-row search, active IME preedit, `Ctrl+A` with exclusions, ungrouping, timeline drop, read-only flip, `100% -> 200%` 180dp RTL scale switch, multi-seat local modal, and exit-animation trigger removal in one repeatable deterministic run.

## Acceptance Criteria

- Every new lint ships with positive, negative, and suppression tests, runs under `fret check --deny-warnings`, and produces zero false positives across all official `@fret_ui/*` registries and first-party examples.
- `fret audit-layout` detects seeded clip overflow, zero-size interactive targets, narrow single-line overflow, and sibling truncation collisions across the default resolution × DPI matrix in pure headless CPU execution.
- `fret-bindgen --check` verifies typed host bindings stay in sync with `.fret` sources in CI, and the end-to-end cross-component stress test passes deterministically under `cargo nextest run`.
- Adversarial Codex P0/P1/P2 audit and full CI-parity verification (Gates 1–4) pass before pushing to `origin/main`.
