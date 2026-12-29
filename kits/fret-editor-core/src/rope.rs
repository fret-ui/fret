//! Balanced B-tree [`Rope`] with strict LF (`\n`), CR (`\r`), and CRLF (`\r\n`) handling.
//!
//! Invariants maintained across every construction, split, concatenation, and [`ChangeSet`] edit:
//! - Every leaf chunk is non-empty, valid UTF-8, and bounded to at most [`MAX_LEAF_BYTES`] bytes.
//! - A CRLF pair (`\r\n`) is **never** split across two adjacent leaf boundaries, keeping
//!   per-node `(bytes, utf16, chars, line_breaks)` summaries strictly additive.
//! - Root internal nodes hold `2..=MAX_CHILDREN` children; every non-root internal node holds
//!   `MIN_CHILDREN..=MAX_CHILDREN` (`4..=16`) children at uniform B-tree height.
//! - Internal nodes share subtrees via `Arc` for `O(1)` cloning and `O(K log N)` multi-edit
//!   application without whole-document copies, bounded by [`MAX_ROPE_BYTES`].

use std::{borrow::Cow, cmp::Ordering, fmt, ops::Range, sync::Arc};

use crate::{
    change::{ChangeError, ChangeSet},
    decoration::Decoration,
    range_set::RangeSet,
};

/// Maximum logical UTF-8 byte length permitted in a [`Rope`] (prevents `usize`/`isize` overflow
/// even under exponential shared-`Arc` doubling).
pub const MAX_ROPE_BYTES: usize = isize::MAX as usize;

#[cfg(test)]
thread_local! { pub(crate) static LEAF_LOOKUPS:std::cell::Cell<usize>=const {std::cell::Cell::new(0)}; }

/// Maximum UTF-8 byte length of a single B-tree leaf chunk.
pub(crate) const MAX_LEAF_BYTES: usize = 1024;
/// Target UTF-8 byte length when splitting newly ingested text into leaves.
const TARGET_LEAF_BYTES: usize = 768;
/// Maximum number of children per internal B-tree node.
const MAX_CHILDREN: usize = 16;
/// Minimum number of children per non-root internal B-tree node.
const MIN_CHILDREN: usize = 4;
/// Inline fixed stack depth for [`RopeChunks`] (height 32 requires at least `2 * 4^31` bytes).
const INLINE_STACK_DEPTH: usize = 32;

/// Errors returned by [`Rope`] indexing, slicing, concatenation, and coordinate conversion queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RopeError {
    /// A byte offset exceeded the rope's total byte length.
    ByteOutOfBounds {
        /// Supplied byte offset.
        offset: usize,
        /// Rope byte length.
        len_bytes: usize,
    },
    /// A byte range had `start > end` or `end > len_bytes`.
    InvalidByteRange {
        /// Supplied start byte offset.
        start: usize,
        /// Supplied end byte offset.
        end: usize,
        /// Rope byte length.
        len_bytes: usize,
    },
    /// A byte offset did not land on a UTF-8 character boundary.
    InvalidUtf8Boundary {
        /// Offending byte offset.
        offset: usize,
    },
    /// A character index exceeded the rope's total Unicode scalar count.
    CharOutOfBounds {
        /// Supplied character index.
        index: usize,
        /// Rope Unicode scalar count.
        len_chars: usize,
    },
    /// A UTF-16 code unit offset exceeded the rope's total UTF-16 length.
    Utf16OutOfBounds {
        /// Supplied UTF-16 offset.
        offset: usize,
        /// Rope UTF-16 length.
        len_utf16: usize,
    },
    /// A UTF-16 offset fell in the middle of a surrogate pair.
    InvalidUtf16Boundary {
        /// Offending UTF-16 code unit offset.
        offset: usize,
    },
    /// A line index was `>= line_count()`.
    LineOutOfBounds {
        /// Supplied zero-based line index.
        line: usize,
        /// Total logical line count.
        line_count: usize,
    },
    /// Combining ropes would exceed [`MAX_ROPE_BYTES`] or overflow metric counters.
    LengthOverflow,
}

impl fmt::Display for RopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::ByteOutOfBounds { offset, len_bytes } => {
                write!(f, "byte offset {offset} exceeds rope length {len_bytes}")
            }
            Self::InvalidByteRange {
                start,
                end,
                len_bytes,
            } => write!(
                f,
                "invalid byte range {start}..{end} for rope length {len_bytes}"
            ),
            Self::InvalidUtf8Boundary { offset } => {
                write!(f, "byte offset {offset} is not a UTF-8 character boundary")
            }
            Self::CharOutOfBounds { index, len_chars } => {
                write!(f, "char index {index} exceeds rope char count {len_chars}")
            }
            Self::Utf16OutOfBounds { offset, len_utf16 } => {
                write!(
                    f,
                    "UTF-16 offset {offset} exceeds rope UTF-16 length {len_utf16}"
                )
            }
            Self::InvalidUtf16Boundary { offset } => {
                write!(f, "UTF-16 offset {offset} splits a surrogate pair")
            }
            Self::LineOutOfBounds { line, line_count } => {
                write!(f, "line index {line} out of bounds for {line_count} lines")
            }
            Self::LengthOverflow => {
                write!(
                    f,
                    "rope length would exceed MAX_ROPE_BYTES ({MAX_ROPE_BYTES})"
                )
            }
        }
    }
}

impl std::error::Error for RopeError {}

/// Line terminator style ending a logical line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LineEnding {
    /// No trailing line break (the final line of the document).
    #[default]
    None,
    /// Unix line feed (`\n`).
    Lf,
    /// Legacy Mac carriage return (`\r`, not followed by `\n`).
    Cr,
    /// Windows carriage return + line feed (`\r\n`).
    CrLf,
}

impl LineEnding {
    /// Number of UTF-8 bytes occupied by this terminator.
    #[inline]
    #[must_use]
    pub const fn len_bytes(self) -> usize {
        match self {
            Self::None => 0,
            Self::Lf | Self::Cr => 1,
            Self::CrLf => 2,
        }
    }

    /// Number of Unicode scalar values occupied by this terminator.
    #[inline]
    #[must_use]
    pub const fn len_chars(self) -> usize {
        self.len_bytes()
    }

    /// Number of UTF-16 code units occupied by this terminator.
    #[inline]
    #[must_use]
    pub const fn len_utf16(self) -> usize {
        self.len_bytes()
    }

    /// Returns the canonical string slice for this line ending.
    #[inline]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Lf => "\n",
            Self::Cr => "\r",
            Self::CrLf => "\r\n",
        }
    }
}

/// Zero-based logical line and column (Unicode scalar offset within the line).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct LineCol {
    /// Zero-based logical line index.
    pub line: usize,
    /// Zero-based column offset from the start of `line`.
    pub col: usize,
}

impl LineCol {
    /// Constructs a [`LineCol`] coordinate.
    #[inline]
    #[must_use]
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// Additive per-node metric summary stored in every internal and leaf node of [`Rope`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TextSummary {
    /// Total UTF-8 bytes.
    pub bytes: usize,
    /// Total UTF-16 code units.
    pub utf16: usize,
    /// Total Unicode scalar values (`char`s).
    pub chars: usize,
    /// Total logical line breaks (`\r\n`, `\n`, or standalone `\r`).
    pub line_breaks: usize,
    // Protocols using LF rows count bare carriage returns as column bytes.
    lf_count: usize,
    after_lf: usize,
    /// Content before the first terminator.
    pub prefix_line_bytes: usize,
    /// Content following the final terminator.
    pub suffix_line_bytes: usize,
    /// Largest line fragment, excluding terminators.
    pub max_line_bytes: usize,
}

impl TextSummary {
    /// Combines adjacent node summaries. As for all rope nodes the seam must not split CRLF.
    pub fn combine(self, rhs: Self) -> Option<Self> {
        let bytes = self.bytes.checked_add(rhs.bytes)?;
        if bytes > MAX_ROPE_BYTES {
            return None;
        }
        let seam = self.suffix_line_bytes.checked_add(rhs.prefix_line_bytes)?;
        Some(Self {
            bytes,
            chars: self.chars.checked_add(rhs.chars)?,
            utf16: self.utf16.checked_add(rhs.utf16)?,
            line_breaks: self.line_breaks.checked_add(rhs.line_breaks)?,
            lf_count: self.lf_count + rhs.lf_count,
            after_lf: if rhs.lf_count == 0 {
                self.after_lf + rhs.bytes
            } else {
                rhs.after_lf
            },
            prefix_line_bytes: if self.line_breaks == 0 {
                seam
            } else {
                self.prefix_line_bytes
            },
            suffix_line_bytes: if rhs.line_breaks == 0 {
                seam
            } else {
                rhs.suffix_line_bytes
            },
            max_line_bytes: self.max_line_bytes.max(rhs.max_line_bytes).max(seam),
        })
    }
}

fn summarize_str(s: &str) -> TextSummary {
    let bytes = s.as_bytes();
    let mut utf16 = 0usize;
    let mut chars = 0usize;
    let mut line_breaks = 0usize;
    let mut lf_count = 0;
    let mut lf_start = 0;
    let mut first = None;
    let mut start = 0;
    let mut longest = 0;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            chars += 1;
            utf16 += 1;
            if matches!(b, b'\r' | b'\n') {
                if b == b'\n' || bytes.get(i + 1) == Some(&b'\n') {
                    lf_count += 1;
                    lf_start = i + 1 + usize::from(b == b'\r');
                }
                first.get_or_insert(i);
                longest = longest.max(i - start);
                start = i + 1 + usize::from(b == b'\r' && bytes.get(i + 1) == Some(&b'\n'));
            }
            if b == b'\n' {
                line_breaks += 1;
                i += 1;
            } else if b == b'\r' {
                line_breaks += 1;
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    chars += 1;
                    utf16 += 1;
                    i += 2;
                } else {
                    i += 1;
                }
            } else {
                i += 1;
            }
        } else if let Some(ch) = s[i..].chars().next() {
            chars += 1;
            utf16 += ch.len_utf16();
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    TextSummary {
        lf_count,
        after_lf: bytes.len() - lf_start,
        prefix_line_bytes: first.unwrap_or(bytes.len()),
        suffix_line_bytes: bytes.len() - start,
        max_line_bytes: longest.max(bytes.len() - start),
        bytes: bytes.len(),
        utf16,
        chars,
        line_breaks,
    }
}

/// Counts complete line breaks in `s` whose ending byte offset is `<= local`.
///
/// Because `\r\n` spans `[r, r + 2)`, a position inside `\r\n` (`local == r + 1`) does NOT
/// count the break yet and stays on the preceding line.
fn count_breaks_before(s: &str, local: usize) -> usize {
    let bytes = s.as_bytes();
    let limit = local.min(bytes.len());
    let mut breaks = 0usize;
    let mut i = 0usize;
    while i < limit {
        match bytes[i] {
            b'\n' => {
                breaks += 1;
                i += 1;
            }
            b'\r' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    if i + 2 <= limit {
                        breaks += 1;
                    }
                    i += 2;
                } else {
                    breaks += 1;
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    breaks
}

/// Returns the byte offset immediately after the `target_break`-th (0-indexed) break inside `s`.
fn byte_after_nth_break(s: &str, target_break: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut seen = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                if seen == target_break {
                    return Some(i + 1);
                }
                seen += 1;
                i += 1;
            }
            b'\r' => {
                let next_i = if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                    i + 2
                } else {
                    i + 1
                };
                if seen == target_break {
                    return Some(next_i);
                }
                seen += 1;
                i = next_i;
            }
            _ => i += 1,
        }
    }
    None
}

