# fret-editor-diff

Hostless line comparisons, patch planning and three-way merge for persistent
`fret_editor_core::Rope` snapshots. The default build depends only on the editor
kernel and `unicode-segmentation`. The optional `editor-view` feature adds
removable review projections to existing Fret editors.

```rust
use fret_editor_core::Rope;
use fret_editor_diff::{diff, DiffOptions};

let mut base = Rope::from("old\r\nunchanged\n");
let target = Rope::from("new\nunchanged\n");
let comparison = diff(&base, &target, DiffOptions::default());
let edit = comparison.plan_accept_hunk(comparison.hunks()[0].id, &base, &target).unwrap();
let inverse = base.apply_change_set(&edit).unwrap();
assert_eq!(base, target);
base.apply_change_set(&inverse).unwrap();
```

## Comparison and planning

- Lines include their original CR, LF or CRLF ending. An unterminated final line
  has no synthetic delimiter. All ranges are zero-based and half-open. Hunk and
  conflict ordinals belong to a single comparison.
- Histogram prefers rare common lines. Myers uses two linear frontiers and an
  explicit subdivision stack. Hash matches are verified against the source.
  Ignoring trailing whitespace changes alignment only. Replay stays byte-exact.
- `DiffStepper::step` grants work on the calling thread. Stop at `Finished` or
  drop the stepper to cancel. Units include block scans, diagonal advances,
  line comparisons and grapheme work. A grant is independent of elapsed time.
- Defaults admit 16 million units and 128 MiB. Admission charges the combined
  input length, 512 bytes per logical line for indexing, search and result
  buffers, and retained highlight runs. Shared rope nodes and fixed control
  state are excluded. A global cutoff produces a coarse replayable edit and
  sets `was_truncated()`. A pair above 8 KiB or 512 graphemes skips highlighting
  by default. Pair shaping has a hard 64 KiB segmentation ceiling.
- `DiffHunk::intraline` indexes `DiffDocument::pairs()`. Each pair's ranges
  index `base_spans()` and `target_spans()`. The three flat buffers keep the
  cost of dropping partial results independent of the hunk count.
- `DiffOptions::max_output_bytes` separately limits replacement text across a
  transaction to 128 MiB by default. Use `try_to_change_set` for fallible replay.
  Patch and merge plans return `DiffError::OutputBudgetExceeded` before copying
  replacement text. `to_change_set` panics when its preconditions fail.
- `merge_three_way` groups overlapping edits in ancestor coordinates. Supply
  exactly one decision per conflict to `plan_against_base` or `plan_against_ours`.
  Ambiguous shared insertions and dependent delimiters require an explicit
  decision. A truncated comparison uses whole-file equality for convergence.
  Both concatenation choices preserve the selected bytes verbatim. Use `Custom`
  to add separators. Marker rendering accepts `[ours, base, theirs]` labels.

## Editor integration

`SideBySideDiffCoordinator::attach` installs chrome on the base and target.
Call `prepare_frame` with the input leader and two adjacent, equal-height
viewports. Paint each publication with `EditorView::paint_prepared`. The
coordinator uses the taller intrinsic height of each pair including content
bands. It spends available padding on leading gaps first. The editor journals
changed rows, including offscreen changes. Each reprojection uses visible
paragraph heights without another grant for offscreen chunks. A frame that
cannot settle in four passes returns `AlignmentUnsettled` for retry. Scroll
sync preserves the offset within a group across foreign padding. Truncated
comparisons and alignments exceeding `AlignmentOptions::max_alignment_groups`
(default and ceiling 250,000) use one summary group with at most one end band.
Edits and view closure invalidate execution. Pass the original views to `detach`
even after invalidation to release their extensions.

`UnifiedInlineDiffView::attach` reserves one band per deleted range. It shapes
visible original rows and a small margin on demand, with up to 256 paragraphs
and a 4 MiB cache charge. Current paint data stays pinned through the frame.
Each long deleted line contributes at most 16 grapheme-aligned chunks and
8 KiB of shaped source per projection. Zero-width space runs can skip whole
chunks. Oversized clusters above 4 KiB use an ellipsis. `cache_stats()` reports
both cache residency and current pins. Insert actions move into a separate
control row when they would cover editable text. Truncated comparisons show a summary. Virtual rows follow text
metrics, tab stops, wrapping and horizontal scroll. Only committed target
text participates in input, selection and accessibility.

Route `pointer_down` overlay actions through `action_for`. View identity and
live document revision fence delayed events. Accept plans against the base,
reject against the target. Submit one plan with `HistoryGroupKind::Isolated`
through `apply_change_set_with_outcome` and respect the host settlement result.
Detach before replacing the comparison. Prepare again to publish the restored
geometry. Both projections follow the current editor background by default.
Use `attach_with_theme` to supply a customized `DiffTheme::dark()` or
`DiffTheme::light()` palette.

Set `FRET_DIFF_PNG` to an existing output directory and run
`cargo test -p fret-editor-diff --features editor-view --test render` from the
kits workspace to save the bundled-font CPU captures.

Dual-licensed under MIT or Apache-2.0.
