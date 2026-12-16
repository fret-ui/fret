use std::{ops::Range, sync::Arc};

use fret_core::{
    Direction, NodeKind, NodeStyle, UiTree,
    behaviors::EditHistory,
    layout::{AlignItems, FlexDirection, LayoutPass, Length, ViewportMetrics},
    text::{FontStyle, FontWeight, RichText, TextLayoutCache, TextSpan},
};
use fret_editor::{
    EditorAffinity, EditorError, EditorGeometry, EditorGeometryBuilder, EditorLayoutRevision,
    EditorLeafKey, EditorPosition, EditorRange,
};

pub const TITLE: EditorLeafKey = EditorLeafKey::new(42);
pub const BODY: EditorLeafKey = EditorLeafKey::new(7);

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Document {
    pub(super) title: RichText,
    pub(super) mention: EditorLeafKey,
    pub(super) body: RichText,
}

fn styled(text: &str, span: TextSpan) -> RichText {
    RichText {
        text: text.into(),
        spans: vec![TextSpan {
            range: 0..text.len(),
            ..span
        }],
        ..Default::default()
    }
}

impl Document {
    // Both leaves use one style over their entire contents.
    fn replace(
        &mut self,
        key: EditorLeafKey,
        range: Range<usize>,
        value: &str,
    ) -> Result<(), EditorError> {
        let leaf = match key {
            TITLE => &mut self.title,
            BODY => &mut self.body,
            _ => return Err(EditorError::UnknownLeaf(key)),
        };
        if range.start > range.end || !leaf.text.is_char_boundary(range.start) {
            return Err(EditorError::InvalidOffset(key, range.start));
        }
        if !leaf.text.is_char_boundary(range.end) {
            return Err(EditorError::InvalidOffset(key, range.end));
        }
        let mut text = leaf.text.to_string();
        text.replace_range(range, value);
        leaf.spans[0].range = 0..text.len();
        leaf.text = text.into();
        Ok(())
    }
}

struct Change {
    before: Document,
    after: Document,
}

pub(super) struct Host {
    pub(super) document: Document,
    history: EditHistory<Change>,
    preedit: String,
    generation: u64,
    cache: TextLayoutCache,
}

impl Host {
    pub fn new() -> Self {
        let title = styled(
            "Hello",
            TextSpan {
                weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
        );
        let body = styled(
            "draft",
            TextSpan {
                font_style: Some(FontStyle::Italic),
                ..Default::default()
            },
        );
        Self {
            document: Document {
                title,
                mention: EditorLeafKey::new(99),
                body,
            },
            history: EditHistory::new(16),
            preedit: String::new(),
            generation: 0,
            cache: TextLayoutCache::with_bundled_fonts(),
        }
    }

    pub fn edit(
        &mut self,
        key: EditorLeafKey,
        range: Range<usize>,
        value: &str,
    ) -> Result<(), EditorError> {
        let before = self.document.clone();
        self.document.replace(key, range, value)?;
        self.history.push(Change {
            before,
            after: self.document.clone(),
        });
        Ok(())
    }

    // This host composes at the end of the italic leaf. Only commit records history.
    pub fn compose(&mut self, value: &str) -> EditorRange {
        self.preedit = value.to_owned();
        let start = self.document.body.text.len();
        EditorRange::new(
            EditorPosition::new(BODY, start, EditorAffinity::Downstream),
            EditorPosition::new(BODY, start + value.len(), EditorAffinity::Upstream),
        )
    }

    pub fn commit(&mut self, value: &str) -> Result<(), EditorError> {
        self.preedit.clear();
        let end = self.document.body.text.len();
        self.edit(BODY, end..end, value)
    }

    pub fn undo(&mut self) -> bool {
        self.history
            .try_undo::<()>(|changes| {
                self.document = changes[0].before.clone();
                Ok(())
            })
            .unwrap()
    }

    pub fn redo(&mut self) -> bool {
        self.history
            .try_redo::<()>(|changes| {
                self.document = changes[0].after.clone();
                Ok(())
            })
            .unwrap()
    }

    pub fn layout(&mut self) -> Result<EditorGeometry, EditorError> {
        let mut preview = self.document.clone();
        let end = preview.body.text.len();
        preview.replace(BODY, end..end, &self.preedit)?;
        let Document {
            title,
            mention,
            body,
        } = preview;

        let mut tree = UiTree::new();
        let row = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.flex_direction = FlexDirection::Row;
                style.align_items = AlignItems::START;
            }),
        );
        let first = tree
            .spawn_child(
                row,
                NodeKind::RichText(Arc::new(title)),
                NodeStyle::default(),
            )
            .unwrap();
        let chip = tree
            .spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(44.0);
                    style.height = Length::Px(20.0);
                }),
            )
            .unwrap();
        let last = tree
            .spawn_child(
                row,
                NodeKind::RichText(Arc::new(body)),
                NodeStyle::default(),
            )
            .unwrap();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([480.0, 80.0])).with_text(&mut self.cache, 1.0),
        );

        self.generation += 1;
        let mut builder = EditorGeometryBuilder::new(EditorLayoutRevision::new(self.generation));
        builder.push_text(TITLE, &tree, first, &mut self.cache)?;
        builder.push_inline(mention, tree.bounds(chip).unwrap(), 14.0, Direction::Ltr)?;
        builder.push_text(BODY, &tree, last, &mut self.cache)?;
        Ok(builder.build())
    }
}