/// Picks a UTF-8 char boundary in `1..s.len()` near `target` that NEVER splits `\r\n`.
fn safe_split_point(s: &str, target: usize) -> Option<usize> {
    if s.len() <= 1 || s == "\r\n" {
        return None;
    }
    let bytes = s.as_bytes();
    let mut idx = s.floor_char_boundary(target.min(s.len()));
    if idx == 0 {
        idx = s.ceil_char_boundary(1);
    }
    if idx >= s.len() {
        idx = s.floor_char_boundary(s.len().saturating_sub(1));
    }
    if idx > 0 && idx < s.len() && bytes[idx - 1] == b'\r' && bytes[idx] == b'\n' {
        if idx > 1 {
            idx -= 1;
        } else if idx + 1 < s.len() {
            idx += 1;
        } else {
            return None;
        }
    }
    (idx > 0 && idx < s.len()).then_some(idx)
}

/// Splits `text` into valid leaf nodes (`<= MAX_LEAF_BYTES`, no split `\r\n`).
fn leaves_from_str(text: &str) -> Vec<Arc<Node>> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut leaves = Vec::with_capacity(text.len().div_ceil(TARGET_LEAF_BYTES));
    let mut rest = text;
    while rest.len() > MAX_LEAF_BYTES {
        let target = if rest.len() <= TARGET_LEAF_BYTES * 2 {
            rest.len() / 2
        } else {
            TARGET_LEAF_BYTES
        };
        let Some(split) = safe_split_point(rest, target) else {
            break;
        };
        let (head, tail) = rest.split_at(split);
        leaves.push(Arc::new(Node::leaf(head.to_owned())));
        rest = tail;
    }
    if !rest.is_empty() {
        leaves.push(Arc::new(Node::leaf(rest.to_owned())));
    }
    leaves
}

/// Groups same-height nodes into balanced parent nodes of `MIN_CHILDREN..=MAX_CHILDREN` (except a
/// single root parent which may hold `2..=MAX_CHILDREN`).
fn pack_internal_level(height: u8, nodes: Vec<Arc<Node>>) -> Vec<Arc<Node>> {
    let total = nodes.len();
    if total <= 1 {
        return nodes;
    }
    if total <= MAX_CHILDREN {
        return vec![Arc::new(Node::internal(height, nodes))];
    }
    let mut parents = Vec::with_capacity(total.div_ceil(MAX_CHILDREN));
    let mut iter = nodes.into_iter();
    let mut remaining = total;
    while remaining > 0 {
        let take = if remaining <= MAX_CHILDREN {
            remaining
        } else if remaining < MAX_CHILDREN + MIN_CHILDREN {
            remaining / 2
        } else {
            MAX_CHILDREN
        };
        let children: Vec<Arc<Node>> = iter.by_ref().take(take).collect();
        parents.push(Arc::new(Node::internal(height, children)));
        remaining -= take;
    }
    parents
}

/// Builds a balanced B-tree bottom-up from same-height nodes.
fn build_tree_from_level(mut nodes: Vec<Arc<Node>>, mut height: u8) -> Option<Arc<Node>> {
    if nodes.is_empty() {
        return None;
    }
    while nodes.len() > 1 {
        height += 1;
        nodes = pack_internal_level(height, nodes);
    }
    nodes.pop()
}

#[derive(Debug, Clone)]
enum Node {
    Leaf {
        summary: TextSummary,
        fingerprint: u64,
        text: String,
    },
    Internal {
        summary: TextSummary,
        fingerprint: u64,
        height: u8,
        children: Vec<Arc<Node>>,
    },
}

// Concatenation preserves this fingerprint across splits and rebalancing. A matching
// fingerprint is only a candidate for equality. Always confirm with the actual bytes.
const CONTENT_BASE: u64 = 1_000_003;
fn content_factor(mut bytes: usize) -> u64 {
    // Split the exponent for ropes larger than u32::MAX on 64-bit hosts.
    let mut factor = 1u64;
    let mut base = CONTENT_BASE;
    while bytes != 0 {
        if bytes & 1 != 0 {
            factor = factor.wrapping_mul(base);
        }
        base = base.wrapping_mul(base);
        bytes >>= 1;
    }
    factor
}
impl Node {
    fn fingerprint(&self) -> u64 {
        match self {
            Self::Leaf { fingerprint, .. } | Self::Internal { fingerprint, .. } => *fingerprint,
        }
    }
    fn leaf(text: String) -> Self {
        debug_assert!(!text.is_empty());
        let summary = summarize_str(&text);
        let fingerprint = text.bytes().fold(0u64, |h, b| {
            h.wrapping_mul(CONTENT_BASE).wrapping_add(u64::from(b))
        });
        Self::Leaf {
            summary,
            text,
            fingerprint,
        }
    }

    fn internal(height: u8, children: Vec<Arc<Node>>) -> Self {
        debug_assert!(children.len() >= 2);
        let mut summary = TextSummary::default();
        let mut fingerprint = 0u64;
        for child in &children {
            fingerprint = fingerprint
                .wrapping_mul(content_factor(child.summary().bytes))
                .wrapping_add(child.fingerprint());
            debug_assert_eq!(child.height() + 1, height);
            summary = summary
                .combine(child.summary())
                .expect("verified subtree size");
        }
        Self::Internal {
            summary,
            fingerprint,
            height,
            children,
        }
    }

    #[inline]
    fn summary(&self) -> TextSummary {
        match self {
            Self::Leaf { summary, .. } | Self::Internal { summary, .. } => *summary,
        }
    }

    #[inline]
    fn height(&self) -> u8 {
        match self {
            Self::Leaf { .. } => 0,
            Self::Internal { height, .. } => *height,
        }
    }

    #[inline]
    fn child_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 0,
            Self::Internal { children, .. } => children.len(),
        }
    }

    fn first_leaf(&self) -> &str {
        let mut cur = self;
        loop {
            match cur {
                Self::Leaf { text, .. } => return text,
                Self::Internal { children, .. } => {
                    cur = &children[0];
                }
            }
        }
    }

    fn last_leaf(&self) -> &str {
        let mut cur = self;
        loop {
            match cur {
                Self::Leaf { text, .. } => return text,
                Self::Internal { children, .. } => {
                    cur = &children[children.len() - 1];
                }
            }
        }
    }
}

fn take_internal_children(node: Arc<Node>) -> Vec<Arc<Node>> {
    match Arc::try_unwrap(node) {
        Ok(Node::Internal { children, .. }) => children,
        Ok(Node::Leaf { .. }) => Vec::new(),
        Err(shared) => match shared.as_ref() {
            Node::Internal { children, .. } => children.clone(),
            Node::Leaf { .. } => Vec::new(),
        },
    }
}

fn take_leaf_text(node: Arc<Node>) -> String {
    match Arc::try_unwrap(node) {
        Ok(Node::Leaf { text, .. }) => text,
        Ok(Node::Internal { .. }) => String::new(),
        Err(shared) => match shared.as_ref() {
            Node::Leaf { text, .. } => text.clone(),
            Node::Internal { .. } => String::new(),
        },
    }
}

/// Merges or evenly redistributes two same-height (`height >= 1`) internal nodes so every
/// returned node satisfies `MIN_CHILDREN..=MAX_CHILDREN` (unless total grandchildren `< MIN_CHILDREN`,
/// which only happens transiently at a shrinking root).
fn merge_or_redistribute(left: Arc<Node>, right: Arc<Node>) -> Vec<Arc<Node>> {
    let h = left.height();
    debug_assert_eq!(h, right.height());
    debug_assert!(h >= 1);
    let mut combined = take_internal_children(left);
    combined.extend(take_internal_children(right));
    pack_internal_level(h, combined)
}

/// Ensures every child of a height-`height` internal node meets `MIN_CHILDREN..=MAX_CHILDREN`
/// (borrowing/merging underfull internal children with adjacent siblings) and packs the resulting
/// level into 1+ balanced nodes of height `height` (or unwraps if only 1 child remains).
fn rebalance_internal_children(height: u8, children: Vec<Arc<Node>>) -> Vec<Arc<Node>> {
    if children.is_empty() {
        return Vec::new();
    }
    let normalized = if height >= 2 {
        let mut out: Vec<Arc<Node>> = Vec::with_capacity(children.len());
        for child in children {
            if let Some(prev) = out.last()
                && (prev.child_count() < MIN_CHILDREN || child.child_count() < MIN_CHILDREN)
            {
                let Some(left) = out.pop() else {
                    out.push(child);
                    continue;
                };
                out.extend(merge_or_redistribute(left, child));
            } else {
                out.push(child);
            }
        }
        out
    } else {
        children
    };

    if normalized.len() == 1 {
        // Only one child survived (height drops by 1; caller unwraps or absorbs into sibling).
        return normalized;
    }
    pack_internal_level(height, normalized)
}

/// Removes the rightmost leaf from `node`, returning `(remaining_subtree, popped_text)`.
fn pop_rightmost_leaf(node: Arc<Node>) -> (Option<Arc<Node>>, String) {
    match node.as_ref() {
        Node::Leaf { .. } => (None, take_leaf_text(node)),
        Node::Internal { height, .. } => {
            let height = *height;
            let mut children = take_internal_children(node);
            let Some(last) = children.pop() else {
                return (None, String::new());
            };
            let (new_last, text) = pop_rightmost_leaf(last);
            if let Some(surviving) = new_last {
                if surviving.height() + 1 < height {
                    if let Some(left_sib) = children.pop() {
                        children.extend(append_node_same_or_higher(left_sib, surviving));
                    } else {
                        return (Some(surviving), text);
                    }
                } else {
                    children.push(surviving);
                }
            }
            let packed = rebalance_internal_children(height, children);
            match packed.len() {
                0 => (None, text),
                1 => (packed.into_iter().next(), text),
                _ => (build_tree_from_level(packed, height), text),
            }
        }
    }
}

