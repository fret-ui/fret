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
