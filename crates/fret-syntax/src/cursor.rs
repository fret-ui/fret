//! Allocation-free traversal of a source-backed green tree.
use crate::{GreenElement, GreenNode, Parse, SyntaxKind, TextRange};

/// UTF-8 byte position in a syntax snapshot.
pub type TextSize = u32;

/// A borrowed node with no parent chain.
#[derive(Clone, Copy, Debug)]
pub struct GreenCursor<'a> {
    source: &'a str,
    node: &'a GreenNode,
    offset: TextSize,
}

/// A borrowed child in the same source snapshot.
#[derive(Clone, Copy, Debug)]
pub enum GreenElementRef<'a> {
    /// Cursor into a nested production.
    Node(GreenCursor<'a>),
    /// Borrowed leaf, including trivia.
    Token(GreenTokenRef<'a>),
}

/// A token, including trivia and zero-width recovery tokens.
#[derive(Clone, Copy, Debug)]
pub struct GreenTokenRef<'a> {
    kind: SyntaxKind,
    text: &'a str,
    range: TextRange,
}

impl Parse {
    /// Borrow the root without constructing a red node or cloning its storage.
    pub fn cursor(&self) -> GreenCursor<'_> {
        GreenCursor {
            source: self.source(),
            node: &self.green,
            offset: 0,
        }
    }
}

