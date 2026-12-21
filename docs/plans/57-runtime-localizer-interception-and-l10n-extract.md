# Plan 57: Pluggable Runtime `Localizer` Interception, Package `domain` & `fret l10n extract`

- **Priority**: P1
- **Status**: Completed (Merged to `main`; `P57-W1`..`P57-W2`, independent Codex adversarial audit, and audit closure complete)
- **Execution Mode**: Tier A (`P57-W1` || `P57-W2`) -> Audit Closure & Full CI-Parity Gates, strictly capped at `<= 2` concurrent Cargo builds
- **Authoritative Specs**: [Core Contracts](../contracts.md), [Language Spec](../fret-language-spec.md), [Package & Binary ABI Specification](../fret-pkg-abi-spec.md)

## Motivation

Fret's hostless core (`fret-core`, `fret-compiler`, `fret-data`) intentionally keeps zero third-party localization dependencies (`fluent-*` / `intl_*` live strictly in optional `kits/fret-fluent`) and exposes the neutral [`Localizer`](../../crates/fret-data/src/i18n.rs) trait. However, an audit of the `@fret(1)` binary VM reveals three ergonomics gaps that currently make adding new languages (such as `zh-CN` or `ja-JP`) for applications using `@fret_ui/app`, `@fret_ui/studio`, or `@fret_ui/game` harder than it should be:

1. **Runtime `Localizer` Interception Gap**:
   - The `.fretb` `I18nCatalog` section already stores each message group's `key`, ordered argument names, and ordered inline slot names, yet `crates/fret-data/src/runtime/mount/localize.rs` currently skips those fields and only reads `localizer.locale()` to select a compile-time baked locale row without calling `Localizer::format` or `Localizer::format_inline`.
   - As a result, a host supplying a custom `Localizer` (backed by JSON, CSV, game StringTables, ICU4X, or `fret-fluent`) cannot override built-in registry copy (`"Close"`, `"Clear"`, `"No results"`, etc.) into `zh-CN`/`ja-JP`/custom languages without modifying and recompiling the registry packages.
2. **Missing Package `domain` Context**:
   - `L10nRequest::domain` is already part of the public trait contract, yet package origin (`@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, or the host app) is not propagated to `Localizer`, making per-package translation catalogs and key disambiguation unnecessarily awkward.
3. **Missing `fret l10n extract` Workflow**:
   - `fret l10n` currently validates existing `.ftl` catalogs against calls, but cannot export the complete catalog of translatable keys, argument signatures, inline slots, and default reference strings across an application and its imported official component libraries into neutral JSON or FTL templates.

## Non-Goals (Guardrails)

- Keep `crates/` strictly free of `fluent-*` / `intl_*` runtime dependencies; `kits/fret-fluent` remains an optional adapter kit.
- Preserve zero-allocation steady-state localization formatting and `.fretb` binary ABI backward compatibility (or cleanly bump/document without legacy compat forks).
- Never break out-of-the-box zero-config rendering: when no `Localizer` is installed or `Localizer::format` / `format_inline` returns `false`, seamlessly fall back to the compiled `.fretb` default catalog.

## Wave Plan

### `P57-W1`: Runtime `Localizer` Interception, `format_inline` & Package `domain` (`fret-data`, `fret-compiler`, `kits/fret-fluent`)
- Wire `crates/fret-data/src/runtime/mount/localize.rs` to construct a borrowed `L10nRequest` from the `.fretb` `I18nCatalog` entry (`key`, optional `attr`, package `domain`, evaluated named arguments) and call `store.localizer().format(...)` (for plain messages) or `store.localizer().format_inline(...)` (for rich inline messages) BEFORE falling back to the compiled catalog rows.
- Preserve strict `Secret<T>` taint boundaries, reusable scratch buffers (zero steady-state allocations when formatting repeated frames), live locale/revision switching (`Localizer::revision()`), and automatic `PseudoLocalizer` support on the `@fret(1)` binary path.
- Populate `L10nRequest::domain` cleanly with the owning package name (e.g., `"@fret_ui/app"`, `"@fret_ui/studio"`, `"@fret_ui/game"`) and verify `kits/fret-fluent` supports overriding registry keys alongside app keys with clean fallback.
- Add comprehensive end-to-end tests proving a host with a pure-Rust `HashMap`/JSON-style `Localizer` (zero Fluent dependency!) AND a `fret-fluent` `Localizer` can live-translate `@fret_ui/app` / `@fret_ui/studio` / `@fret_ui/game` UIs into `zh-CN` / `ja-JP` / `ar` at runtime without touching any `.fret` or `.ftl` asset in the registry, with clean partial-override fallback to bundled defaults.

### `P57-W2`: `fret l10n extract` CLI (`json` & `ftl`) & Translation Guide (`kits/fret-cli`, `docs/`)
- Extend `fret l10n` with an `extract` subcommand (`fret l10n extract <source.fret|dir> --format json|ftl [--include-deps] [--out <path>]`):
  - Walks the entry application and (with `--include-deps`, default true) all transitively imported packages (`@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, etc.);
  - Emits every reachable `t(...)` key grouped by package `domain`, including argument names, inline slot names, and canonical reference copy in deterministic sorted order;
  - Supports `--format json` (backend-neutral table for custom `Localizer` / game StringTables / TMS pipelines) and `--format ftl` (ready-to-translate Fluent template for `fret-fluent`).
- Document the pluggable localization workflow (both zero-Fluent custom `Localizer` and `fret-fluent` override recipes) in `docs/`.

## Acceptance Gates
- Custom zero-Fluent `Localizer` and `kits/fret-fluent` both live-override `@fret_ui/app` / `@fret_ui/studio` / `@fret_ui/game` copy into `zh-CN` and `ar` (RTL) with partial-key fallback and zero steady-state frame allocations.
- `fret l10n extract --format json` and `--format ftl` produce deterministic, validated catalogs across official registries and sample apps.
- Full CI-parity workspace gates (`fmt`, `clippy`, `rustdoc`, `nextest`, `wasm32`, `check_boundaries.py`, `check_docs.py`) and independent fresh-context adversarial audit closed before push.
