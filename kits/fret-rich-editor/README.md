# fret-rich-editor

A hostless, virtualized rich text surface for Fret. Text, tables, embedded code and
host widgets share one document, selection and undo history. Supply a text layout
cache and viewport to `RichEditorView::prepare_frame`, then call `paint` with a
reusable draw list. Feed native editing and accessibility through `TextInputTarget`
and `TextA11ySource`. The host owns the clock, window and renderer.

```rust
use fret_core::text::TextLayoutCache;
use fret_render::{DrawList, Rect};
use fret_rich_doc::{Block, BlockKind, DocumentId, RichDocument};
use fret_rich_editor::{RichEditorConfig, RichEditorTheme, RichEditorView};

let blocks = vec![
    Block::new(BlockKind::Heading { level: 1 }, "Meeting notes"),
    Block::new(BlockKind::Paragraph, "Review the release checklist."),
];
let doc = RichDocument::new(DocumentId(1.try_into().unwrap()), Default::default(), blocks)?;
let mut view = RichEditorView::new(doc, RichEditorConfig::default(), RichEditorTheme::light());
let mut fonts = TextLayoutCache::default(); // Register host fonts here.
let mut list = DrawList::new();
view.prepare_frame(Rect::new(0., 0., 640., 480.), &mut fonts);
view.paint(&mut list);
assert!(list.is_balanced());
# Ok::<(), fret_rich_doc::DocError>(())
```

Prepare a new frame after changing content, selection, scroll or theme. Geometry
queries borrow that frame in viewport coordinates. Code blocks share a syntax
budget and up to 16 live editors by default. Additional blocks stay readable as
previews. If promotion is deferred, retry after focus or composition moves.

While composition is active, `queue_or_apply_stream_steps` buffers a bounded
batch. A successful commit or unmark drains the batch after settlement. Losing
focus cancels the mark and drains the queue. New stream input outside composition
first drains any older batch.

Cancellation alone preserves the document revision. The host can synchronize
IME, delete surrounding text and deliver a dependent commit before the native
batch ends. Fret's host bridge then calls `TextInputTarget::finish_input_batch`
automatically. Custom dispatchers should call that hook after the last request
in each batch. Frame preparation and intermediate IME synchronization never
flush the queue. A failed flush leaves the batch available through
`take_pending_stream` and reports the error through `take_stream_error`.

## Authoring

Send ordinary typing through `type_text` and commands through `key`. Use
`insert_text` for literal replacements. Set `markdown_shortcuts` to opt in to
Markdown conversions, or register `RichReaction` implementations with
`add_reaction`. Each accepted plan gets its own undo frame. The default budget
is four plans per gesture. Reactions never process native composition, pasted
fragments, stream updates or history replay.

The slash menu, selection toolbar and block grip expose viewport-local
projections without taking focus. Set `show_authoring_chrome` to paint the
built-in overlays. Route formatting to `toggle_mark`, and drive reordering with
`begin_block_drag`, `update_block_drag` and `finish_block_drag`. Cancel the drag
on capture loss. A custom command returns its identifier from
`execute_slash_command` or `select_slash_command(index)`. Use `take_slash_command`
after keyboard or `apply_companion_sub_action` dispatch.
Mount `companion_semantics` alongside the native text surface, using
`(block_id, sub_id)` as the key within this view. Retire absent keys on each
publication. The host routes link destinations and custom commands.

The default `formats` feature enables rich JSON and sanitized HTML clipboard
interchange and incremental Markdown. Pass a `RichClipboardOffer` to
`paste_clipboard` with the host's decode limits. The minimal build accepts
plain text. Protected content cannot be copied or cut.

Use `begin_markdown_stream` at a sibling gap, feed byte chunks with
`push_markdown_stream_bytes`, then call `finish_markdown_stream` to resolve
references across the entire region. One stream may be active per view. During
native composition, pending Markdown bytes share `max_pending_bytes` with the
step queue. Final publication follows the same native batch boundary. A conflicting queue or
an edit inside the live region returns `StalePatch` before consuming new bytes.
Use `take_pending_stream` to recover queued steps. `is_streaming_markdown`
reports an active parser, and `cancel_markdown_stream` drops deferred bytes
while retaining published content.
