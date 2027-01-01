use crate::{Source, SyntaxKind, TextRange};
use std::sync::Arc;

/// Position-independent token stored without its source text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GreenToken {
    pub(crate) kind: SyntaxKind,
    pub(crate) width: u32,
}

impl GreenToken {
    /// Creates a position-independent token with the given byte width.
    pub const fn new(kind: SyntaxKind, width: u32) -> Self {
        Self { kind, width }
    }

    /// Lexical or recovery role of the token.
    pub const fn kind(&self) -> SyntaxKind {
        self.kind
    }

    /// UTF-8 byte width, zero for inserted syntax.
    pub const fn width(&self) -> u32 {
        self.width
    }
}

/// Child in a shareable, position-independent syntax tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GreenElement {
    /// Shared subtree with relative widths.
    Node(Arc<GreenNode>),
    /// Leaf carrying its kind and width.
    Token(GreenToken),
}
impl GreenElement {
    /// Returns the number of source bytes covered by this child.
    pub fn text_len(&self) -> u32 {
        match self {
            Self::Node(n) => n.text_len,
            Self::Token(t) => t.width,
        }
    }
}
/// Immutable subtree shared between source revisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GreenNode {
    kind: SyntaxKind,
    height: u16,
    text_len: u32,
    children: Arc<[GreenElement]>,
}
impl GreenNode {
    pub(crate) fn new(kind: SyntaxKind, children: Vec<GreenElement>) -> Arc<Self> {
        Arc::new(Self {
            kind,
            height: children
                .iter()
                .filter_map(|child| match child {
                    GreenElement::Node(node) => Some(node.height),
                    _ => None,
                })
                .max()
                .unwrap_or(0)
                .saturating_add(1),
            text_len: children.iter().map(GreenElement::text_len).sum(),
            children: children.into(),
        })
    }
    /// Returns the grammar production represented by this subtree.
    pub fn kind(&self) -> SyntaxKind {
        self.kind
    }
    /// Returns the combined byte width of the children.
    pub fn text_len(&self) -> u32 {
        self.text_len
    }
    pub(crate) fn height(&self) -> u16 {
        self.height
    }
    /// Borrows immediate children in source order, including trivia.
    pub fn children(&self) -> &[GreenElement] {
        &self.children
    }

    pub(crate) fn rewrite_kinds(
        elements: &mut [GreenElement],
        classify: fn(SyntaxKind) -> Option<SyntaxKind>,
    ) {
        for element in elements {
            if let GreenElement::Node(node) = element
                && let Some(kind) = classify(node.kind)
            {
                let node = Arc::make_mut(node);
                node.kind = kind;
                Self::rewrite_kinds(Arc::make_mut(&mut node.children), classify);
            }
        }
    }
}
/// Positioned subtree with a source snapshot and parent chain.
#[derive(Clone, Debug)]
pub struct SyntaxNode {
    source: Source,
    green: Arc<GreenNode>,
    offset: u32,
    parent: Option<Arc<SyntaxNode>>,
    index_in_parent: usize,
}
/// Positioned leaf with access to its original spelling.
#[derive(Clone, Debug)]
pub struct SyntaxToken {
    source: Source,
    green: GreenToken,
    offset: u32,
    parent: Arc<SyntaxNode>,
}
/// Node or token positioned in a source snapshot.
#[derive(Clone, Debug)]
pub enum SyntaxElement {
    /// Nested grammar production.
    Node(SyntaxNode),
    /// Leaf including trivia or recovery syntax.
    Token(SyntaxToken),
}
impl SyntaxNode {
    pub(crate) fn root(source: Source, green: Arc<GreenNode>) -> Self {
        Self {
            source,
            green,
            offset: 0,
            parent: None,
            index_in_parent: 0,
        }
    }
    /// Returns the grammar production of this node.
    pub fn kind(&self) -> SyntaxKind {
        self.green.kind
    }
    /// Borrows the shared position-independent subtree.
    pub fn green(&self) -> &Arc<GreenNode> {
        &self.green
    }
    /// Returns the absolute half-open byte span.
    pub fn range(&self) -> TextRange {
        TextRange::new(self.offset, self.offset + self.green.text_len)
    }
    /// Borrows the original source slice covered by the node.
    pub fn text(&self) -> &str {
        let r = self.range();
        &self.source[r.start as usize..r.end as usize]
    }
    /// Returns the enclosing node, or `None` at the root.
    pub fn parent(&self) -> Option<&SyntaxNode> {
        self.parent.as_deref()
    }

