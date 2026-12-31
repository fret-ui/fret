#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub use fret_editor_core::{ChangeDesc, ChangeSet, MapAssoc, Rope, TextEdit, VisualAffinity};
use smallvec::SmallVec;
pub use smol_str::SmolStr;
use std::{num::NonZeroU64, ops::Range, sync::Arc};
#[cfg(feature = "serde")]
mod clipboard;
mod edit;
mod history;
mod index;
mod inline;
mod mapping;
mod selection;
mod tree;
pub use edit::*;
pub use history::*;
pub use inline::*;
pub use mapping::*;
pub use selection::*;
pub use tree::*;

/// Lossless clipboard representation shared by Fret hosts.
pub const FRET_RICH_DOC_MIME: &str = "application/x-fret-rich-doc+json";
/// Resource ceilings applied before publishing decoded content.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct DecodeLimits {
    /// Maximum wire bytes.
    pub max_bytes: usize,
    /// Maximum number of structural records.
    pub max_blocks: usize,
    /// Maximum distance from the root.
    pub max_depth: u16,
}
impl Default for DecodeLimits {
    fn default() -> Self {
        Self {
            max_bytes: 4 * 1024 * 1024,
            max_blocks: 10000,
            max_depth: 16,
        }
    }
}

impl DecodeLimits {
    const UNBOUNDED: Self = Self {
        max_bytes: usize::MAX,
        max_blocks: usize::MAX,
        max_depth: 64,
    };
}

macro_rules! identifier {
    ($name:ident,$description:literal) => {
        #[doc=$description]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub NonZeroU64);
        impl $name {
            /// Numeric identity, scoped to its allocator.
            pub fn get(self) -> u64 {
                self.0.get()
            }
        }
    };
}
identifier!(DocumentId, "Host-assigned document identity.");
identifier!(SchemaId, "Identity of the schema governing a document.");
identifier!(RichBlockId, "Stable identity of a structural block.");
identifier!(PageId, "Stable logical identity of a sibling page.");

/// Owner of a sibling list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParentId {
    /// Top-level flow.
    Root,
    /// Children of this block.
    Block(RichBlockId),
}
/// A failed candidate is always discarded in its entirety.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DocError {
    /// A counter or summary would overflow.
    #[error("document capacity exhausted")]
    CapacityExhausted,
    /// Incompatible block types, payloads or child lists.
    #[error("invalid document structure")]
    Schema,
    /// A subtree would exceed the configured depth.
    #[error("depth limit exceeded")]
    Depth,
    /// A position is outside the document or splits a grapheme.
    #[error("invalid editing boundary")]
    InvalidBoundary,
    /// The requested identity is detached.
    #[error("missing block")]
    MissingBlock,
    /// A materialized patch belongs to another base.
    #[error("stale document patch")]
    StalePatch,
    /// Malformed, unsupported or oversized clipboard data.
    #[error("invalid clipboard envelope")]
    Clipboard,
}
use DocError::{CapacityExhausted, InvalidBoundary, MissingBlock, Schema};
type Result<T> = std::result::Result<T, DocError>;
fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b).ok_or(CapacityExhausted)
}

