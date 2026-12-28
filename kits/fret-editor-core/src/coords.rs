//! Distinct coordinate spaces and independent editing, hit-test and visual axes.
macro_rules! coordinate {
    ($name:ident, $doc:literal) => {
        #[doc=$doc]
        #[repr(transparent)]
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub usize);
    };
}
coordinate!(DocByte, "UTF-8 byte offset from document start.");
coordinate!(DocChar, "Unicode scalar index from document start.");
coordinate!(DocUtf16, "UTF-16 code unit offset from document start.");
coordinate!(
    LineUtf16,
    "UTF-16 code unit offset from logical line start."
);
coordinate!(
    WindowUtf16,
    "UTF-16 code unit offset from projection window start."
);
coordinate!(DocLine, "Zero-based logical line index.");
coordinate!(DisplayByte, "Byte offset in projected text.");
coordinate!(DisplayRow, "Visible row after projection and wrapping.");

/// Which side of a change owns an anchor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MapAssoc {
    /// Stay before inserted bytes.
    Before,
    /// Follow inserted bytes.
    #[default]
    After,
}
/// Choice at a lossy projection boundary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Bias {
    /// Prefer the left edge.
    #[default]
    Left,
    /// Prefer the right edge.
    Right,
}
/// Visual caret placement at an ambiguous wrap or bidi boundary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum VisualAffinity {
    /// End of the preceding run.
    Upstream,
    /// Start of the following run.
    #[default]
    Downstream,
}
