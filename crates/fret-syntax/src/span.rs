/// Half-open UTF-8 byte range.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TextRange {
    /// Inclusive start offset in bytes.
    pub start: u32,
    /// Exclusive end offset in bytes.
    pub end: u32,
}
impl TextRange {
    /// Pairs byte offsets without checking them against a source.
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }
    /// Returns the width in bytes, saturating at zero for reversed bounds.
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }
    /// Whether both endpoints coincide.
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }
}
/// Replacement of a byte range in a previous source revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextEdit {
    pub(crate) range: TextRange,
    pub(crate) replacement: String,
}

impl TextEdit {
    /// Replaces the given byte range with UTF-8 text. An empty replacement deletes the range.
    pub const fn new(range: TextRange, replacement: String) -> Self {
        Self { range, replacement }
    }

    /// Bytes to replace in the previous revision.
    pub const fn range(&self) -> TextRange {
        self.range
    }

    /// UTF-8 text to insert, empty for deletion.
    pub fn replacement(&self) -> &str {
        &self.replacement
    }
}
