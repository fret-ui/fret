# fret-editor-core

Headless text editing for hosts that own input, scheduling and rendering.

## Overview

- `EditorStore` shares a persistent `Rope` across views. Each `ViewKey` has independent selections, folds and IME composition. Use `EditorDocument` for one standalone view.
- Submit edits in UTF-8 byte coordinates with a host-supplied timestamp. Standalone documents record local undo. Host-settled documents publish canonical edits after approval.
- Run `SearchStepper` and `SyntaxStepper` against immutable snapshots with a caller-supplied `StepBudget`. Use document revisions to identify stale results.