/// Removes the leftmost leaf from `node`, returning `(popped_text, remaining_subtree)`.
fn pop_leftmost_leaf(node: Arc<Node>) -> (String, Option<Arc<Node>>) {
    match node.as_ref() {
        Node::Leaf { .. } => (take_leaf_text(node), None),
        Node::Internal { height, .. } => {
            let height = *height;
            let mut children = take_internal_children(node);
            if children.is_empty() {
                return (String::new(), None);
            }
            let first = children.remove(0);
            let (text, new_first) = pop_leftmost_leaf(first);
            if let Some(surviving) = new_first {
                if surviving.height() + 1 < height {
                    if !children.is_empty() {
                        let right_sib = children.remove(0);
                        let merged = prepend_node_same_or_higher(surviving, right_sib);
                        for (idx, n) in merged.into_iter().enumerate() {
                            children.insert(idx, n);
                        }
                    } else {
                        return (text, Some(surviving));
                    }
                } else {
                    children.insert(0, surviving);
                }
            }
            let packed = rebalance_internal_children(height, children);
            match packed.len() {
                0 => (text, None),
                1 => (text, packed.into_iter().next()),
                _ => (text, build_tree_from_level(packed, height)),
            }
        }
    }
}

/// Joins `left` and `right` where `left.height() >= right.height()` without seam repair,
/// enforcing `MIN_CHILDREN..=MAX_CHILDREN` on every non-root internal node.
fn append_node_same_or_higher(left: Arc<Node>, right: Arc<Node>) -> Vec<Arc<Node>> {
    let hl = left.height();
    let hr = right.height();
    debug_assert!(hl >= hr);
    if hl == hr {
        if hl > 0
            && (left.child_count() < MIN_CHILDREN
                || right.child_count() < MIN_CHILDREN
                || left.child_count() + right.child_count() <= MAX_CHILDREN)
        {
            return merge_or_redistribute(left, right);
        }
        return vec![left, right];
    }
    let mut children = take_internal_children(left);
    if hl == hr + 1 {
        children.push(right);
    } else if let Some(last) = children.pop() {
        children.extend(append_node_same_or_higher(last, right));
    }
    rebalance_internal_children(hl, children)
}

/// Joins `left` and `right` where `left.height() <= right.height()` without seam repair,
/// enforcing `MIN_CHILDREN..=MAX_CHILDREN` on every non-root internal node.
fn prepend_node_same_or_higher(left: Arc<Node>, right: Arc<Node>) -> Vec<Arc<Node>> {
    let hl = left.height();
    let hr = right.height();
    debug_assert!(hl <= hr);
    if hl == hr {
        if hr > 0
            && (left.child_count() < MIN_CHILDREN
                || right.child_count() < MIN_CHILDREN
                || left.child_count() + right.child_count() <= MAX_CHILDREN)
        {
            return merge_or_redistribute(left, right);
        }
        return vec![left, right];
    }
    let mut children = take_internal_children(right);
    if hr == hl + 1 {
        children.insert(0, left);
    } else if !children.is_empty() {
        let first = children.remove(0);
        let pushed = prepend_node_same_or_higher(left, first);
        for (idx, n) in pushed.into_iter().enumerate() {
            children.insert(idx, n);
        }
    }
    rebalance_internal_children(hr, children)
}

/// Joins two non-empty subtrees that ALREADY satisfy the CRLF seam invariant and length limit.
fn join_nodes_raw(left: Arc<Node>, right: Arc<Node>) -> Arc<Node> {
    let hl = left.height();
    let hr = right.height();
    let result = if hl >= hr {
        append_node_same_or_higher(left, right)
    } else {
        prepend_node_same_or_higher(left, right)
    };
    if result.len() == 1 {
        result.into_iter().next().unwrap_or_else(|| {
            Arc::new(Node::Leaf {
                summary: TextSummary::default(),
                fingerprint: 0,
                text: String::new(),
            })
        })
    } else {
        let child_h = result[0].height();
        build_tree_from_level(result, child_h).unwrap_or_else(|| {
            Arc::new(Node::Leaf {
                summary: TextSummary::default(),
                fingerprint: 0,
                text: String::new(),
            })
        })
    }
}

/// Joins two optional subtrees that ALREADY satisfy the CRLF seam invariant and length limit.
fn join_opt_raw(left: Option<Arc<Node>>, right: Option<Arc<Node>>) -> Option<Arc<Node>> {
    match (left, right) {
        (None, r) => r,
        (l, None) => l,
        (Some(l), Some(r)) => Some(join_nodes_raw(l, r)),
    }
}

/// Concatenates two subtrees while repairing CRLF seams, coalescing undersized boundary leaves,
/// and checking [`MAX_ROPE_BYTES`] / counter overflow.
fn try_concat_nodes(
    left: Option<Arc<Node>>,
    right: Option<Arc<Node>>,
) -> Result<Option<Arc<Node>>, RopeError> {
    let (left, right) = match (left, right) {
        (Some(l), Some(r)) => (l, r),
        (l, None) => return Ok(l),
        (None, r) => return Ok(r),
    };
    if left.summary().combine(right.summary()).is_none() {
        return Err(RopeError::LengthOverflow);
    }

    let l_tail = left.last_leaf();
    let r_head = right.first_leaf();
    let crlf_seam = l_tail.ends_with('\r') && r_head.starts_with('\n');
    let can_coalesce = l_tail.len() + r_head.len() <= MAX_LEAF_BYTES;

    if !crlf_seam && !can_coalesce {
        return Ok(Some(join_nodes_raw(left, right)));
    }

    let (left_rest, mut l_text) = pop_rightmost_leaf(left);
    let (r_text, right_rest) = pop_leftmost_leaf(right);
    l_text.push_str(&r_text);

    // Build 1..=3 valid leaves from `l_text` with zero CRLF splits.
    let mid = if l_text.len() <= MAX_LEAF_BYTES {
        Some(Arc::new(Node::leaf(l_text)))
    } else {
        let leaves = leaves_from_str(&l_text);
        build_tree_from_level(leaves, 0)
    };

    let combined_left = join_opt_raw(left_rest, mid);
    Ok(join_opt_raw(combined_left, right_rest))
}

fn concat_nodes_verified(left: Option<Arc<Node>>, right: Option<Arc<Node>>) -> Option<Arc<Node>> {
    try_concat_nodes(left, right).unwrap_or(None)
}

fn node_from_children(height: u8, children: &[Arc<Node>]) -> Option<Arc<Node>> {
    match children.len() {
        0 => None,
        1 => Some(Arc::clone(&children[0])),
        _ => Some(Arc::new(Node::internal(height, children.to_vec()))),
    }
}

/// Splits `node` at exact UTF-8 byte boundary `byte` (`0 < byte < node.summary().bytes`).
fn split_node_at_byte(node: Arc<Node>, byte: usize) -> (Option<Arc<Node>>, Option<Arc<Node>>) {
    let total = node.summary().bytes;
    if byte == 0 {
        return (None, Some(node));
    }
    if byte >= total {
        return (Some(node), None);
    }
    match node.as_ref() {
        Node::Leaf { text, .. } => {
            let (l, r) = text.split_at(byte);
            let left = (!l.is_empty()).then(|| Arc::new(Node::leaf(l.to_owned())));
            let right = (!r.is_empty()).then(|| Arc::new(Node::leaf(r.to_owned())));
            (left, right)
        }
        Node::Internal {
            height, children, ..
        } => {
            let height = *height;
            let mut acc = 0usize;
            for (idx, child) in children.iter().enumerate() {
                let child_bytes = child.summary().bytes;
                if byte == acc {
                    return (
                        node_from_children(height, &children[..idx]),
                        node_from_children(height, &children[idx..]),
                    );
                }
                if byte < acc + child_bytes {
                    let left_prefix = node_from_children(height, &children[..idx]);
                    let right_suffix = node_from_children(height, &children[idx + 1..]);
                    let (mid_l, mid_r) = split_node_at_byte(Arc::clone(child), byte - acc);
                    let left = concat_nodes_verified(left_prefix, mid_l);
                    let right = concat_nodes_verified(mid_r, right_suffix);
                    return (left, right);
                }
                acc += child_bytes;
            }
            (Some(node), None)
        }
    }
}

/// Builds the Knuth-Morris-Pratt longest-proper-prefix table in `O(M)` time.
pub(crate) fn build_kmp_table<T: Eq>(needle: &[T]) -> Vec<usize> {
    let mut lps = vec![0usize; needle.len()];
    let mut len = 0usize;
    let mut i = 1usize;
    while i < needle.len() {
        if needle[i] == needle[len] {
            len += 1;
            lps[i] = len;
            i += 1;
        } else if len > 0 {
            len = lps[len - 1];
        } else {
            lps[i] = 0;
            i += 1;
        }
    }
    lps
}

/// Compact, balanced B-tree UTF-8 rope with strict LF/CR/CRLF line-break tracking and
/// `Arc` structural sharing.
#[derive(Clone)]
pub struct Rope {
    id: RopeId,
    root: Option<Arc<Node>>,
}

/// Unique persistent snapshot identity. Clones retain the same identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RopeId(u64);

impl RopeId {
    fn fresh() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(
            NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("rope snapshot identifiers exhausted"),
        )
    }
}

impl Default for Rope {
    fn default() -> Self {
        Self::new()
    }
}

