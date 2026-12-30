# fret-rich-doc

A hostless Rust kernel for structured text, nested blocks, tables and embedded
source code. `RichDocument` publishes immutable snapshots and owns one bounded
undo history. A failed transaction leaves the document and history unchanged.

```rust
use fret_rich_doc::{Block, DocumentId, DocumentSchema, ParentId, RichDocument, Step};
use std::num::NonZeroU64;

let mut doc = RichDocument::new(DocumentId(NonZeroU64::MIN), DocumentSchema::default(), vec![Block::default()])?;
let paragraph = doc.state().child(ParentId::Root, 0).unwrap();
let before = doc.snapshot();
doc.apply(Step::text(paragraph, 0..0, "Hello"))?;
assert_eq!(before.native_utf8_len(), 0);
assert_eq!(doc.state().native_text().to_string(), "Hello");
# Ok::<(), fret_rich_doc::DocError>(())
```

Structural ranks include folded descendants. Virtual rows share a single row
across table cells. Native text joins visible editable fragments with LF and
represents atomic blocks with U+FFFC. Public editing offsets are UTF-8 byte
boundaries between graphemes, with logical offsets 0 and 1 on atomic blocks.

`DocState::export_blocks` preserves structural content without identities.
`DocState::extract_selection` returns inline content, closed structural blocks,
or a cross-block text fragment. `DocSlice::open_edges` identifies text bodies
that can merge with the destination. Native clipboard envelopes use version 1
for closed and inline slices and version 2 for fragments with edge metadata.
A partial grid retains the bounding rectangle. `DocSlice::plain_text` skips
unselected padding cells and keeps selected empty cells in every build.

## Optional formats

The default build uses no UI, platform, parser or serialization dependencies.
All decoders share `DecodeLimits` for input bytes, block count and depth.

| Feature | Interchange |
| --- | --- |
| `serde` | Lossless, versioned `application/x-fret-rich-doc+json` via `DocSlice::encode` and `DocSlice::decode`. |
| `html` | Dependency-free HTML fragment import and escaped export with allowlisted links and styling. |
| `markdown` | CommonMark with tables, task lists and strikethrough. |
| `stream` | Incremental Markdown previews and authoritative replacement. Enables `markdown`. |

HTML and Markdown are presentation formats. They omit opaque host payloads and
replace inline objects with U+FFFD. For both formats a single imported paragraph
becomes an inline slice. Tables that cannot fit the configured depth become
paragraphs in cell order.

`StreamRegion::push_bytes` accepts arbitrary UTF-8 splits. `StreamPreview::blocks`
borrows the current preview. It can lag behind the input while a tail grows.
Byte limits apply on every push. The last valid preview survives speculative
parse failures until the authoritative `finish` enforces the block budget.
Skip reconciliation for `StreamChange::Unchanged`, updating the stable boundary.
Apply `StreamPreview::code_append` when available or use `StreamRegion::reconcile_steps`
with the live sibling IDs and `HistoryPolicy::Skip`. Call `finish` once and reconcile
the entire region again, including any stable preview prefix, so late reference
links and block boundaries resolve against the full source.

Licensed under MIT or Apache-2.0 at your option.
