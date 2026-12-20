# Plan 54: Cargo/Clippy-Grade `fret check` Lint Engine, Official Component Completeness Matrix & Core God-File Modularization

- **Priority**: P0
- **Status**: Planned (Queued directly after Plan 53)
- **Execution Mode**: Tier A (`P54-W1` || `P54-W2`) -> Tier B (`P54-W3` || `P54-W4` + Audit Closure), strictly capped at `<= 2` concurrent Cargo builds
- **Authoritative Specs**: [Language Spec](../fret-language-spec.md), [Pkg & ABI Spec](../fret-pkg-abi-spec.md), [Component Craft Standards](../component-craft-standards.md), [Core Contracts](../contracts.md), [Architecture](../architecture.md)

## Motivation

Plans 50–53 clean up existing component, optical-centering, localization, virtualization, and engine debt. To prevent duplicate hand-rolled controls, unwired capabilities, hardcoded tokens/copy, or dependency drift from creeping back, Fret needs Cargo/Clippy-grade lint ergonomics and mechanical completeness ratchets that fail CI automatically on every future change ("Fix Once, Ratchet Forever"):

1. **Cargo/Clippy-parity `fret check` / `fret lint` CLI & rule suite**:
   - `fret-compiler` already implements `[lints]` with `LintGroup`, `LintLevel::{Allow, Warn, Deny, Forbid}`, and Cargo `priority` ordering, but lacks CLI level overrides (`-W` / `-A` / `-D` / `-F <rule|group>`), rule discovery (`fret check --list-lints` and `--explain <rule>`), unknown/redundant lint warnings, and component-craft anti-bypass lints (`no_raw_duration`, `no_raw_interactive_shell`, `no_hardcoded_builtin_copy`, `redundant_high_contrast_param`, `non_square_icon_button`, `raw_scrim_boilerplate`).
2. **Bidirectional Official Component Completeness Matrix**:
   - While all 48 `ControlKind` variants in `fret-base` are wired, exported registry components lack an automated reflection-driven 7-dimension smoke matrix verifying keyboard focus/activation, hover/pressed/disabled states, all themes (`light`/`dark`/`pine_light`/`high_contrast`), all densities (`compact`/`regular`/`comfortable`), `1x`/`2x` text scaling, RTL mirroring, and A11y/i18n coverage.
3. **Boundary Ratchets & Core God-File Modularization**:
   - `tools/check_boundaries.py` can permanently lock out cross-registry duplicate control shells, `[workspace.dependencies]` drift, pre-release `legacy_*` symbols, and blocking `Drop::join()` patterns.
   - Splitting the largest 3,000+ prod-LOC Rust god-files (`form.rs`, `motion.rs`, `layout.rs`, `redraw.rs`) and 800–990L Studio `.fret` monoliths along clean state-machine seams improves reviewability, incremental compile times, and bug locality.

## Wave Plan

### `P54-W1`: Cargo/Clippy-Grade `fret check` / `fret lint` Infrastructure & Anti-Bypass Lint Rules (`crates/fret-compiler`, `kits/fret-cli`, `crates/fret-lsp`)
- Add Cargo/rustc-compatible CLI lint controls to `fret check` (and alias `fret lint`):
  - `-A` / `--allow`, `-W` / `--warn`, `-D` / `--deny`, `-F` / `--forbid <rule|group>` CLI overrides respecting `forbid` immutability and priority order;
  - `--list-lints` (grouped table with default level and summary) and `--explain <rule>` (human-readable rationale, bad/good `@fret(1)` snippets, and fix guidance);
  - Unknown-lint and redundant-override diagnostics (`unknown_lint` / `useless_lint_override`), plus machine-readable JSON/SARIF rule URLs and fix hints.