    /// Walk from this node through its enclosing syntax nodes to the root.
    pub fn ancestors(&self) -> impl Iterator<Item = SyntaxNode> + '_ {
        std::iter::successors(Some(self), |node| node.parent()).cloned()
    }
    /// Walks direct nodes and tokens in source order.
    pub fn children_with_tokens(&self) -> impl Iterator<Item = SyntaxElement> + '_ {
        self.clone().into_children_with_tokens()
    }
    fn into_children_with_tokens(self) -> impl Iterator<Item = SyntaxElement> {
        let mut offset = self.offset;
        let parent = Arc::new(self);
        (0..parent.green.children.len()).map(move |index| {
            let child = &parent.green.children[index];
            let result = match child {
                GreenElement::Node(green) => SyntaxElement::Node(Self {
                    source: parent.source.clone(),
                    green: green.clone(),
                    offset,
                    parent: Some(parent.clone()),
                    index_in_parent: index,
                }),
                GreenElement::Token(green) => SyntaxElement::Token(SyntaxToken {
                    source: parent.source.clone(),
                    green: *green,
                    offset,
                    parent: parent.clone(),
                }),
            };
            offset += child.text_len();
            result
        })
    }
    pub(crate) fn into_children(self) -> impl Iterator<Item = SyntaxNode> {
        self.into_children_with_tokens()
            .filter_map(|element| match element {
                SyntaxElement::Node(node) => Some(node),
                SyntaxElement::Token(_) => None,
            })
    }
    /// Walks direct child nodes, skipping tokens.
    pub fn children(&self) -> impl Iterator<Item = SyntaxNode> + '_ {
        self.children_with_tokens().filter_map(|e| match e {
            SyntaxElement::Node(n) => Some(n),
            _ => None,
        })
    }
    /// Walks this node and its descendants in depth-first preorder.
    pub fn descendants(&self) -> impl Iterator<Item = SyntaxNode> {
        let mut stack = vec![self.clone()];
        std::iter::from_fn(move || {
            let node = stack.pop()?;
            let children: Vec<_> = node.children().collect();
            stack.extend(children.into_iter().rev());
            Some(node)
        })
    }

    /// Project out subtrees while retaining the source offsets of surviving nodes.
    pub fn without_subtrees(&self, mut omit: impl FnMut(&Self) -> bool) -> Self {
        fn project(node: &SyntaxNode, omit: &mut impl FnMut(&SyntaxNode) -> bool) -> SyntaxNode {
            let mut changed = false;
            let children = node
                .children_with_tokens()
                .map(|child| match child {
                    SyntaxElement::Node(child) if omit(&child) => {
                        changed = true;
                        GreenElement::Token(GreenToken {
                            kind: SyntaxKind::Whitespace,
                            width: child.green.text_len,
                        })
                    }
                    SyntaxElement::Node(child) => {
                        let projected = project(&child, omit);
                        changed |= !Arc::ptr_eq(&child.green, &projected.green);
                        GreenElement::Node(projected.green)
                    }
                    SyntaxElement::Token(token) => GreenElement::Token(token.green),
                })
                .collect();
            if changed {
                SyntaxNode {
                    green: GreenNode::new(node.kind(), children),
                    ..node.clone()
                }
            } else {
                node.clone()
            }
        }
        project(self, &mut omit)
    }

    /// The contiguous `///` lines immediately above this node, in source order.
    /// Each token retains its original spelling and byte range.
    pub fn leading_doc_comments(&self) -> Vec<SyntaxToken> {
        let mut head = self;
        // A wrapper and its first child may share their leading trivia.
        while let Some(parent) = head.parent().filter(|parent| parent.offset == self.offset) {
            head = parent;
        }
        let Some(parent) = &head.parent else {
            return Vec::new();
        };
        let mut comments = Vec::new();
        let mut following = self.offset;
        for token in preceding_tokens(parent.clone(), head.index_in_parent, self.offset) {
            match token.kind() {
                SyntaxKind::Whitespace | SyntaxKind::Newline => continue,
                SyntaxKind::DocComment => {}
                _ => break,
            }
            let range = token.range();
            let prefix = &self.source[..range.start as usize];
            let indent = prefix
                .rsplit('\n')
                .next()
                .unwrap_or_default()
                .trim_start_matches('\u{feff}');
            let gap = &self.source[range.end as usize..following as usize];
            if !indent.bytes().all(horizontal_space)
                || !gap
                    .strip_prefix("\r\n")
                    .or_else(|| gap.strip_prefix('\n'))
                    .is_some_and(|indent| indent.bytes().all(horizontal_space))
            {
                break;
            }
            following = range.start;
            comments.push(token);
        }
        comments.reverse();
        comments
    }

    /// Concatenates token spellings, skipping inserted placeholders.
    pub fn lossless_print(&self) -> String {
        let mut output = String::with_capacity(self.green.text_len as usize);
        let mut offset = self.offset as usize;
        let mut pending: Vec<_> = self.green.children().iter().rev().collect();
        while let Some(element) = pending.pop() {
            match element {
                GreenElement::Node(node) => pending.extend(node.children().iter().rev()),
                GreenElement::Token(token) => {
                    let end = offset + token.width as usize;
                    if token.kind != SyntaxKind::Missing {
                        output.push_str(&self.source[offset..end]);
                    }
                    offset = end;
                }
            }
        }
        output
    }
}

