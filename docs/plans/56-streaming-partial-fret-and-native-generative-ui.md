# Plan 56: Streaming Partial `.fret` Compilation & Native Generative UI Reconcile

- **Priority**: P1
- **Status**: Completed (Merged to `main`; `P56-W1`..`P56-W3`, fuzz corpus, independent Codex adversarial audit, and audit closure complete)
- **Execution Mode**: Tier A (`P56-W1` || `P56-W2`) -> Tier B (`P56-W3` + Fuzz & Audit Closure), strictly capped at `<= 2` concurrent Cargo builds
- **Authoritative Specs**: [Language Spec](../fret-language-spec.md), [Core Contracts](../contracts.md), [Architecture](../architecture.md), [Component Craft Standards](../component-craft-standards.md)
- **Reference Inspiration**: OpenAI Engineering, *How we built Intelligent UI in ChatGPT* (`https://openai.com/index/how-we-built-intelligent-ui/`)

## Motivation

Interactive AI/agent applications increasingly need to render rich, stateful UI controls inline with streaming model output rather than static Markdown, token-heavy WebView HTML, or rigid pre-baked cards. Fret already solves the hardest structural problems natively—zero-WebView self-drawn rendering, `#![forbid(unsafe_code)]`, static sandbox/quota admission, `Secret<T>` information-flow safety, and retained state-preserving hot reload—without carrying a JavaScript runtime sandbox.

Closing two focused, strictly orthogonal gaps unlocks **native 120Hz streaming Generative UI** directly on `@fret(1)`:

1. **Streaming Partial `.fret` Auto-Close & Prefix Compilation**:
   - While `fret-syntax` already builds a fault-tolerant CST, `fret-compiler` currently expects a complete module before emitting a `UiBlueprint`.
   - A deterministic, purely declarative streaming prefix sanitizer/auto-closer lets a host feed arbitrary token-by-token `@fret(1)` prefixes as they stream from an LLM: truncating incomplete trailing tokens, unterminated strings, half-written property assignments, or partial `@directive(...)` arguments back to the last complete structural boundary, auto-closing open blocks/calls, and compiling a valid intermediate `UiBlueprint` cleanly.
2. **Anti-Snap-Back Progressive Reconcile**:
   - As streaming chunks arrive and append new nodes, controls rendered earlier in the stream (sliders, checkboxes, switches, tabs, text fields) must remain immediately interactive without ever resetting user-modified local state, losing active pointer drag capture, dropping focus, or disrupting IME preedit ("slider snap-back").
3. **Zero-Props-Polished Defaults & Native Streaming Showcase**:
   - Single-pass LLM generation succeeds when common layout, card, metric, and control primitives look clean with minimal props. Tightening defaults and shipping a runnable native streaming showcase proves the end-to-end architecture without adding any JavaScript execution or syntax forks.

## Non-Goals (Guardrails)

- **Zero JavaScript / JSX / MDX syntax forks**: keep one canonical `@fret(1)` declarative pipeline (`fret-syntax -> fret-compiler -> fret-loader -> fret-data`) with zero Turing-complete script execution.
- **No silent relaxation of static checks on complete files**: streaming prefix completion is an explicit opt-in API (`StreamingCompiler` / `prepare_streaming_prefix`) used for in-progress streams; final committed sources still pass full strict `fret check`.
- Preserve `unsafe_code = "forbid"`, deterministic clocks (no ambient timers in hostless crates), and bounded memory / O(1) style evaluation.

## Wave Plan

### `P56-W1`: Streaming Partial `.fret` Prefix Sanitizer & Incremental Compiler (`fret-syntax`, `fret-compiler`, `fuzz/`)
- Implement a CST-driven, deterministic streaming prefix completion layer (`fret-syntax` + `fret-compiler`):
  - Handles arbitrary UTF-8 / token-boundary prefixes: strips incomplete trailing strings/format interpolations, half-authored named props (`w:`, `gap: 1`, `on click =>`), incomplete expressions, and dangling directives;
  - Auto-closes open `( ... )`, `[ ... ]`, and `{ ... }` blocks in canonical nesting order;
  - Emits structured progress metadata (completed vs open node spans, whether trailing prose/text is still streaming) without panicking on any byte prefix.
- Add exhaustive character-by-character and token-by-token prefix compilation tests across official App/Studio components plus a dedicated `fuzz/` corpus target verifying zero panics and bounded time on adversarial truncated inputs.

### `P56-W2`: Anti-Snap-Back Progressive Reconcile & Mid-Stream Interaction Contracts (`fret-data`, `fret-base`, `fret-core`)
- Add an explicit streaming-friendly reconcile path (`reload_streaming` / progressive reload options) on top of Fret's existing retained `UiTree` / `BaseRuntime` / `DataStore` reload pipeline:
  - Preserves uncontrolled local `state` values, active pointer drag captures (e.g. mid-drag `Slider` / `ScrubNumber`), focus owner, active IME preedit, and scroll offsets when streaming updates append siblings, grow streaming `text(...)` leaves, or materialize previously omitted props;
  - Suppresses spurious enter-animation replays on already-mounted nodes while cleanly playing enter animations only on newly materialized streaming nodes;
  - Keeps idle wake demand `WakeDemand::Parked` once a stream completes and settles.
- Add adversarial mid-stream interaction tests: drag a `Slider` across 20 streamed token chunks -> verify zero snap-back, uninterrupted capture, monotonic receipts, and intact focus/A11y tree.

### `P56-W3`: Polished-Default Generative UI Cards, AI Token-Budget Audit & Native Streaming Showcase (`registries/fret-ui-app`, `crates/fret-host/examples/`, `kits/fret-cli`)
- Audit and polish zero-prop / minimal-prop defaults on high-frequency generative UI patterns (cards, metric tiles, comparison rows, interactive sliders/toggles, inline prose + controls) and add a streaming generative UI benchmark task to `zero_shot_ai_eval`.
- Build a runnable native example (`crates/fret-host/examples/streaming_ui/`) that replays simulated LLM token-by-token `.fret` streams (e.g., an interactive multi-city comparison + live mortgage/unit slider calculator rendered inline with rich prose) at 30–60 tokens/sec with zero WebViews, verified mid-stream drag interaction, and explicit reference attribution (`https://openai.com/index/how-we-built-intelligent-ui/`).

## Acceptance Gates
- Byte-prefix and token-prefix compilation suite passes with zero panics across official registry components and `fuzz/` corpus.
- Mid-stream interaction tests prove 0 slider/toggle/input snap-back, preserved focus/IME/drag capture, and parked wake demand after stream completion.
- Native `streaming_ui` example compiles, passes headless verification frames with visual PNG inspection via `read_file`, and keeps zero-WebView deterministic safety intact.
- Full CI-parity workspace gates (`fmt`, `clippy`, `rustdoc`, `nextest`, `wasm32`, `ffi`/`bevy`/`wasm-demos`, `check_boundaries.py`, `check_docs.py`) and independent fresh-context adversarial audit closed before push.