/// Block semantics and type-specific attributes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub enum BlockKind {
    /// Plain rich text.
    #[default]
    Paragraph,
    /// Section header.
    Heading {
        /// One through six.
        level: u8,
    },
    /// Unordered list entry.
    BulletListItem,
    /// Numbered list entry.
    OrderedListItem {
        /// One-based starting ordinal.
        start: u32,
    },
    /// Checklist entry.
    TaskListItem {
        /// Whether the task is complete.
        checked: bool,
    },
    /// Foldable flow.
    Toggle {
        /// Whether descendants are hidden.
        collapsed: bool,
    },
    /// Quoted flow.
    Quote,
    /// Highlighted flow.
    Callout {
        /// Semantic tone.
        tone: String,
        /// Host icon key.
        icon: String,
    },
    /// Plain source backed by a shared rope.
    CodeBlock {
        /// Language identifier.
        language: String,
    },
    /// Atomic rule.
    Divider,
    /// Atomic host extension.
    CustomHostBlock {
        /// Host type.
        kind: String,
        /// Opaque bytes.
        payload: Vec<u8>,
    },
    /// Rectangular grid.
    Table {
        /// Ordered column keys.
        columns: Vec<String>,
    },
    /// One shared virtual row.
    TableRow,
    /// Editable grid entry.
    TableCell,
}
impl BlockKind {
    /// Whether this block has exactly two logical caret stops.
    pub fn atomic(&self) -> bool {
        matches!(self, Self::Divider | Self::CustomHostBlock { .. })
    }
    /// Whether this block contributes a native text fragment.
    pub fn editable(&self) -> bool {
        !matches!(self, Self::Table { .. } | Self::TableRow)
    }
    fn grid(&self) -> bool {
        !self.editable() || matches!(self, Self::TableCell)
    }
    fn code(&self) -> bool {
        matches!(self, Self::CodeBlock { .. })
    }
    fn folded(&self) -> bool {
        matches!(self, Self::Toggle { collapsed: true })
    }
    fn list(&self) -> bool {
        matches!(
            self,
            Self::BulletListItem | Self::OrderedListItem { .. } | Self::TaskListItem { .. }
        )
    }
    /// Whether the block can own a nested flow.
    pub fn container(&self) -> bool {
        self.list()
            || matches!(
                self,
                Self::Quote | Self::Callout { .. } | Self::Toggle { .. }
            )
    }
    fn flow(&self) -> bool {
        !matches!(self, Self::TableRow | Self::TableCell)
    }
    fn list_child(&self) -> bool {
        self.container() || self.code() || matches!(self, Self::Paragraph)
    }
    fn accepts_flow_child(&self, child: &Self) -> bool {
        self.container() && child.flow() && (!self.list() || child.list_child())
    }
    fn valid(&self) -> bool {
        !matches!(self, Self::Heading{level} if !(1..=6).contains(level))
            && !matches!(self, Self::OrderedListItem { start: 0 })
            && !matches!(self,Self::Table{columns} if columns.is_empty())
    }
}
/// Structural limits shared by import and editing.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct DocumentSchema {
    /// Host schema identity.
    pub id: SchemaId,
    /// Maximum distance from the root, capped at 64 for bounded traversal.
    pub max_depth: u16,
}
impl Default for DocumentSchema {
    fn default() -> Self {
        Self {
            id: SchemaId(NonZeroU64::MIN),
            max_depth: 16,
        }
    }
}
/// Identity-free subtree for insertion and interchange.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Block {
    /// Semantic type.
    pub kind: BlockKind,
    /// Additional application attributes, in key order.
    pub attrs: std::collections::BTreeMap<SmolStr, String>,
    /// Body or header. Code accepts only plain text.
    pub content: InlineContent,
    /// Ordered child flow.
    pub children: Vec<Block>,
}
impl Block {
    /// Construct a plain body. Raw object sentinels are sanitized.
    pub fn new(kind: BlockKind, text: &str) -> Self {
        Self {
            kind,
            content: InlineContent::plain(text),
            ..Self::default()
        }
    }
    /// Attach a child flow.
    pub fn with_children(mut self, children: Vec<Self>) -> Self {
        self.children = children;
        self
    }
    /// Construct a grid with positional column keys. Shape is checked on import.
    pub fn table(rows: Vec<Vec<&str>>) -> Self {
        let columns = (0..rows.first().map_or(0, Vec::len))
            .map(|i| i.to_string())
            .collect();
        Self::new(BlockKind::Table { columns }, "").with_children(
            rows.into_iter()
                .map(|row| {
                    Self::new(BlockKind::TableRow, "").with_children(
                        row.into_iter()
                            .map(|s| Self::new(BlockKind::TableCell, s))
                            .collect(),
                    )
                })
                .collect(),
        )
    }
    fn validate(&self, depth: u16, max: u16) -> Result<()> {
        if depth > max.min(64) {
            return Err(DocError::Depth);
        }
        let k = &self.kind;
        if !k.valid()
            || ((k.atomic() || !k.editable()) && !self.content.is_empty())
            || (k.code() && !self.content.is_plain())
        {
            return Err(Schema);
        }
        match k {
            BlockKind::Table { columns } => {
                if self.children.is_empty()
                    || self
                        .children
                        .iter()
                        .any(|c| c.kind != BlockKind::TableRow || c.children.len() != columns.len())
                {
                    return Err(Schema);
                }
            }
            BlockKind::TableRow => {
                if self.children.iter().any(|c| c.kind != BlockKind::TableCell) {
                    return Err(Schema);
                }
            }
            _ => {
                if self.children.iter().any(|c| !k.accepts_flow_child(&c.kind)) {
                    return Err(Schema);
                }
            }
        }
        for c in &self.children {
            c.validate(depth + 1, max)?;
        }
        Ok(())
    }
}

#[cfg(any(feature = "html", feature = "markdown"))]
mod format;
#[cfg(feature = "html")]
mod html;
#[cfg(feature = "html")]
pub use html::*;
#[cfg(feature = "markdown")]
mod markdown;
#[cfg(feature = "markdown")]
pub use markdown::*;
#[cfg(feature = "stream")]
mod stream;
#[cfg(feature = "stream")]
pub use stream::*;
