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

The default build uses no UI, platform or serialization dependencies. Enable
`serde` for bounded, versioned `application/x-fret-rich-doc+json` clipboard data.

Licensed under MIT or Apache-2.0 at your option.
