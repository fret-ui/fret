use std::{ops::Range, sync::Arc};

use fret_core::{
    Direction, NodeKind, NodeStyle, UiTree,
    behaviors::EditHistory,
    layout::{AlignItems, FlexDirection, LayoutPass, Length, ViewportMetrics},
    text::{FontStyle, FontWeight, RichText, TextLayoutCache, TextSpan, grapheme_floor},
};
use fret_editor::mounted_leaf::{
    EditorAffinity, EditorError, EditorLayoutRevision, EditorLeafKey, EditorPosition, EditorRange,
    MountedLeafGeometry, MountedLeafGeometryBuilder,
};
use fret_render::{Affine2d, PixelSnap};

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
        if range.start > range.end || grapheme_floor(&leaf.text, range.start) != range.start {
            return Err(EditorError::InvalidOffset(key, range.start));
        }
        if grapheme_floor(&leaf.text, range.end) != range.end {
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

struct Composition {
    replacement: Range<usize>,
    text: String,
}

pub(super) struct Host {
    pub(super) document: Document,
    history: EditHistory<Change>,
    preedit: Option<Composition>,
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
            preedit: None,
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
        self.preedit = None;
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
        let mut preview = self.document.body.text.to_string();
        let start = preview.len();
        preview.push_str(value);
        self.preedit = Some(Composition {
            replacement: start..start,
            text: value.to_owned(),
        });
        // A combining mark can join the last committed grapheme. Only
        // the visual highlight extends into committed text.
        EditorRange::new(
            EditorPosition::new(
                BODY,
                grapheme_floor(&preview, start),
                EditorAffinity::Downstream,
            ),
            EditorPosition::new(BODY, preview.len(), EditorAffinity::Upstream),
        )
    }

    pub fn commit(&mut self, value: &str) -> Result<(), EditorError> {
        let end = self.document.body.text.len();
        let range = self
            .preedit
            .take()
            .map_or(end..end, |preedit| preedit.replacement);
        self.edit(BODY, range, value)
    }

    pub fn undo(&mut self) -> bool {
        self.preedit = None;
        self.history
            .try_undo::<()>(|changes| {
                self.document = changes[0].before.clone();
                Ok(())
            })
            .unwrap()
    }

    pub fn redo(&mut self) -> bool {
        self.preedit = None;
        self.history
            .try_redo::<()>(|changes| {
                self.document = changes[0].after.clone();
                Ok(())
            })
            .unwrap()
    }

    pub fn layout(&mut self) -> Result<MountedLeafGeometry, EditorError> {
        self.layout_at(480.0, 1.0)
    }

    pub fn layout_at(
        &mut self,
        width: f32,
        scale: f32,
    ) -> Result<MountedLeafGeometry, EditorError> {
        let mut preview = self.document.clone();
        if let Some(preedit) = &self.preedit {
            preview.replace(BODY, preedit.replacement.clone(), &preedit.text)?;
        }
        let Document {
            title,
            mention,
            body,
        } = preview;

        let mut tree = UiTree::new();
        let row = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(width);
                style.flex_direction = FlexDirection::Row;
                style.align_items = AlignItems::START;
            }),
        );
        let first = tree
            .spawn_child(
                row,
                NodeKind::RichText(Arc::new(title)),
                NodeStyle::default().with(|style| style.flex_shrink = 0.0),
            )
            .unwrap();
        let chip = tree
            .spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.flex_shrink = 0.0;
                    style.width = Length::Px(44.0);
                    style.height = Length::Px(20.0);
                }),
            )
            .unwrap();
        let last = tree
            .spawn_child(
                row,
                NodeKind::RichText(Arc::new(body)),
                NodeStyle::default().with(|style| {
                    style.flex_shrink = 1.0;
                    style.min_width = Length::Px(0.0);
                }),
            )
            .unwrap();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([width, 480.0])).with_text(&mut self.cache, scale),
        );

        self.generation += 1;
        let mut builder =
            MountedLeafGeometryBuilder::new(EditorLayoutRevision::new(self.generation));
        builder.push_text(TITLE, &tree, first, &mut self.cache)?;
        let snap = PixelSnap::new(scale, Affine2d::IDENTITY)
            .ok_or(EditorError::InvalidGeometry(mention))?;
        let mut bounds = snap.rect(tree.bounds(chip).unwrap());
        // Project the shared edge independently. At fractional DPI, adding
        // a snapped width can round one ulp past the next text origin.
        bounds.width = snap.rect(tree.bounds(last).unwrap()).x - bounds.x;
        builder.push_inline(mention, bounds, 14.0, Direction::Ltr)?;
        builder.push_text(BODY, &tree, last, &mut self.cache)?;
        Ok(builder.build())
    }
}