impl Rope {
    /// Creates an empty rope with zero heap allocations.
    #[inline]
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: RopeId::fresh(),
            root: None,
        }
    }

    /// Constructs a balanced rope from UTF-8 `text` in `O(N)` time.
    #[must_use]
    pub fn from_text(text: &str) -> Self {
        if text.is_empty() {
            return Self::new();
        }
        let leaves = leaves_from_str(text);
        Self {
            id: RopeId::fresh(),
            root: build_tree_from_level(leaves, 0),
        }
    }

    /// Compact snapshot identity without retaining a tree.
    pub fn id(&self) -> RopeId {
        self.id
    }

    /// Returns whether two ropes are clones of the same immutable snapshot.
    #[inline]
    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.len_bytes() == other.len_bytes()
            && match (&self.root, &other.root) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }

    /// Returns the total metric summary of the rope in `O(1)`.
    #[inline]
    #[must_use]
    pub fn summary(&self) -> TextSummary {
        self.root
            .as_ref()
            .map_or_else(TextSummary::default, |n| n.summary())
    }

    /// Returns whether the rope contains zero bytes.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// Total UTF-8 byte length in `O(1)`.
    #[inline]
    #[must_use]
    pub fn len_bytes(&self) -> usize {
        self.summary().bytes
    }

    /// Total Unicode scalar (`char`) count in `O(1)`.
    #[inline]
    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.summary().chars
    }

    /// Total UTF-16 code unit count in `O(1)`.
    #[inline]
    #[must_use]
    pub fn len_utf16(&self) -> usize {
        self.summary().utf16
    }

    /// Total number of logical lines (`>= 1`, always `line_breaks + 1`) in `O(1)`.
    #[inline]
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.summary().line_breaks + 1
    }

    /// Returns the byte at `offset`, or `None` if `offset >= len_bytes()`.
    #[must_use]
    pub fn byte_at(&self, offset: usize) -> Option<u8> {
        let (leaf, local) = self.leaf_at_byte(offset)?;
        leaf.as_bytes().get(local).copied()
    }

    /// Returns whether `offset` is a valid UTF-8 character boundary within `0..=len_bytes()`.
    #[must_use]
    pub fn is_char_boundary(&self, offset: usize) -> bool {
        let total = self.len_bytes();
        if offset == 0 || offset == total {
            return true;
        }
        if offset > total {
            return false;
        }
        self.leaf_at_byte(offset)
            .is_some_and(|(leaf, local)| leaf.is_char_boundary(local))
    }

    /// Returns whether `offset` is a valid cursor boundary: a UTF-8 char boundary that does NOT
    /// fall between `\r` and `\n`.
    #[must_use]
    pub fn is_valid_cursor_boundary(&self, offset: usize) -> bool {
        if !self.is_char_boundary(offset) {
            return false;
        }
        if offset > 0
            && offset < self.len_bytes()
            && self.byte_at(offset - 1) == Some(b'\r')
            && self.byte_at(offset) == Some(b'\n')
        {
            return false;
        }
        true
    }

    /// Nearest extended grapheme boundary at or before a byte offset.
    pub fn snap_grapheme_floor(&self, byte: usize) -> usize {
        crate::selection::snap_grapheme_floor_rope(self, byte)
    }

    /// Nearest extended grapheme boundary at or after a byte offset, clamped to EOF.
    pub fn snap_grapheme_ceil(&self, byte: usize) -> usize {
        crate::selection::snap_grapheme_ceil_rope(self, byte)
    }

    /// A bounded prefix ending on an extended grapheme boundary. An oversized
    /// first cluster is indivisible. `start` must already be a cluster boundary.
    pub fn grapheme_chunk_end(&self, start: usize, budget: usize) -> usize {
        let end = self.snap_grapheme_floor(start.saturating_add(budget));
        if end > start {
            end
        } else {
            crate::next_grapheme_boundary_rope(self, start)
        }
    }

    /// Clamps `offset` downward to the nearest valid UTF-8 char boundary that does NOT split
    /// `\r\n`.
    #[must_use]
    pub fn snap_boundary_floor(&self, offset: usize) -> usize {
        let total = self.len_bytes();
        if offset >= total {
            return total;
        }
        let Some((leaf, local, leaf_start)) = self.leaf_with_base_at_byte(offset) else {
            return total;
        };
        let mut snapped = leaf_start + leaf.floor_char_boundary(local);
        if snapped > 0
            && snapped < total
            && self.byte_at(snapped - 1) == Some(b'\r')
            && self.byte_at(snapped) == Some(b'\n')
        {
            snapped -= 1;
        }
        snapped
    }

    /// Clamps `offset` upward to the nearest valid UTF-8 char boundary that does NOT split `\r\n`.
    #[must_use]
    pub fn snap_boundary_ceil(&self, offset: usize) -> usize {
        let total = self.len_bytes();
        if offset >= total {
            return total;
        }
        let Some((leaf, local, leaf_start)) = self.leaf_with_base_at_byte(offset) else {
            return total;
        };
        let mut snapped = leaf_start + leaf.ceil_char_boundary(local);
        if snapped > 0
            && snapped < total
            && self.byte_at(snapped - 1) == Some(b'\r')
            && self.byte_at(snapped) == Some(b'\n')
        {
            snapped += 1;
        }
        snapped.min(total)
    }

    /// Returns the character immediately before `offset` (snapping to char boundary), if any.
    #[must_use]
    pub fn char_before(&self, offset: usize) -> Option<char> {
        if offset == 0 || offset > self.len_bytes() {
            return None;
        }
        let (leaf, local, _) = self.leaf_with_base_at_byte(offset - 1)?;
        let end = (local + 1).min(leaf.len());
        leaf.get(..end)?.chars().next_back()
    }

    /// Returns the character starting at `offset`, if `offset < len_bytes()` and on a boundary.
    #[must_use]
    pub fn char_at(&self, offset: usize) -> Option<char> {
        let (leaf, local) = self.leaf_at_byte(offset)?;
        leaf.get(local..)?.chars().next()
    }

    fn leaf_at_byte(&self, byte: usize) -> Option<(&str, usize)> {
        self.leaf_with_base_at_byte(byte)
            .map(|(leaf, local, _)| (leaf, local))
    }

    pub(crate) fn leaf_with_base_at_byte(&self, byte: usize) -> Option<(&str, usize, usize)> {
        #[cfg(test)]
        LEAF_LOOKUPS.with(|v| v.set(v.get() + 1));
        let mut cur = self.root.as_deref()?;
        if byte >= cur.summary().bytes {
            return None;
        }
        let mut base = 0usize;
        loop {
            match cur {
                Node::Leaf { text, .. } => return Some((text.as_str(), byte - base, base)),
                Node::Internal { children, .. } => {
                    let mut moved = false;
                    for child in children {
                        let cb = child.summary().bytes;
                        if byte < base + cb {
                            cur = child;
                            moved = true;
                            break;
                        }
                        base += cb;
                    }
                    if !moved {
                        return None;
                    }
                }
            }
        }
    }

    /// Fast path returning a borrowed `&str` if `range` lies completely within a single leaf.
    fn single_leaf_slice(&self, range: Range<usize>) -> Option<&str> {
        if range.is_empty() {
            return Some("");
        }
        let (leaf, local, base) = self.leaf_with_base_at_byte(range.start)?;
        let end_local = range.end.checked_sub(base)?;
        if end_local <= leaf.len() {
            leaf.get(local..end_local)
        } else {
            None
        }
    }

    /// Returns the start byte offset of zero-based logical `line` in `O(log N)` with `0 B` alloc.
    #[must_use]
    pub fn line_start_byte(&self, line: usize) -> Option<usize> {
        let total_lines = self.line_count();
        if line >= total_lines {
            return None;
        }
        if line == 0 {
            return Some(0);
        }
        let mut cur = self.root.as_deref()?;
        let mut remaining_breaks = line - 1;
        let mut byte_acc = 0usize;
        loop {
            match cur {
                Node::Leaf { text, .. } => {
                    let local = byte_after_nth_break(text, remaining_breaks)?;
                    return Some(byte_acc + local);
                }
                Node::Internal { children, .. } => {
                    let mut moved = false;
                    for child in children {
                        let sum = child.summary();
                        if remaining_breaks < sum.line_breaks {
                            cur = child;
                            moved = true;
                            break;
                        }
                        remaining_breaks -= sum.line_breaks;
                        byte_acc += sum.bytes;
                    }
                    if !moved {
                        return None;
                    }
                }
            }
        }
    }

    /// Returns the full byte range of logical `line` INCLUDING its trailing line terminator
    /// (`\r\n`, `\n`, or `\r`), in `O(log N)` with `0 B` allocation.
    #[must_use]
    pub fn line_range(&self, line: usize) -> Option<Range<usize>> {
        let total = self.line_count();
        if line >= total {
            return None;
        }
        let start = self.line_start_byte(line)?;
        let end = if line + 1 < total {
            self.line_start_byte(line + 1)?
        } else {
            self.len_bytes()
        };
        Some(start..end)
    }

    fn line_ending_of_range(&self, line: usize, range: &Range<usize>, total: usize) -> LineEnding {
        if line + 1 == total {
            return LineEnding::None;
        }
        let Some(last) = range.end.checked_sub(1).and_then(|i| self.byte_at(i)) else {
            return LineEnding::None;
        };
        match last {
            b'\n' => {
                if range.len() >= 2 && self.byte_at(range.end - 2) == Some(b'\r') {
                    LineEnding::CrLf
                } else {
                    LineEnding::Lf
                }
            }
            b'\r' => LineEnding::Cr,
            _ => LineEnding::None,
        }
    }

    /// Returns the [`LineEnding`] terminating logical `line` in `O(log N)` with `0 B` allocation.
    #[must_use]
    pub fn line_ending(&self, line: usize) -> Option<LineEnding> {
        let total = self.line_count();
        if line >= total {
            return None;
        }
        if line + 1 == total {
            return Some(LineEnding::None);
        }
        let range = self.line_range(line)?;
        Some(self.line_ending_of_range(line, &range, total))
    }

    /// Returns the byte range of logical `line` EXCLUDING any trailing line terminator,
    /// in `O(log N)` with `0 B` allocation.
    #[must_use]
    pub fn line_content_range(&self, line: usize) -> Option<Range<usize>> {
        let total = self.line_count();
        if line >= total {
            return None;
        }
        let range = self.line_range(line)?;
        let ending = self.line_ending_of_range(line, &range, total);
        Some(range.start..range.end.saturating_sub(ending.len_bytes()))
    }

    /// Returns the text of logical `line` excluding its line terminator.
    ///
    /// Borrows directly (`0 B` allocation) whenever the line fits within one leaf chunk.
    #[must_use]
    pub fn line_text(&self, line: usize) -> Option<Cow<'_, str>> {
        let range = self.line_content_range(line)?;
        if let Some(borrowed) = self.single_leaf_slice(range.clone()) {
            return Some(Cow::Borrowed(borrowed));
        }
        let mut owned = String::with_capacity(range.len());
        let _ = self.write_range_to(range, &mut owned);
        Some(Cow::Owned(owned))
    }

    /// Returns the text of logical `line` INCLUDING its line terminator.
    ///
    /// Borrows directly (`0 B` allocation) whenever the line fits within one leaf chunk.
    #[must_use]
    pub fn line_text_with_ending(&self, line: usize) -> Option<Cow<'_, str>> {
        let range = self.line_range(line)?;
        if let Some(borrowed) = self.single_leaf_slice(range.clone()) {
            return Some(Cow::Borrowed(borrowed));
        }
        let mut owned = String::with_capacity(range.len());
        let _ = self.write_range_to(range, &mut owned);
        Some(Cow::Owned(owned))
    }

    /// Clears `out` and writes logical `line` directly into `out`, preserving its capacity
    /// (`0 B` allocation once `out` is warmed).
    ///
    /// Returns `false` if `line >= line_count()`.
    pub fn write_line_to(&self, line: usize, include_ending: bool, out: &mut String) -> bool {
        out.clear();
        let range = if include_ending {
            self.line_range(line)
        } else {
            self.line_content_range(line)
        };
        let Some(range) = range else {
            return false;
        };
        self.write_range_to_unchecked(range, out);
        true
    }

    /// Returns the zero-based logical line index containing `byte` (clamping `byte` to
    /// `len_bytes()`) in `O(log N)` with `0 B` allocation.
    ///
    /// A position between `\r` and `\n` stays on the line preceding the break.
    #[must_use]
    pub fn byte_to_line(&self, byte: usize) -> usize {
        let total = self.len_bytes();
        let clamped = byte.min(total);
        if clamped == total {
            return self.summary().line_breaks;
        }
        let Some(mut cur) = self.root.as_deref() else {
            return 0;
        };
        let mut byte_acc = 0usize;
        let mut line_acc = 0usize;
        loop {
            match cur {
                Node::Leaf { text, .. } => {
                    return line_acc + count_breaks_before(text, clamped - byte_acc);
                }
                Node::Internal { children, .. } => {
                    let mut moved = false;
                    for child in children {
                        let sum = child.summary();
                        if clamped < byte_acc + sum.bytes {
                            cur = child;
                            moved = true;
                            break;
                        }
                        byte_acc += sum.bytes;
                        line_acc += sum.line_breaks;
                    }
                    if !moved {
                        return self.summary().line_breaks;
                    }
                }
            }
        }
    }

    /// Returns a zero-based LF row and byte column in `O(log N)`. Only LF
    /// resets the column, including when a byte offset falls inside CRLF.
    pub fn byte_to_lf_point(&self, mut byte: usize) -> (usize, usize) {
        let (mut row, mut column) = (0, 0);
        let mut node = self.root.as_deref();
        while let Some(current) = node {
            match current {
                Node::Leaf { text, .. } => {
                    for &b in &text.as_bytes()[..byte.min(text.len())] {
                        if b == b'\n' {
                            row += 1;
                            column = 0;
                        } else {
                            column += 1;
                        }
                    }
                    break;
                }
                Node::Internal { children, .. } => {
                    node = None;
                    for child in children {
                        let sum = child.summary();
                        if byte < sum.bytes {
                            node = Some(child);
                            break;
                        }
                        byte -= sum.bytes;
                        row += sum.lf_count;
                        column = if sum.lf_count == 0 {
                            column + sum.bytes
                        } else {
                            sum.after_lf
                        };
                    }
                }
            }
        }
        (row, column)
    }

    /// Borrows the remaining bytes of the leaf at any byte offset, or an empty slice at EOF.
    pub fn byte_chunk_at(&self, byte: usize) -> &[u8] {
        self.leaf_with_base_at_byte(byte)
            .map_or(&[], |(leaf, local, _)| &leaf.as_bytes()[local..])
    }

    /// Converts a UTF-8 byte offset to a Unicode scalar (`char`) index in `O(log N)`.
    pub fn byte_to_char(&self, byte: usize) -> Result<usize, RopeError> {
        let total = self.len_bytes();
        if byte > total {
            return Err(RopeError::ByteOutOfBounds {
                offset: byte,
                len_bytes: total,
            });
        }
        if byte == total {
            return Ok(self.len_chars());
        }
        let Some(mut cur) = self.root.as_deref() else {
            return Ok(0);
        };
        let mut byte_acc = 0usize;
        let mut char_acc = 0usize;
        loop {
            match cur {
                Node::Leaf { text, .. } => {
                    let local = byte - byte_acc;
                    if !text.is_char_boundary(local) {
                        return Err(RopeError::InvalidUtf8Boundary { offset: byte });
                    }
                    return Ok(char_acc + text[..local].chars().count());
                }
                Node::Internal { children, .. } => {
                    let mut moved = false;
                    for child in children {
                        let sum = child.summary();
                        if byte < byte_acc + sum.bytes {
                            cur = child;
                            moved = true;
                            break;
                        }
                        byte_acc += sum.bytes;
                        char_acc += sum.chars;
                    }
                    if !moved {
                        return Ok(self.len_chars());
                    }
                }
            }
        }
    }

    /// Converts a Unicode scalar (`char`) index to a UTF-8 byte offset in `O(log N)`.
    pub fn char_to_byte(&self, char_idx: usize) -> Result<usize, RopeError> {
        let total_chars = self.len_chars();
        if char_idx > total_chars {
            return Err(RopeError::CharOutOfBounds {
                index: char_idx,
                len_chars: total_chars,
            });
        }
        if char_idx == total_chars {
            return Ok(self.len_bytes());
        }
        let Some(mut cur) = self.root.as_deref() else {
            return Ok(0);
        };
        let mut byte_acc = 0usize;
        let mut char_acc = 0usize;
        loop {
            match cur {
                Node::Leaf { text, .. } => {
                    let target = char_idx - char_acc;
                    let local = text
                        .char_indices()
                        .nth(target)
                        .map_or(text.len(), |(b, _)| b);
                    return Ok(byte_acc + local);
                }
                Node::Internal { children, .. } => {
                    let mut moved = false;
                    for child in children {
                        let sum = child.summary();
                        if char_idx < char_acc + sum.chars {
                            cur = child;
                            moved = true;
                            break;
                        }
                        byte_acc += sum.bytes;
                        char_acc += sum.chars;
                    }
                    if !moved {
                        return Ok(self.len_bytes());
                    }
                }
            }
        }
    }

    /// Converts a UTF-8 byte offset to a UTF-16 code-unit offset in `O(log N)`.
    pub fn byte_to_utf16(&self, byte: usize) -> Result<usize, RopeError> {
        let total = self.len_bytes();
        if byte > total {
            return Err(RopeError::ByteOutOfBounds {
                offset: byte,
                len_bytes: total,
            });
        }
        if byte == total {
            return Ok(self.len_utf16());
        }
        let Some(mut cur) = self.root.as_deref() else {
            return Ok(0);
        };
        let mut byte_acc = 0usize;
        let mut utf16_acc = 0usize;
        loop {
            match cur {
                Node::Leaf { text, .. } => {
                    let local = byte - byte_acc;
                    if !text.is_char_boundary(local) {
                        return Err(RopeError::InvalidUtf8Boundary { offset: byte });
                    }
                    let extra: usize = text[..local].chars().map(char::len_utf16).sum();
                    return Ok(utf16_acc + extra);
                }
                Node::Internal { children, .. } => {
                    let mut moved = false;
                    for child in children {
                        let sum = child.summary();
                        if byte < byte_acc + sum.bytes {
                            cur = child;
                            moved = true;
                            break;
                        }
                        byte_acc += sum.bytes;
                        utf16_acc += sum.utf16;
                    }
                    if !moved {
                        return Ok(self.len_utf16());
                    }
                }
            }
        }
    }

    /// Converts a UTF-16 code-unit offset to a UTF-8 byte offset in `O(log N)`.
    ///
    /// Returns [`RopeError::InvalidUtf16Boundary`] if `utf16` splits a surrogate pair.
    pub fn utf16_to_byte(&self, utf16: usize) -> Result<usize, RopeError> {
        let total_utf16 = self.len_utf16();
        if utf16 > total_utf16 {
            return Err(RopeError::Utf16OutOfBounds {
                offset: utf16,
                len_utf16: total_utf16,
            });
        }
        if utf16 == total_utf16 {
            return Ok(self.len_bytes());
        }
        let Some(mut cur) = self.root.as_deref() else {
            return Ok(0);
        };
        let mut byte_acc = 0usize;
        let mut utf16_acc = 0usize;
        loop {
            match cur {
                Node::Leaf { text, .. } => {
                    let mut remaining = utf16 - utf16_acc;
                    let mut local = 0usize;
                    for ch in text.chars() {
                        if remaining == 0 {
                            return Ok(byte_acc + local);
                        }
                        let len = ch.len_utf16();
                        if len > remaining {
                            return Err(RopeError::InvalidUtf16Boundary { offset: utf16 });
                        }
                        remaining -= len;
                        local += ch.len_utf8();
                    }
                    return if remaining == 0 {
                        Ok(byte_acc + local)
                    } else {
                        Err(RopeError::InvalidUtf16Boundary { offset: utf16 })
                    };
                }
                Node::Internal { children, .. } => {
                    let mut moved = false;
                    for child in children {
                        let sum = child.summary();
                        if utf16 < utf16_acc + sum.utf16 {
                            cur = child;
                            moved = true;
                            break;
                        }
                        byte_acc += sum.bytes;
                        utf16_acc += sum.utf16;
                    }
                    if !moved {
                        return Ok(self.len_bytes());
                    }
                }
            }
        }
    }

    /// Converts a UTF-8 byte offset to zero-based `(line, char_col)` in `O(log N)`.
    ///
    /// A byte offset landing between `\r` and `\n` is snapped to the `\r` boundary (end of the
    /// line's content) so column coordinates never advance into a split CRLF pair.
    pub fn byte_to_line_col(&self, byte: usize) -> Result<LineCol, RopeError> {
        let total = self.len_bytes();
        if byte > total {
            return Err(RopeError::ByteOutOfBounds {
                offset: byte,
                len_bytes: total,
            });
        }
        if !self.is_char_boundary(byte) {
            return Err(RopeError::InvalidUtf8Boundary { offset: byte });
        }
        let effective = if byte > 0
            && byte < total
            && self.byte_at(byte - 1) == Some(b'\r')
            && self.byte_at(byte) == Some(b'\n')
        {
            byte - 1
        } else {
            byte
        };
        let line = self.byte_to_line(effective);
        let line_start = self.line_start_byte(line).unwrap_or(0);
        let start_char = self.byte_to_char(line_start)?;
        let pos_char = self.byte_to_char(effective)?;
        Ok(LineCol::new(line, pos_char - start_char))
    }

    /// Converts zero-based `(line, char_col)` to a valid UTF-8 byte offset in `O(log N)`.
    ///
    /// Columns beyond the line's content clamp cleanly to the end of the line's content (before
    /// any `\r\n`, `\n`, or `\r`).
    pub fn line_col_to_byte(&self, line: usize, col: usize) -> Result<usize, RopeError> {
        let line_count = self.line_count();
        let content = self
            .line_content_range(line)
            .ok_or(RopeError::LineOutOfBounds { line, line_count })?;
        let start_char = self.byte_to_char(content.start)?;
        let end_char = self.byte_to_char(content.end)?;
        let target_char = start_char.saturating_add(col).min(end_char);
        self.char_to_byte(target_char)
    }

    /// Converts a UTF-8 byte offset to zero-based `(line, utf16_col)` in `O(log N)`.
    pub fn byte_to_line_utf16_col(&self, byte: usize) -> Result<LineCol, RopeError> {
        let total = self.len_bytes();
        if byte > total {
            return Err(RopeError::ByteOutOfBounds {
                offset: byte,
                len_bytes: total,
            });
        }
        if !self.is_char_boundary(byte) {
            return Err(RopeError::InvalidUtf8Boundary { offset: byte });
        }
        let effective = if byte > 0
            && byte < total
            && self.byte_at(byte - 1) == Some(b'\r')
            && self.byte_at(byte) == Some(b'\n')
        {
            byte - 1
        } else {
            byte
        };
        let line = self.byte_to_line(effective);
        let line_start = self.line_start_byte(line).unwrap_or(0);
        let start_u16 = self.byte_to_utf16(line_start)?;
        let pos_u16 = self.byte_to_utf16(effective)?;
        Ok(LineCol::new(line, pos_u16 - start_u16))
    }

    /// Converts zero-based `(line, utf16_col)` to a UTF-8 byte offset in `O(log N)`, clamping to
    /// the line's content end and rejecting mid-surrogate offsets.
    pub fn line_utf16_col_to_byte(
        &self,
        line: usize,
        utf16_col: usize,
    ) -> Result<usize, RopeError> {
        let line_count = self.line_count();
        let content = self
            .line_content_range(line)
            .ok_or(RopeError::LineOutOfBounds { line, line_count })?;
        let start_u16 = self.byte_to_utf16(content.start)?;
        let end_u16 = self.byte_to_utf16(content.end)?;
        let target_u16 = start_u16.saturating_add(utf16_col).min(end_u16);
        self.utf16_to_byte(target_u16)
    }

    /// Returns a zero-allocation borrowed [`RopeSlice`] covering UTF-8 byte `range`.
    pub fn slice(&self, range: Range<usize>) -> Result<RopeSlice<'_>, RopeError> {
        let total = self.len_bytes();
        if range.start > range.end || range.end > total {
            return Err(RopeError::InvalidByteRange {
                start: range.start,
                end: range.end,
                len_bytes: total,
            });
        }
        if !self.is_char_boundary(range.start) {
            return Err(RopeError::InvalidUtf8Boundary {
                offset: range.start,
            });
        }
        if !self.is_char_boundary(range.end) {
            return Err(RopeError::InvalidUtf8Boundary { offset: range.end });
        }
        Ok(RopeSlice {
            rope: self,
            start: range.start,
            end: range.end,
        })
    }

    /// Returns a zero-allocation [`RopeSlice`] covering logical `line` (excluding its terminator).
    #[must_use]
    pub fn line_slice(&self, line: usize) -> Option<LineSlice<'_>> {
        let range = self.line_content_range(line)?;
        Some(RopeSlice {
            rope: self,
            start: range.start,
            end: range.end,
        })
    }

    /// Returns a zero-allocation iterator over all leaf chunks in the rope.
    #[inline]
    #[must_use]
    pub fn chunks(&self) -> RopeChunks<'_> {
        RopeChunks::new(self.root.as_deref(), 0..self.len_bytes())
    }

    /// Returns a zero-allocation iterator over leaf slices strictly covering `range`.
    pub fn chunks_in(&self, range: Range<usize>) -> Result<RopeChunks<'_>, RopeError> {
        let slice = self.slice(range)?;
        Ok(slice.chunks())
    }

    /// Appends the bytes in `range` into `out` without allocating intermediate strings.
    pub fn write_range_to(&self, range: Range<usize>, out: &mut String) -> Result<(), RopeError> {
        let slice = self.slice(range)?;
        slice.append_to(out);
        Ok(())
    }

    fn write_range_to_unchecked(&self, range: Range<usize>, out: &mut String) {
        for chunk in RopeChunks::new(self.root.as_deref(), range) {
            out.push_str(chunk);
        }
    }

    /// Appends the entire rope contents into `out`.
    pub fn append_to(&self, out: &mut String) {
        for chunk in self.chunks() {
            out.push_str(chunk);
        }
    }

    /// Splits the rope at valid UTF-8 byte boundary `byte` in `O(log N)`.
    pub fn split_at_byte(self, byte: usize) -> Result<(Self, Self), RopeError> {
        let total = self.len_bytes();
        if byte > total {
            return Err(RopeError::ByteOutOfBounds {
                offset: byte,
                len_bytes: total,
            });
        }
        if !self.is_char_boundary(byte) {
            return Err(RopeError::InvalidUtf8Boundary { offset: byte });
        }
        Ok(self.split_at_byte_unchecked(byte))
    }

    fn split_at_byte_unchecked(self, byte: usize) -> (Self, Self) {
        let Some(root) = self.root else {
            return (Self::new(), Self::new());
        };
        let (left, right) = split_node_at_byte(root, byte);
        (
            Self {
                id: RopeId::fresh(),
                root: left,
            },
            Self {
                id: RopeId::fresh(),
                root: right,
            },
        )
    }

    /// Fallibly concatenates two ropes in `O(log N)` while maintaining CRLF seam and balance
    /// invariants, returning [`RopeError::LengthOverflow`] if the result would exceed
    /// [`MAX_ROPE_BYTES`].
    pub fn try_concat(left: Self, right: Self) -> Result<Self, RopeError> {
        Ok(Self {
            id: RopeId::fresh(),
            root: try_concat_nodes(left.root, right.root)?,
        })
    }

    /// Concatenates two ropes in `O(log N)` while maintaining CRLF seam and balance invariants.
    ///
    /// # Panics
    ///
    /// Panics if the combined rope length exceeds [`MAX_ROPE_BYTES`]. Use [`Self::try_concat`]
    /// when combining untrusted or exponentially doubled shared-`Arc` ropes.
    #[must_use]
    pub fn concat(left: Self, right: Self) -> Self {
        match Self::try_concat(left, right) {
            Ok(rope) => rope,
            Err(_) => panic!("rope length exceeds MAX_ROPE_BYTES ({MAX_ROPE_BYTES})"),
        }
    }

    /// Replaces UTF-8 byte `range` with `insert` in `O(log N)` time, returning the exact
    /// inverse [`ChangeSet`].
    pub fn replace_range(
        &mut self,
        range: Range<usize>,
        insert: &str,
    ) -> Result<ChangeSet, ChangeError> {
        let changes = ChangeSet::from_edits(
            self.len_bytes(),
            [crate::change::TextEdit::replace(
                range.start,
                range.end,
                insert,
            )],
        )?;
        self.apply_change_set(&changes)
    }

    /// Applies `changes` to the rope in `O(K log N)` time (where `K` is the number of replaced
    /// sections) and returns the exact inverse [`ChangeSet`] for lossless Undo/Redo.
    ///
    /// Exception-safe: validates lengths, boundaries, and inverse buffer capacity (`try_reserve`)
    /// BEFORE mutating `self`, so failures leave `self` completely untouched.
    pub fn apply_change_set(&mut self, changes: &ChangeSet) -> Result<ChangeSet, ChangeError> {
        self.apply_with_reservation(changes, |buf, n| buf.try_reserve(n).is_ok())
    }
    fn apply_with_reservation(
        &mut self,
        changes: &ChangeSet,
        reserve: impl FnOnce(&mut String, usize) -> bool,
    ) -> Result<ChangeSet, ChangeError> {
        let total_deleted = self.validate_changes(changes, EditBoundary::Scalar)?;
        let doc_len = self.len_bytes();
        if changes.is_empty() {
            return Ok(ChangeSet::empty(doc_len));
        }

        // Fallibly reserve inverse payload BEFORE taking `self` so OOM on huge shared-Arc
        // deletions leaves `self` completely untouched.
        let mut inverse_inserted = String::new();
        if !reserve(&mut inverse_inserted, total_deleted) {
            return Err(ChangeError::AllocationFailed {
                bytes: total_deleted,
            });
        }

        // Single left-to-right O(K log N) pass using structural B-tree split/concat.
        let mut rem = std::mem::take(self);
        let mut out = Self::new();
        let inserted_buf = changes.inserted_text();
        let mut ins_off = 0usize;

        for &sec in changes.desc().sections() {
            match sec.inserted {
                None => {
                    let (retained, tail) = rem.split_at_byte_unchecked(sec.old_len);
                    out =
                        Self::try_concat(out, retained).map_err(|_| ChangeError::LengthOverflow)?;
                    rem = tail;
                }
                Some(ins_len) => {
                    if sec.old_len > 0 {
                        let (removed, tail) = rem.split_at_byte_unchecked(sec.old_len);
                        removed.append_to(&mut inverse_inserted);
                        rem = tail;
                    }
                    if ins_len > 0 {
                        let slice = &inserted_buf[ins_off..ins_off + ins_len];
                        out = Self::try_concat(out, Self::from_text(slice))
                            .map_err(|_| ChangeError::LengthOverflow)?;
                        ins_off += ins_len;
                    }
                }
            }
        }
        *self = out;
        Ok(ChangeSet::from_verified_parts(
            changes.desc().invert(),
            inverse_inserted,
        ))
    }

    /// Applies `changes` to the rope and automatically maps every attached [`RangeSet<Decoration>`]
    /// layer through `changes.desc()`, returning the exact inverse [`ChangeSet`].
    pub fn apply_change_set_with_decorations(
        &mut self,
        changes: &ChangeSet,
        decorations: &mut [RangeSet<Decoration>],
    ) -> Result<ChangeSet, ChangeError> {
        let inverse = self.apply_change_set(changes)?;
        if !changes.is_empty() {
            let desc = changes.desc();
            for layer in decorations {
                *layer = layer.map(desc);
            }
        }
        Ok(inverse)
    }

    /// Searches forward from `start_byte` for the first occurrence of `needle`, returning its
    /// byte range in the rope in linear `O(N + M)` worst-case time without copying the document.
    #[must_use]
    pub fn find_from(&self, needle: &str, start_byte: usize) -> Option<Range<usize>> {
        if needle.is_empty() || start_byte > self.len_bytes() {
            return None;
        }
        let end = self.len_bytes();
        if end.saturating_sub(start_byte) < needle.len() {
            return None;
        }
        self.find_in_range(needle, start_byte..end)
    }

    /// Searches within UTF-8 byte `range` for the first occurrence of `needle` using single-leaf
    /// `str::find` fast path or streaming `O(N + M)` KMP across leaf boundaries.
    #[must_use]
    pub fn find_in_range(&self, needle: &str, range: Range<usize>) -> Option<Range<usize>> {
        if needle.is_empty()
            || range.start > range.end
            || range.end > self.len_bytes()
            || range.len() < needle.len()
        {
            return None;
        }
        if !self.is_char_boundary(range.start) || !self.is_char_boundary(range.end) {
            return None;
        }
        // Fast path when the entire search range lives in one leaf chunk.
        if let Some(s) = self.single_leaf_slice(range.clone()) {
            let rel = s.find(needle)?;
            let found_start = range.start + rel;
            return Some(found_start..found_start + needle.len());
        }
        // Streaming Knuth-Morris-Pratt across leaf chunks: strictly O(N + M) worst-case.
        let needle_bytes = needle.as_bytes();
        let needle_len = needle_bytes.len();
        let lps = build_kmp_table(needle_bytes);
        let mut matched = 0usize;
        let mut doc_pos = range.start;

        for chunk in RopeChunks::new(self.root.as_deref(), range) {
            for &b in chunk.as_bytes() {
                while matched > 0 && b != needle_bytes[matched] {
                    matched = lps[matched - 1];
                }
                if b == needle_bytes[matched] {
                    matched += 1;
                    if matched == needle_len {
                        let found_end = doc_pos + 1;
                        return Some(found_end - needle_len..found_end);
                    }
                }
                doc_pos += 1;
            }
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn height(&self) -> u8 {
        self.root.as_ref().map_or(0, |n| n.height())
    }

    #[cfg(test)]
    pub(crate) fn assert_invariants(&self) {
        fn check(node: &Node, is_root: bool) -> (TextSummary, u8, Option<u8>, Option<u8>) {
            match node {
                Node::Leaf { summary, text, .. } => {
                    assert!(!text.is_empty(), "empty leaf in rope");
                    assert!(
                        text.len() <= MAX_LEAF_BYTES,
                        "leaf exceeded MAX_LEAF_BYTES: {}",
                        text.len()
                    );
                    assert_eq!(*summary, summarize_str(text), "leaf summary mismatch");
                    (
                        *summary,
                        0,
                        text.as_bytes().first().copied(),
                        text.as_bytes().last().copied(),
                    )
                }
                Node::Internal {
                    summary,
                    height,
                    children,
                    ..
                } => {
                    let min_allowed = if is_root { 2 } else { MIN_CHILDREN };
                    assert!(
                        children.len() >= min_allowed && children.len() <= MAX_CHILDREN,
                        "internal child count {} out of range [{min_allowed}..={MAX_CHILDREN}] (is_root={is_root}, height={height})",
                        children.len()
                    );
                    let mut total = TextSummary::default();
                    let mut first_b = None;
                    let mut prev_last_b: Option<u8> = None;
                    for child in children {
                        let (cs, ch, cf, cl) = check(child, false);
                        assert_eq!(ch + 1, *height, "non-uniform B-tree height");
                        if prev_last_b == Some(b'\r') && cf == Some(b'\n') {
                            panic!("CRLF split across leaf boundary!");
                        }
                        if first_b.is_none() {
                            first_b = cf;
                        }
                        prev_last_b = cl;
                        total = total
                            .combine(cs)
                            .expect("internal summary overflowed MAX_ROPE_BYTES");
                    }
                    assert_eq!(*summary, total, "internal summary mismatch");
                    (total, *height, first_b, prev_last_b)
                }
            }
        }
        if let Some(root) = &self.root {
            let _ = check(root, true);
        }
    }
}

impl From<&str> for Rope {
    fn from(value: &str) -> Self {
        Self::from_text(value)
    }
}

impl From<String> for Rope {
    fn from(value: String) -> Self {
        Self::from_text(&value)
    }
}

impl fmt::Display for Rope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.chunks() {
            f.write_str(chunk)?;
        }
        Ok(())
    }
}