- Implement new high-signal anti-bypass & craft lint rules in `BUILTIN_LINT_RULES`:
  - `no_raw_duration` (opt-in / `deny` on official registries): flags literal `duration: 80ms`/`120ms` outside `@theme` token definitions;
  - `no_raw_interactive_shell` (opt-in / `warn` on official registries): flags raw `button(` or `row`/`col`/`frame` with `on click =>` inside non-primitive composite components bypassing `Button`/`IconButton`/`headless::*`;
  - `no_hardcoded_builtin_copy` (opt-in / `warn` on official registries): flags hardcoded English default UI/a11y string literals in official library components bypassing `t(...)`;
  - `redundant_high_contrast_param`: flags component/skin `high_contrast: Bool` plumbing duplicating `$AppTokens.contrast.high` / `$env.prefers_high_contrast`;
  - `non_square_icon_button`: flags icon-only buttons overriding only one of `w`/`h` without matching the other axis.
- Enable the applicable lint profile cleanly in official registry `fret.toml` manifests (`registries/{fret-ui-app,fret-ui-studio,fret-ui-game,recipes/hud}`) and mirror into `kits/fret-ui-assets/assets/`.

### `P54-W2`: Bidirectional Official Component Completeness Matrix & Extended Optical Geometry Oracle (`kits/fret-ui-assets`, `kits/fret-tooling`)
- Build an automated registry completeness matrix sweeping every exported component in `@fret_ui/app`, `@fret_ui/studio`, and `@fret_ui/game` across 7 dimensions:
  1. Keyboard focus + activation + focus ring visibility,
  2. Pointer hover / pressed / disabled transitions,
  3. All official themes (`light`, `dark`, `pine_light`, `high_contrast`),
  4. All 3 density tiers (`compact`, `regular`, `comfortable`),
  5. `1.0x` and `2.0x` accessibility text scale (zero clip/overlap),
  6. LTR and RTL geometry mirroring,
  7. Non-empty A11y role/name and live locale switching (`en` -> `de` -> `ar`).
- Extend the optical vertical/horizontal centering, square icon-button, sibling footer button balance, and nested circle parity checks from `P51-W5` to cover Studio and Game registries as well.

### `P54-W3`: Mechanical Architecture Boundary Ratchets (`tools/check_boundaries.py`, `tools/test_check_boundaries.py`)
- Add permanent CI ratchets in `tools/check_boundaries.py` with unit coverage in `tools/test_check_boundaries.py`:
  - Cross-registry SSOT check preventing re-introduction of duplicated App/Studio interactive shells;
  - Workspace dependency inheritance drift check enforcing `[workspace.dependencies]` alignment across workspace manifests;
  - Pre-release `legacy_*` guard and `fret-host` blocking `Drop::join()` / silent `.lock().ok()` hygiene guard.

### `P54-W4`: Boy-Scout Modularization of Top God-Files (`crates/fret-base`, `crates/fret-core`, `registries/fret-ui-studio`)
- Split the top maintainability hotspots along clean state-machine seams with zero public API breakage and zero runtime overhead:
  - `crates/fret-base/src/controls/form.rs` (4,234 LOC) -> cohesive submodules (`field`, `validation`, `submission`, `picker` seams);
  - `crates/fret-core/src/behaviors/motion.rs` (4,165 LOC) -> cohesive submodules (`spring`, `timeline`, `transition`, `flip` seams);
  - Top 900+ LOC Studio `.fret` monoliths (`workbench_inspector.fret`, `timeline_editor.fret`, `log_console.fret`) -> internal package-private helper modules mirrored byte-for-byte into `kits/fret-ui-assets/assets/`.

## Acceptance Gates
- `fret check --list-lints`, `fret check --explain <rule>`, and `-D`/`-W`/`-A`/`-F` CLI matrix tests green.
- Official registries pass `fret check --deny-warnings` under their upgraded `[lints]` profiles, byte-for-byte mirrored (`parity` green).
- Full 7-dimension official component completeness matrix, optical geometry oracle, and real-GPU `gpu_goldens` green.
- `python3 tools/check_boundaries.py`, `python3 -m unittest tools/test_check_boundaries.py`, `python3 tools/check_docs.py`, and full workspace `fmt`/`clippy`/`nextest`/`rustdoc` gates green.
- Independent fresh-context Codex adversarial audit with all confirmed P0/P1 and high-value P2 findings closed.
