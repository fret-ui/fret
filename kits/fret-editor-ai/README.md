# fret-editor-ai

Stream proposed edits into a single Fret editor document. The default build
uses the editor kernel and structural diff engine. The host owns transport,
model selection, scheduling and settlement.

## Streaming edits

1. Create `AiEditSession::new` with a unique `AiSessionId`, the owning store,
   a document key and `AiSessionLimits`. This captures the request snapshot.
2. Call `apply_packet` with `BeginHunk` before any other packet for each ID.
   Provide half-open UTF-8 byte coordinates and the exact original bytes.
   Neither endpoint may split CRLF. Use `apply_packet_at` for another retained
   request snapshot. The revision log verifies identity and reachability.
3. Number packets consecutively within each hunk. Reserve `u64::MAX`
   for `FinishHunk` or `CancelHunk`.
   Exact replays have no effect. A full reorder queue can be retried after
   delivering missing packets. A malformed queued successor stops draining at
   that ordinal. Earlier valid packets remain applied.
4. `FinishHunk` sets `NoOp` for byte-identical replacements, including empty
   insertions. Other edits cache a budgeted comparison. Call `reconcile` after
   document changes and host receipts. Any intervening touch blocks automatic
   acceptance.
   Citations keep their raw span across a temporary CRLF split. Orphaned
   citations retain their metadata.
5. Submit with `accept_hunk` or `accept_all`. Both return the complete editor
   `TransactionOutcome`. A proposal remains pending until the host settles it.
   Only exact matches in the published change set become `Accepted`, including
   when a follow-up fails. Omitted edits remain eligible if their anchors still
   verify. A rewritten span requires conflict review.

Limits count unique packet payload bytes, including queued and applied packets.
A separate packet count bounds empty messages. Snapshots share persistent rope
nodes. Each finished comparison has independent `DiffOptions` limits. Drop the
session to release its replay ledger and retained snapshots.

## Optional editor view

Enable `editor-view` and attach `GhostDiffSession` to an existing `EditorView`.
Call `sync` after reconciliation and before `prepare_frame`. Only the editor
owns committed text, selection, input projections and undo. Mid-line edits
appear beside the original bytes when both endpoints fall on extended grapheme
boundaries and each side fits within 256 UTF-8 bytes and 512 expanded columns.
Other edits use one band per hunk with a status header. Acceptance always uses
the complete replacement at the verified byte coordinates.

Virtual rows follow the editor font, paragraph direction, tab stops, wrapping
and horizontal offset. A row that exceeds the 2 KiB presentation budget ends
in an ellipsis. Wrapped rows start at the editor's default line height. The
view measures visible rows first and spends up to 16 remaining offscreen
measurements per frame across layers. Honor `wake_demand` while estimates
settle. Setting `max_off_viewport_measurements_per_frame` to zero disables
background measurement. Use `detach` for immediate removal. Dropped
registrations retire at the next layout.

For a retained prompt, open `InlinePromptSession`, compile
`INLINE_PROMPT_FRET_BLUEPRINT` and mount `InlinePrompt` with the editor's parent
as `BundleMountOptions::parent`. Set the optional `light` parameter to match the
editor. Position the mount root using `handle().content_rect(view.snapshot())`.
Publish draft writes before suspending the sibling with `set_control_hidden`
when no rectangle is available. Route composition and scrolling to the `draft`
node first. Forward each remaining axis of `controller_delta()` to the editor
when the prompt consumes only part of a wheel or trackpad sample. Dispatch
header actions through `resolve_hit` and unmount the bundle when closing the
reservation. Restore eligible parent focus.