impl<'a> GreenCursor<'a> {
    /// Returns the production at the cursor.
    pub fn kind(self) -> SyntaxKind {
        self.node.kind()
    }
    /// Returns the subtree’s absolute UTF-8 byte span.
    pub fn range(self) -> TextRange {
        TextRange::new(self.offset, self.offset + self.node.text_len())
    }
    /// Borrows the source covered by this subtree.
    pub fn text(self) -> &'a str {
        &self.source[self.offset as usize..self.range().end as usize]
    }
    /// Borrows the underlying position-independent tree.
    pub fn green(self) -> &'a GreenNode {
        self.node
    }
    /// Visits direct children in source order, including trivia and recovery tokens.
    pub fn children_with_tokens(self) -> impl ExactSizeIterator<Item = GreenElementRef<'a>> + 'a {
        let mut next = self.offset;
        let source = self.source;
        self.node.children().iter().map(move |child| {
            let offset = next;
            next += child.text_len();
            match child {
                GreenElement::Node(node) => GreenElementRef::Node(Self {
                    source,
                    node,
                    offset,
                }),
                GreenElement::Token(token) => GreenElementRef::Token(GreenTokenRef {
                    kind: token.kind,
                    text: &source[offset as usize..next as usize],
                    range: TextRange::new(offset, next),
                }),
            }
        })
    }
    /// Visits direct subtrees in source order, skipping leaves.
    pub fn children(self) -> impl Iterator<Item = Self> + 'a {
        self.children_with_tokens().filter_map(|child| match child {
            GreenElementRef::Node(node) => Some(node),
            GreenElementRef::Token(_) => None,
        })
    }
}
impl<'a> GreenTokenRef<'a> {
    /// Returns the lexical or recovery category.
    pub fn kind(self) -> SyntaxKind {
        self.kind
    }
    /// Returns the token’s absolute byte span.
    pub fn range(self) -> TextRange {
        self.range
    }
    /// Borrows the original spelling, empty for a missing token.
    pub fn text(self) -> &'a str {
        self.text
    }
}
impl<'a> GreenElementRef<'a> {
    /// Returns the child’s syntactic or lexical category.
    pub fn kind(self) -> SyntaxKind {
        match self {
            Self::Node(n) => n.kind(),
            Self::Token(t) => t.kind(),
        }
    }
    /// Returns the child’s absolute byte span.
    pub fn range(self) -> TextRange {
        match self {
            Self::Node(n) => n.range(),
            Self::Token(t) => t.range(),
        }
    }
    /// Borrows the child’s source slice without copying.
    pub fn text(self) -> &'a str {
        match self {
            Self::Node(n) => n.text(),
            Self::Token(t) => t.text(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SyntaxElement, SyntaxNode, parse};
    use std::sync::Arc;

    #[test]
    fn borrowed_preorder_matches_red_tree_including_tokens() {
        fn compare(green: GreenCursor<'_>, red: &SyntaxNode) {
            assert_eq!(
                (green.kind(), green.range(), green.text()),
                (red.kind(), red.range(), red.text())
            );
            let mut expected = red.children_with_tokens();
            for child in green.children_with_tokens() {
                let other = expected.next().unwrap();
                assert_eq!(
                    (child.kind(), child.range(), child.text()),
                    (other.kind(), other.range(), other.text())
                );
                match (child, other) {
                    (GreenElementRef::Node(node), SyntaxElement::Node(red)) => compare(node, &red),
                    (GreenElementRef::Token(_), SyntaxElement::Token(_)) => (),
                    _ => panic!("node/token mismatch"),
                }
            }
            assert!(expected.next().is_none());
        }
        for source in [
            "",
            "@fret(1)",
            "@fret(1)
const n: Int =",
            "@fret(1)
component F() { text( }",
            "@fret(1)\r\n// 🦀\r\nexport component Panel<K>(inout selected: K, title: String) { col { if true { text(title) } else { slot } } }",
            "@fret(1)\nexport skin Button(tone: Bool = true) { when tone && !.disabled { opacity: 0.2 } }\nfn inc(n: Int) -> Int = n + 1",
            "@fret(1)\ncomponent Partial( { text(\"é\")",
        ] {
            let parsed = parse(source);
            let root = parsed.root();
            let count = Arc::strong_count(root.green());
            let cursor = parsed.cursor();
            assert_eq!(Arc::strong_count(root.green()), count);
            compare(cursor, &root);
        }
    }

    #[test]
    fn incremental_snapshot_keeps_old_offsets_and_empty_recovery_nodes() {
        use crate::{TextEdit, reparse_incremental};
        let source = "@fret(1)
const n: Int = 1
component Foo() { row }";
        let parsed = parse(source);
        let old = parsed.cursor();
        let pos = source.find("= 1").unwrap() as u32 + 2;
        let next = reparse_incremental(
            &parsed,
            TextEdit {
                range: TextRange::new(pos, pos + 1),
                replacement: "12345".into(),
            },
        );
        assert_eq!(old.text(), source);
        assert_eq!(next.cursor().text(), source.replace("= 1", "= 12345"));
        assert_eq!(
            next.cursor().children().last().unwrap().range().start,
            old.children().last().unwrap().range().start + 4
        );
        let empty = parse("");
        assert_eq!(empty.cursor().range(), TextRange::new(0, 0));
        assert_eq!(empty.cursor().children().count(), 0);
        let module = parse("@fret(1)");
        assert!(module.is_ok());
        assert_eq!(module.cursor().children().count(), 1);
        // The payload of a bare scroll scope is a real zero-width node.
        fn has_empty_payload(cursor: GreenCursor<'_>) -> bool {
            cursor.children().any(|n| {
                n.kind() == SyntaxKind::DirectivePayload
                    && n.range().start == n.range().end
                    && n.text().is_empty()
                    || has_empty_payload(n)
            })
        }
        let bare = parse(
            "@fret(1)
component Sample() { row @scroll_scope }",
        );
        assert!(bare.is_ok());
        assert!(has_empty_payload(bare.cursor()));
        let partial = parse(
            "@fret(1)
component Sample() { row(",
        );
        fn has_missing(cursor: GreenCursor<'_>) -> bool {
            cursor.children_with_tokens().any(|e| match e {
                GreenElementRef::Token(t) => t.kind() == SyntaxKind::Missing && t.text().is_empty(),
                GreenElementRef::Node(n) => has_missing(n),
            })
        }
        assert!(has_missing(partial.cursor()));
    }
}
