# fret-editor-lsp

A transport-agnostic, WASM-compatible Language Server Protocol 3.17 bridge for
`fret-editor-core`. The default feature set contains only the editor kernel and
wire-format dependencies. The optional `editor-view` feature adds projection
helpers for `fret-editor`.

The crate intentionally contains no runtime, filesystem, process, or async
executor integration. Hosts own transport, scheduling, and native UI policy.

## Host integration

1. Start `LspClientState::initialize`. Drain `take_outbound` in order and use
   `encode_frame` for byte streams. Capture `connection_gen()` once for each
   transport at initialization. Pass that captured value to `receive` with the
   authoritative `EditorStore`, even if the connection has since changed.
   Use `LspFramer::feed` and drain `next_message` before feeding the remainder
   to bound receive memory independently of transport chunk size.
2. After `Initialized`, call `did_open` for each document. Forward committed
   `StoreDelta` values to `did_change`, including undo and redo. A missed
   transition or a CRLF seam uses a complete replacement. Ordinary incremental
   edits use descending UTF-16 ranges from the previous snapshot.
   `EditorStore::observe` sees each commit synchronously, including reactor
   follow-ups. Forward each delta there when possible. If the dispatch or
   batch receipt is already behind the store, call
   `resync_from_store(uri.as_str(), &store)` for each affected document after
   dispatch returns. This sends the final text as one full change when sync
   is enabled. With sync disabled, divergent text remains out of sync.
3. Pass method-specific fields to `request` in last-synchronized coordinates.
   The client supplies document identity and semantic delta IDs. Check
   `ResyncRequired` and reissue the indicated request after synchronization.
   Diagnostics are server publications and refresh on the next publication.
4. Keep the response context with any deferred rename or code action. Use
   `apply_response_edit` when the user accepts it. Use `apply_workspace_edit`
   for immediate edits on the current workspace. Forward each committed batch
   outcome to the corresponding open document. File operations stay in the host.
5. With `editor-view`, apply diagnostics, hints, completions and scope headers
   to a synchronized view. Keep the `CodeLensHandle` returned by
   `CodeLensLayer::install`. Resolve each action through `handle.command` and
   remove `handle.layer()` before replacing lenses. Call `did_close` before shutdown.
   The successful shutdown response queues `exit` for the transport.

## Snapshot and retention rules

A URI's version increases on every open and every transmitted content change
within a connection. An equivalent local commit preserves the wire version.
With change synchronization disabled, divergent local text blocks document
requests and workspace edits until the text matches again or the host reopens
it. The host must provide the initial server content when `openClose` is off.

Versionless diagnostics are accepted only during the first uninterrupted open
of that URI on the connection. After a reopen or `invalidate_provider`, even an
empty versionless publication could belong to an earlier session. The client
therefore ignores all versionless diagnostics for that URI until reconnect.
Invalidation also fences the current version until the next transmitted change
or reopen. A versioned publication must match the current wire version.

One request per URI and channel can remain pending. A replacement queues
`$/cancelRequest` before its request. `LspClientConfig` defaults to 64 pending
requests and 64 MiB of logical snapshots and workspace identity stamps.
`PendingLimit` leaves existing requests intact. Drain outbound messages after
each operation, including explicit cancellation.

`CompletionBatch` retains a prefix of at most 1,024 candidates and 8 MiB of
raw strings and object keys, with at most 131,072 JSON values. `completion_session` validates its snapshot before opening the
menu. It defaults to `CompletionInsertMode::Replace`. Choose `Insert` with
`with_insert_mode` to keep the suffix. Only the accepted snippet expands.
Supply a strict UTF-16 `position` with each completion request. Keep the
client alive. Both menu installation and acceptance require one collapsed
caret at the request position in the original store, document and revision.
A new request, provider invalidation, close or shutdown revokes the menu.
The parser handles numbered stops, choices, mirrors and variable defaults.
Unbound variables expand to empty text. Regex transforms reject the commit.
The client advertises `snippetSupport: false` because LSP offers no way to
negotiate this subset separately.
A stale response requires a fresh request.
