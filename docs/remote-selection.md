# Remote selection and pre-publish validation

Editable collection controls (`combobox`, `autocomplete`, `command_palette`) can be backed by
asynchronous or remote searches. For declarative remote pages, bind `results_revision` (starting at
`0`), `loading`, `error`, and (for multi-select comboboxes) `selected_items` alongside the candidate
rows, with `local_filter: false` when the host owns filtering. For virtual/imperative rows, deliver
pages through `BaseRuntime::set_collection_results`.

See the runnable reference implementation in
[remote_selection.rs](../crates/fret-base/examples/remote_selection.rs)
(`cargo run -p fret-base --example remote_selection`).

## Why `stale_delivery` exists in `fret-base`

Declarative bindings live in `DataStore`, outside the collection controller. If a host writes a late
or mismatched `results_revision` together with new candidate rows, the controller cannot trust the
currently bound option DOM nodes—the host may have reused an identical `RowKey` with a different
label, disabled flag, or permission.

When `RemoteResults::configure` observes a `results_revision` that does not match
`Collection::query_revision()`, it sets `stale_delivery` instead of exposing the mismatched rows:

- All mounted declarative `option` slots are hidden and detached from pointer focus and semantics.
- The controller keeps the previously accepted logical model and selection intact.
- `Collection::loading()` reports `true`, suspending activation and result announcements until a
  matching batch is published.

This guard prevents users from activating stale or mislabelled declarative rows. Because the host
already overwrote the declarative row list, `stale_delivery` cannot resurrect the old rows—hosts
must validate responses **before** mutating `DataStore`.

## Canonical pre-publish validation pattern

Validate every remote completion at the host publication seam before writing any candidate binding
or calling `set_collection_results`:

1. **Snapshot a request token at dispatch.** Capture:
   - control identity (`ControlId` or its live occupant),
   - document or target instance identifier,
   - committed `Collection::query_revision()` (preedit does not advance this token),
   - a monotonically increasing request sequence number `seq`.
2. **Bump `seq` on retries of the identical query.** A retry keeps the same committed
   `query_revision`, so `seq` distinguishes the retry from an earlier in-flight attempt or a
   duplicate response. Each request accepts at most one terminal response; consume (`take()`) the
   active request token upon accepting a terminal response so a duplicate delivery carrying the
   exact same `(control, document, query_revision, seq)` is rejected before mutating `DataStore`
   (a retry mints a new `seq`).
3. **Reject mismatches before writing.** When a response arrives, compare its token against the
   currently active control, document instance, committed `query_revision`, and latest `seq`. Drop
   stale, duplicate, or foreign responses without touching `DataStore` or calling
   `set_collection_results`. In an `A -> B -> A` sequence (revisions 1, 2, 3), delivering 3 first
   and rejecting late 1 and 2 keeps revision 3 painted, highlighted, and activatable with
   `loading() == false`.
4. **Publish all response fields in one batch.** When a response is accepted, write the candidate
   rows, `results_revision`, `loading`, and `error` together in the same `DataStore` update and
   flush once.
5. **Keep selected-item metadata in the selection model.** Candidate pages are transient search
   views. Own `id`, `label`, `removable`, `disabled`, and `reason` for currently selected tags in
   the host selection model and project them through `selected_items` (never overwritten or
   stripped of removal denials by a candidate page response). Withdrawing a record clears its label
   without revoking an explicit `removable: false` denial until the host restores permission or
   removes the selection.

## Out-of-order early-revision boundary

Hosts must **not** deliver a declarative response whose `results_revision` is ahead of the control's
current `query_revision`.

To avoid mistaking re-evaluation of an unrelated binding for a new delivery, `fret-base` records a
rejected early response solely by `(revision, ordered_keys)`—not by a separate delivery identity. If
a host delivers revision `2` with key `[shared]` and label `"Early"` while `query_revision` is `1`,
and later advances the query to revision `2` and delivers `[shared]` with a different label
`"Corrected"`, the controller sees the same `(2, [shared])` pair and keeps `stale_delivery` set
until either the revision or the ordered key set changes.

Only publish responses whose `results_revision` equals the current committed `query_revision`.

## IME preedit and announcements

While an editable collection has an active IME marked range (`UiTree::marked_range_utf16` is
`Some`), polite accessibility announcements for settled results and load failures are deferred.
Ending preedit via an empty `ImePreedit` (or Escape cancellation) queues settlement for the next
publication rather than announcing immediately:

- If a `TextCommit` arrives in the same batch before publication, the committed `query_revision`
  advances and supersedes the previous query's deferred announcement.
- If publication runs first (cross-frame clear), the still-current result or failure announces
  exactly once, and already-announced outcomes are not repeated.
- Closing the popup, clearing the error, starting a newer query, or unmounting the control clears
  any pending deferred failure or announcement entry.