// An optional tail such as `else` can consume a newline and its preceding
// docs while looking ahead. Read across trailing trivia of earlier siblings.
fn preceding_tokens(
    parent: Arc<SyntaxNode>,
    index: usize,
    mut offset: u32,
) -> impl Iterator<Item = SyntaxToken> {
    let mut stack = vec![(parent, index)];
    std::iter::from_fn(move || {
        while let Some((parent, before)) = stack.last_mut() {
            let Some(index) = before.checked_sub(1) else {
                stack.pop();
                continue;
            };
            *before = index;
            match &parent.green.children()[index] {
                GreenElement::Node(green) => {
                    let node = SyntaxNode {
                        source: parent.source.clone(),
                        green: green.clone(),
                        offset: offset - green.text_len(),
                        parent: Some(parent.clone()),
                        index_in_parent: index,
                    };
                    let len = green.children().len();
                    stack.push((Arc::new(node), len));
                }
                GreenElement::Token(green) => {
                    offset -= green.width;
                    return Some(SyntaxToken {
                        source: parent.source.clone(),
                        green: *green,
                        offset,
                        parent: parent.clone(),
                    });
                }
            }
        }
        None
    })
}

fn horizontal_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}
impl SyntaxToken {
    /// Returns the lexical or recovery category.
    pub fn kind(&self) -> SyntaxKind {
        self.green.kind
    }
    /// Returns the absolute byte span of this token.
    pub fn range(&self) -> TextRange {
        TextRange::new(self.offset, self.offset + self.green.width)
    }
    /// Borrows the token spelling, empty for inserted syntax.
    pub fn text(&self) -> &str {
        let r = self.range();
        &self.source[r.start as usize..r.end as usize]
    }
    /// Returns the node directly containing this token.
    pub fn parent(&self) -> &SyntaxNode {
        &self.parent
    }
}
impl SyntaxElement {
    /// Returns the grammar or lexical category of the child.
    pub fn kind(&self) -> SyntaxKind {
        match self {
            Self::Node(n) => n.kind(),
            Self::Token(t) => t.kind(),
        }
    }
    /// Returns the child’s absolute byte span.
    pub fn range(&self) -> TextRange {
        match self {
            Self::Node(n) => n.range(),
            Self::Token(t) => t.range(),
        }
    }
    /// Borrows the child’s original source slice.
    pub fn text(&self) -> &str {
        match self {
            Self::Node(n) => n.text(),
            Self::Token(t) => t.text(),
        }
    }
}