impl fmt::Debug for Rope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sum = self.summary();
        f.debug_struct("Rope")
            .field("bytes", &sum.bytes)
            .field("chars", &sum.chars)
            .field("utf16", &sum.utf16)
            .field("lines", &(sum.line_breaks + 1))
            .finish()
    }
}

impl PartialEq for Rope {
    fn eq(&self, other: &Self) -> bool {
        if self.summary() != other.summary()
            || self.root.as_deref().map(Node::fingerprint)
                != other.root.as_deref().map(Node::fingerprint)
        {
            return false;
        }
        if self.ptr_eq(other) {
            return true;
        }
        self.slice(0..self.len_bytes())
            .ok()
            .zip(other.slice(0..other.len_bytes()).ok())
            .is_some_and(|(a, b)| a == b)
    }
}

impl Eq for Rope {}

impl PartialEq<str> for Rope {
    fn eq(&self, other: &str) -> bool {
        if self.len_bytes() != other.len() {
            return false;
        }
        let mut offset = 0usize;
        for chunk in self.chunks() {
            let end = offset + chunk.len();
            if other.as_bytes().get(offset..end) != Some(chunk.as_bytes()) {
                return false;
            }
            offset = end;
        }
        offset == other.len()
    }
}

impl PartialEq<&str> for Rope {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl PartialEq<String> for Rope {
    fn eq(&self, other: &String) -> bool {
        *self == other.as_str()
    }
}

/// Zero-allocation borrowed slice of a [`Rope`].
#[derive(Clone, Copy)]
pub struct RopeSlice<'a> {
    rope: &'a Rope,
    start: usize,
    end: usize,
}

