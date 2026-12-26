# Plan 90 — `kits/fret-editor` Ergonomics & `@fret_ui/studio` `CodeEditor*` Compound Primitives

**Status:** Completed (Merged to `main`)  
**Specs:** [Core Contracts](../contracts.md), [Architecture](../architecture.md), [ADR-0027](../adr/0027-compound-primitives-over-frozen-v1.md), [Component Craft Standards](../component-craft-standards.md), [Studio Visual Checklist](../studio-visual-checklist.md)

## Goal

Complete the ergonomic editing layer in `kits/fret-editor` (folding, incremental streaming highlighting, case/whole-word search & replace, bracket matching, auto-closing pairs, and indentation commands) with zero external dependencies and `#![forbid(unsafe_code)]`, and expose a composable 12-primitive `@fret_ui/studio` `CodeEditor*` family with unbroken gutter geometry, Zed/VS Code two-anchor status bar layout, and RTX 4090 GPU pixel proof across Dark, Light, High Contrast, and RTL 2× narrow viewports.

## Shipped Deliverables

1. **`kits/fret-editor` Ergonomics Engine (`fold.rs`, `syntax.rs`, `search.rs`, `ergonomics.rs`, `viewport.rs`, `change.rs`, `selection.rs`, `range_set.rs`)**:
   - **Code Folding (`FoldState`)**: In-place fold toggles, `ChangeDesc` remapping preserving surviving visible lines across fold-header/body deletions, and `0 B` steady-state virtual-viewport skipping over folded ranges (`100k`-line scroll verified).
   - **Incremental Streaming Syntax Highlighting (`SyntaxHighlighter`)**: Bounded-work state convergence across multi-hunk CRLF edits, nested format strings and generic brackets, atomic long-grapheme cluster streaming, and zero-allocation incremental invalidation.
   - **Search & Replace (`SearchSession`)**: Scan-origin-independent whole-word / case-sensitive / literal matching, `O(N)` `build_replace_all` even for empty deletions, and `ChangeSet` integration.
   - **Editor Ergonomics (`ergonomics.rs`)**: Bracket pair matching ignoring strings/comments, combining-closer/escape-aware auto-closing pairs, indent/outdent/newline continuation, and atomic multi-cursor grapheme edits.
2. **`@fret_ui/studio` `CodeEditor*` Compound Family (12 Exported Primitives)**:
   - `CodeEditorRoot`, `CodeEditorHeader`, `CodeEditorFindBar`, `CodeEditorBody`, `CodeEditorViewport`, `CodeEditorLine`, `CodeEditorGutter`, `CodeEditorLineNumber`, `CodeEditorFoldToggle`, `CodeEditorDiagnosticRow`, `CodeEditorMinimap`, and `CodeEditorStatusBar` (`registries/fret-ui-studio/src/components/compound/code_editor.fret`, mirrored into `kits/fret-ui-assets/assets/`, with `en`/`de`/`fr` Fluent locales).
   - Stretch two-column `CodeEditorLine` with first-line vertical-center alignment between line numbers, `CodeEditorFoldToggle` (`14dp` chevron), and wrapped code at both `1×` and `2×` text scales, plus a `1px` unbroken gutter divider across wraps and inline diagnostics.
   - Zed/VS Code-style two-anchor `CodeEditorStatusBar` (`density.status = 24dp`, `font.size_sm`, left iconified diagnostics + context `slot`, right cursor telemetry / encoding / EOL / language + `slot trailing`, graceful narrow wrapping).
   - Dedicated `studio.code-editor` story (`registries/stories/src/studio/code_editor.fret`), `studio_matrix` coverage, `craft_oracle/code_editor.rs` behavioral/geometry/WCAG-contrast ratchets, and `gpu_goldens/code_editor.rs` RTX 4090 unbroken-divider pixel oracle.

## Verification

- Fresh-context Codex adversarial audit resolved all accepted `kits/fret-editor` and `@fret_ui/studio` findings with regression tests (while keeping `crates/fret-base` strictly limited to interactive controls).
- Verified `fret-editor` (80/80), `craft_oracle::code_editor` (5/5 including DrawList WCAG contrast, fold chevron vertical alignment at `1×`/`2×`, and two-anchor status bar split), `gpu_goldens::code_editor` on RTX 4090 Vulkan across all 4 captures, `parity`, `studio_matrix`, `registry_studio`, `registry_stories`, dual Clippy `-D warnings`, `wasm32-unknown-unknown`, `tools/check_boundaries.py`, and `tools/check_docs.py`.