impl<'a> RopeSlice<'a> {
    /// Byte length of this slice in `O(1)`.
    #[inline]
    #[must_use]
    pub const fn len_bytes(&self) -> usize {
        self.end - self.start
    }

    /// Returns whether this slice is empty.
    #[inline]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// Byte range within the backing [`Rope`].
    #[inline]
    #[must_use]
    pub const fn byte_range(&self) -> Range<usize> {
        self.start..self.end
    }

    /// Borrows this slice directly as `&'a str` when it resides within a single leaf chunk (`0 B`).
    #[inline]
    #[must_use]
    pub fn as_str(&self) -> Option<&'a str> {
        self.rope.single_leaf_slice(self.start..self.end)
    }

    /// Returns a zero-allocation iterator over the UTF-8 chunks composing this slice.
    #[inline]
    #[must_use]
    pub fn chunks(&self) -> RopeChunks<'a> {
        RopeChunks::new(self.rope.root.as_deref(), self.start..self.end)
    }

    /// Appends all bytes of this slice to `out` without intermediate allocations.
    pub fn append_to(&self, out: &mut String) {
        for chunk in self.chunks() {
            out.push_str(chunk);
        }
    }

    /// Returns `Cow::Borrowed` when contiguous in one leaf, else allocates a `String`.
    #[must_use]
    pub fn to_cow(&self) -> Cow<'a, str> {
        if let Some(s) = self.as_str() {
            Cow::Borrowed(s)
        } else {
            let mut out = String::with_capacity(self.len_bytes());
            self.append_to(&mut out);
            Cow::Owned(out)
        }
    }
}

impl fmt::Display for RopeSlice<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.chunks() {
            f.write_str(chunk)?;
        }
        Ok(())
    }
}

impl fmt::Debug for RopeSlice<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("\"")?;
        for chunk in self.chunks() {
            for ch in chunk.chars() {
                write!(f, "{}", ch.escape_debug())?;
            }
        }
        f.write_str("\"")
    }
}

impl PartialEq for RopeSlice<'_> {
    fn eq(&self, other: &Self) -> bool {
        if self.len_bytes() != other.len_bytes() {
            return false;
        }
        let mut a = self.chunks();
        let mut b = other.chunks();
        let mut sa: &[u8] = &[];
        let mut sb: &[u8] = &[];
        loop {
            if sa.is_empty() {
                sa = match a.next() {
                    Some(s) => s.as_bytes(),
                    None => &[],
                };
            }
            if sb.is_empty() {
                sb = match b.next() {
                    Some(s) => s.as_bytes(),
                    None => &[],
                };
            }
            if sa.is_empty() && sb.is_empty() {
                return true;
            }
            let take = sa.len().min(sb.len());
            if take == 0 || sa[..take] != sb[..take] {
                return false;
            }
            sa = &sa[take..];
            sb = &sb[take..];
        }
    }
}

impl Eq for RopeSlice<'_> {}

impl PartialEq<str> for RopeSlice<'_> {
    fn eq(&self, other: &str) -> bool {
        if self.len_bytes() != other.len() {
            return false;
        }
        let mut off = 0usize;
        for chunk in self.chunks() {
            let end = off + chunk.len();
            if other.as_bytes().get(off..end) != Some(chunk.as_bytes()) {
                return false;
            }
            off = end;
        }
        off == other.len()
    }
}

impl PartialEq<&str> for RopeSlice<'_> {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl PartialOrd for RopeSlice<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RopeSlice<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        let mut a = self.chunks();
        let mut b = other.chunks();
        let mut sa: &[u8] = &[];
        let mut sb: &[u8] = &[];
        loop {
            if sa.is_empty() {
                sa = a.next().map_or(&[], str::as_bytes);
            }
            if sb.is_empty() {
                sb = b.next().map_or(&[], str::as_bytes);
            }
            if sa.is_empty() || sb.is_empty() {
                return sa.len().cmp(&sb.len());
            }
            let take = sa.len().min(sb.len());
            match sa[..take].cmp(&sb[..take]) {
                Ordering::Equal => {
                    sa = &sa[take..];
                    sb = &sb[take..];
                }
                non_eq => return non_eq,
            }
        }
    }
}

type CursorFrame<'a> = (&'a Node, usize);
const _: () = assert!(std::mem::size_of::<CursorFrame>() <= 32);
const _: () = assert!(std::mem::size_of::<ChunkCursor>() <= 1024);

/// Borrowed logical line with allocation-free chunk traversal.
pub type LineSlice<'a> = RopeSlice<'a>;
/// Iterator over borrowed leaf fragments.
pub type RopeChunks<'a> = ChunkCursor<'a>;
/// Inline stack. A tree with 33 levels requires at least 2 * 4^31 nonempty leaves.
#[derive(Debug, Clone)]
pub struct ChunkCursor<'a> {
    stack: [Option<CursorFrame<'a>>; INLINE_STACK_DEPTH],
    inline_depth: usize,
    remaining_bytes: usize,
    skip_leading_bytes: usize,
}
impl<'a> ChunkCursor<'a> {
    fn push_frame(&mut self, frame: CursorFrame<'a>) {
        self.stack[self.inline_depth] = Some(frame);
        self.inline_depth += 1;
    }
    fn peek_frame(&self) -> Option<CursorFrame<'a>> {
        self.stack[self.inline_depth.checked_sub(1)?]
    }
    fn set_top_index(&mut self, next_idx: usize) {
        self.stack[self.inline_depth - 1].as_mut().unwrap().1 = next_idx;
    }
    fn pop_frame(&mut self) {
        self.inline_depth -= 1;
    }
    fn new(root: Option<&'a Node>, range: Range<usize>) -> Self {
        let mut iter = Self {
            stack: [None; INLINE_STACK_DEPTH],
            inline_depth: 0,
            remaining_bytes: range.len(),
            skip_leading_bytes: 0,
        };
        if range.is_empty() {
            return iter;
        }
        let Some(mut cur) = root else {
            iter.remaining_bytes = 0;
            return iter;
        };
        if range.start >= cur.summary().bytes {
            iter.remaining_bytes = 0;
            return iter;
        }
        let mut offset = range.start;
        loop {
            match cur {
                Node::Leaf { .. } => {
                    iter.push_frame((cur, 0));
                    iter.skip_leading_bytes = offset;
                    break;
                }
                Node::Internal { children, .. } => {
                    let mut acc = 0usize;
                    let mut chosen = None;
                    for (idx, child) in children.iter().enumerate() {
                        let cb = child.summary().bytes;
                        if offset < acc + cb {
                            chosen = Some((idx, child.as_ref(), offset - acc));
                            break;
                        }
                        acc += cb;
                    }
                    let Some((idx, next_node, next_off)) = chosen else {
                        iter.remaining_bytes = 0;
                        break;
                    };
                    iter.push_frame((cur, idx + 1));
                    cur = next_node;
                    offset = next_off;
                }
            }
        }
        iter
    }

    fn descend_left(&mut self, mut node: &'a Node) {
        loop {
            match node {
                Node::Leaf { .. } => {
                    self.push_frame((node, 0));
                    break;
                }
                Node::Internal { children, .. } => {
                    if children.is_empty() {
                        break;
                    }
                    self.push_frame((node, 1));
                    node = &children[0];
                }
            }
        }
    }
}

impl<'a> Iterator for ChunkCursor<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining_bytes == 0 {
            return None;
        }
        while let Some((node, next_idx)) = self.peek_frame() {
            match node {
                Node::Leaf { text, .. } => {
                    self.pop_frame();
                    let start = self.skip_leading_bytes;
                    self.skip_leading_bytes = 0;
                    let avail = text.len().saturating_sub(start);
                    let take = avail.min(self.remaining_bytes);
                    self.remaining_bytes -= take;
                    if take > 0 {
                        return Some(&text[start..start + take]);
                    }
                }
                Node::Internal { children, .. } => {
                    if next_idx < children.len() {
                        self.set_top_index(next_idx + 1);
                        let child = &children[next_idx];
                        self.descend_left(child);
                    } else {
                        self.pop_frame();
                    }
                }
            }
        }
        None
    }
}

use crate::{DocByte, DocChar, DocLine, DocUtf16, LineUtf16};
impl Rope {
    /// Maximum line content byte length in constant time.
    pub fn max_line_bytes(&self) -> usize {
        self.summary().max_line_bytes
    }
    /// Typed scalar conversion.
    pub fn doc_byte_to_char(&self, b: DocByte) -> Result<DocChar, RopeError> {
        self.byte_to_char(b.0).map(DocChar)
    }
    /// Typed scalar conversion.
    pub fn doc_char_to_byte(&self, c: DocChar) -> Result<DocByte, RopeError> {
        self.char_to_byte(c.0).map(DocByte)
    }
    /// Typed absolute UTF-16 conversion.
    pub fn doc_byte_to_utf16(&self, b: DocByte) -> Result<DocUtf16, RopeError> {
        self.byte_to_utf16(b.0).map(DocUtf16)
    }
    /// Typed absolute UTF-16 conversion.
    pub fn doc_utf16_to_byte(&self, c: DocUtf16) -> Result<DocByte, RopeError> {
        self.utf16_to_byte(c.0).map(DocByte)
    }
    /// Typed line and UTF-16 column.
    pub fn doc_byte_to_line_utf16(&self, b: DocByte) -> Result<(DocLine, LineUtf16), RopeError> {
        self.byte_to_line_utf16_col(b.0)
            .map(|p| (DocLine(p.line), LineUtf16(p.col)))
    }
    /// Typed line and UTF-16 column to document byte.
    pub fn line_utf16_to_doc_byte(&self, l: DocLine, c: LineUtf16) -> Result<DocByte, RopeError> {
        self.line_utf16_col_to_byte(l.0, c.0).map(DocByte)
    }
}

// Exact inverses can restore a character between CR and LF. Only trusted
// scalar operations (raw rope splices and history replay) may do this.
#[derive(Clone, Copy)]
pub(crate) enum EditBoundary {
    Scalar,
    Cursor,
}

impl Rope {
    pub(crate) fn validate_changes(
        &self,
        changes: &ChangeSet,
        boundary: EditBoundary,
    ) -> Result<usize, ChangeError> {
        let doc_len = self.len_bytes();
        if doc_len != changes.length() {
            return Err(ChangeError::LengthMismatch {
                expected: changes.length(),
                actual: doc_len,
            });
        }
        if changes.new_length() > MAX_ROPE_BYTES {
            return Err(ChangeError::LengthOverflow);
        }
        // Validate every explicit and hidden split boundary BEFORE mutating `self`.
        let validate = |offset| {
            if !self.is_char_boundary(offset) {
                return Err(ChangeError::InvalidUtf8Boundary { offset });
            }
            if matches!(boundary, EditBoundary::Cursor) && !self.is_valid_cursor_boundary(offset) {
                return Err(ChangeError::SplitCrLf { offset });
            }
            Ok(())
        };
        for &offset in changes.split_boundaries() {
            validate(offset)?;
        }
        let mut doc_off = 0usize;
        let mut total_deleted = 0usize;
        for &sec in changes.desc().sections() {
            let next_doc = doc_off
                .checked_add(sec.old_len)
                .ok_or(ChangeError::LengthOverflow)?;
            validate(doc_off)?;
            validate(next_doc)?;
            if sec.is_replace() {
                total_deleted = total_deleted
                    .checked_add(sec.old_len)
                    .ok_or(ChangeError::LengthOverflow)?;
            }
            doc_off = next_doc;
        }
        Ok(total_deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::TextEdit;

    #[test]
    fn btree_rope_invariants_hold_under_intensive_split_concat_and_crlf_seams() {
        let mut text = String::new();
        for i in 0..400 {
            text.push_str(&format!("line-{i:04}-汉字-🦀"));
            text.push_str(match i % 3 {
                0 => "\r\n",
                1 => "\n",
                _ => "\r",
            });
        }
        let mut rope = Rope::from_text(&text);
        rope.assert_invariants();

        // Repeatedly split and concat at various points including right inside `\r\n`.
        for step in 0..100 {
            let cut = text.floor_char_boundary((step * 73) % (text.len() + 1));
            let (l, r) = rope.clone().split_at_byte(cut).unwrap();
            l.assert_invariants();
            r.assert_invariants();
            let joined = Rope::concat(l, r);
            joined.assert_invariants();
            assert_eq!(joined, text);
        }

        // Apply many edits directly at chunk boundaries and assert strict MIN_CHILDREN invariants.
        for step in 0..80 {
            let pos = text.floor_char_boundary((step * 1021) % (text.len() + 1));
            let end = text.ceil_char_boundary((pos + (step % 17)).min(text.len()));
            let insert = match step % 4 {
                0 => "\r\n",
                1 => "\r",
                2 => "\n",
                _ => "🦀中\r\n",
            };
            let cs =
                ChangeSet::from_edits(text.len(), [TextEdit::replace(pos, end, insert)]).unwrap();
            text = cs.apply(&text).unwrap();
            rope.apply_change_set(&cs).unwrap();
            rope.assert_invariants();
            assert_eq!(rope, text);
        }
    }

    #[test]
    fn shared_arc_doubling_preserves_min_children_reaches_last_byte_and_guards_overflow_and_oom() {
        // P1-1: Repeated shared-Arc doubling + split maintains strict non-root MIN_CHILDREN = 4
        // and reads the very last byte via RopeChunks cleanly without dropping stack frames!
        let mut r = Rope::from_text(&"a".repeat(MAX_LEAF_BYTES));
        for _ in 0..32 {
            r = Rope::try_concat(r.clone(), r.clone()).unwrap();
        }
        // `1024 * 2^32 = 4 TiB` logical bytes shared in tiny RAM!
        assert_eq!(r.len_bytes(), MAX_LEAF_BYTES << 32);
        // Split off a prefix and append a unique sentinel byte at the very end.
        let (left, _) = r.clone().split_at_byte(r.len_bytes() - 777).unwrap();
        let with_tail = Rope::try_concat(left, Rope::from_text("Z")).unwrap();
        assert!(with_tail.height() <= INLINE_STACK_DEPTH as u8);
        let tail_start = with_tail.len_bytes() - 1;
        let last_chunk: String = with_tail
            .chunks_in(tail_start..with_tail.len_bytes())
            .unwrap()
            .collect();
        assert_eq!(last_chunk, "Z");
        assert_eq!(with_tail.byte_at(tail_start), Some(b'Z'));

        // Also verify strict non-root `>= MIN_CHILDREN = 4` invariants directly on a multi-level
        // shared-Arc doubled + split + edge-deleted tree (small enough to walk exhaustively).
        let mut small = Rope::from_text(&"b".repeat(MAX_LEAF_BYTES));
        for _ in 0..8 {
            small = Rope::try_concat(small.clone(), small.clone()).unwrap();
            small.assert_invariants();
        }
        let (sl, sr) = small.clone().split_at_byte(small.len_bytes() / 3).unwrap();
        sl.assert_invariants();
        sr.assert_invariants();
        let rejoined = Rope::try_concat(sl, sr).unwrap();
        rejoined.assert_invariants();
        assert_eq!(rejoined.len_bytes(), small.len_bytes());
        let mut edge = small;
        edge.replace_range(0..MAX_LEAF_BYTES * 5, "").unwrap();
        edge.assert_invariants();
        let tail_start = edge.len_bytes() - MAX_LEAF_BYTES * 5;
        edge.replace_range(tail_start..edge.len_bytes(), "")
            .unwrap();
        edge.assert_invariants();

        // P1-2 (overflow): Doubling past MAX_ROPE_BYTES returns Err(RopeError::LengthOverflow).
        let mut big = r.clone();
        let mut overflowed = false;
        for _ in 0..40 {
            match Rope::try_concat(big.clone(), big.clone()) {
                Ok(next) => big = next,
                Err(RopeError::LengthOverflow) => {
                    overflowed = true;
                    break;
                }
                Err(other) => panic!("unexpected error: {other}"),
            }
        }
        assert!(overflowed, "expected MAX_ROPE_BYTES overflow guard to fire");

        // P1-2 (exception-safe huge deletion): Deleting 4 TiB from a shared-Arc Rope fails cleanly
        // via `try_reserve` BEFORE mutating `self` — leaving `r` completely intact!
        let huge_len = r.len_bytes();
        let huge_delete = ChangeSet::from_edits(huge_len, [TextEdit::delete(0, huge_len)]).unwrap();
        // Inject reserve failure: overcommitting allocators can accept a 4 TiB reservation.
        let err = r
            .apply_with_reservation(&huge_delete, |_, n| {
                assert_eq!(n, huge_len);
                false
            })
            .unwrap_err();
        assert!(
            matches!(err, ChangeError::AllocationFailed { bytes } if bytes == huge_len),
            "expected AllocationFailed, got {err:?}"
        );
        assert_eq!(
            r.len_bytes(),
            huge_len,
            "failed huge deletion must leave Rope completely untouched"
        );
    }

    #[test]
    fn cross_leaf_kmp_search_handles_long_repeated_prefix_hit_and_miss_in_linear_time() {
        // P2-8: Pathological KMP case ("a" * 20_000 + "b") crossing ~26 leaf boundaries!
        let mut text = "a".repeat(20_000);
        text.push('b');
        let rope = Rope::from_text(&text);

        let hit_needle = format!("{}b", "a".repeat(2_500));
        let found = rope.find_from(&hit_needle, 0);
        assert_eq!(found, Some(17_500..20_001));

        let miss_needle = format!("{}c", "a".repeat(2_500));
        assert_eq!(rope.find_from(&miss_needle, 0), None);
    }

    #[test]
    fn traversal_stack_and_allocations() {
        let rope = Rope::from_text(&"🦀".repeat(65536));
        let traverse = || {
            let slice = rope.line_slice(0).unwrap();
            assert_eq!(
                slice.chunks().map(str::len).sum::<usize>(),
                rope.len_bytes()
            );
            assert_eq!(rope.chunks().map(str::len).sum::<usize>(), rope.len_bytes());
        };
        traverse();
        let stats = allocation_counter::measure(traverse);
        println!(
            "frame={} cursor={} slice={} bytes={} allocations={}",
            size_of::<CursorFrame>(),
            size_of::<ChunkCursor>(),
            size_of::<LineSlice>(),
            stats.bytes_total,
            stats.count_total
        );
        assert_eq!((stats.bytes_total, stats.count_total), (0, 0));
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(move || {
                let mut tree = rope;
                for _ in 0..30 {
                    tree = Rope::try_concat(tree.clone(), tree).unwrap();
                }
                let last = tree.len_bytes() - 4;
                assert_eq!(tree.chunks_in(last..last + 4).unwrap().next(), Some("🦀"));
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
