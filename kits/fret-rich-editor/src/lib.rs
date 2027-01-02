#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
use fret_core::{
    paint::EditorPaintContext,
    text::{Affinity, TextLayoutCache},
};
use fret_render::{Color, DrawList, Rect};
use fret_rich_doc::{
    self as doc, BlockKind as Kind, DocError, DocPoint as Point, DocSelection, DocState, ParentId,
    RichBlockId as Id, RichDocument, Step,
};
use std::{
    collections::HashMap,
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};
mod a11y;
mod authoring;
mod clipboard;
mod code_pool;
mod config;
mod extensions;
mod geometry;
mod ime;
mod input;
mod layout;
mod navigation;
mod paint;
mod reactions;
mod shaping;
#[cfg(feature = "formats")]
mod stream;
mod theme;
pub use a11y::CompanionSemanticItem;
pub use authoring::*;
pub use clipboard::*;
pub use code_pool::{BuiltinCodeSyntaxFactory, CodeSyntaxFactory, PromotionOutcome};
pub use config::*;
pub use extensions::*;
pub use ime::ActiveNativeWindow;
pub use layout::FrameStats;
pub use navigation::*;
pub use reactions::*;
pub use theme::*;
fn unique() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |i| i.checked_add(1))
        .expect("surface identity exhausted")
}
fn row(s: &DocState, id: Id) -> Option<usize> {
    match s.visible_row_of(id).ok()? {
        doc::VisibleRowLoc::VirtualRow(i) | doc::VisibleRowLoc::OwnedByRow { row: i, .. } => {
            Some(i as usize)
        }
        _ => None,
    }
}
fn first(s: &DocState) -> Option<Point> {
    s.editable_at(0).map(|n| Point::new(n.id(), 0))
}
/// Single writer of a virtualized block surface. All published geometry uses viewport coordinates.
pub struct RichEditorView {
    doc: RichDocument,
    config: RichEditorConfig,
    theme: RichEditorTheme,
    view_id: u64,
    flow: layout::Flow,
    shapes: shaping::Shapes,
    pool: code_pool::Pool,
    syntax_factory: Box<dyn CodeSyntaxFactory>,
    selection: Option<[Point; 2]>,
    whole_document_selected: bool,
    nav: RichFlowNavigator,
    ime: ime::Session,
    tokens: a11y::A11yRunTokenTable,
    layers: Vec<Box<dyn RichEditorLayer>>,
    protected: bool,
    paint_rev: u64,
    blink: bool,
    focused: bool,
    reactions: Vec<Box<dyn RichReaction>>,
    authoring: authoring::Authoring,
    #[cfg(feature = "formats")]
    markdown: Option<stream::RichMarkdownStream>,
}
impl std::fmt::Debug for RichEditorView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RichEditorView")
            .field("view_id", &self.view_id)
            .field("revision", &self.state().revision())
            .finish_non_exhaustive()
    }
}
impl RichEditorView {
    /// Open an authoritative document with its own independent native attachment.
    pub fn new(doc: RichDocument, config: RichEditorConfig, theme: RichEditorTheme) -> Self {
        let selection = match doc.selection() {
            Some(DocSelection::Text(a, b))
                if [a, b]
                    .iter()
                    .all(|p| doc.state().native_text().offsets(**p).is_ok()) =>
            {
                Some([*a, *b])
            }
            _ => first(doc.state()).map(|p| [p; 2]),
        };
        let mut v = Self {
            flow: layout::Flow::new(&config),
            doc,
            config,
            theme,
            view_id: unique(),
            shapes: Default::default(),
            pool: Default::default(),
            syntax_factory: Box::new(BuiltinCodeSyntaxFactory),
            selection,
            whole_document_selected: false,
            nav: Default::default(),
            ime: Default::default(),
            tokens: Default::default(),
            layers: vec![],
            protected: false,
            paint_rev: 1,
            blink: true,
            focused: true,
            reactions: vec![],
            authoring: Default::default(),
            #[cfg(feature = "formats")]
            markdown: None,
        };
        if v.config.markdown_shortcuts {
            v.add_reaction(MarkdownShortcutReaction);
        }
        v.refresh_window();
        v
    }
    /// Current authoritative version.
    pub fn state(&self) -> &DocState {
        self.doc.state()
    }
    /// Current directed anchor and focus.
    pub fn selection(&self) -> Option<[Point; 2]> {
        self.selection
    }
    /// Geometry for the prepared window.
    pub fn query(&self) -> RichLayoutQuery<'_> {
        RichLayoutQuery(self)
    }
    /// Paint generation, independent of text shaping.
    pub fn paint_rev(&self) -> u64 {
        self.paint_rev
    }
    /// Update the device pixel ratio for paragraphs and mounted editors. Invalid scales use 1×.
    pub fn set_scale_factor(&mut self, scale: f32) {
        let scale = if scale.is_finite() && scale > 0. {
            scale
        } else {
            1.
        };
        if self.config.scale_factor == scale {
            return;
        }
        self.config.scale_factor = scale;
        self.authoring.chrome = Default::default();
        for slot in &mut self.pool.slots {
            let mut config = slot.view.config().clone();
            config.scale_factor = scale;
            slot.view.set_config(config);
        }
        self.flow.reset_metrics(self.doc.state());
        self.flow.prepared = None;
        self.flow.selection.clear();
        self.flow.caret = None;
        self.flow.items.clear();
        self.shapes.entries.clear();
        self.paint_rev += 1;
    }
    /// Replace colors without invalidating shaped paragraphs.
    pub fn set_theme(&mut self, theme: RichEditorTheme) {
        for slot in &mut self.pool.slots {
            slot.view.set_theme(theme.embedded())
        }
        self.theme = theme;
        self.paint_rev += 1;
        self.shapes.theme_rev += 1;
    }
    /// Set focus and suspend the caret when inactive.
    pub fn set_focused(&mut self, value: bool) {
        if !value {
            self.reset_authoring();
            self.cancel_composition();
            self.flush_pending_stream();
        }
        self.focused = value;
        self.blink = true;
        let caret_block = self.selection.map(|[_, b]| b.block());
        for slot in &mut self.pool.slots {
            slot.set_focus(value && caret_block == Some(slot.id));
        }
        self.paint_rev += 1;
    }
    /// Update the blink phase from host time. A zero half-period keeps a solid caret.
    pub fn tick_blink(&mut self, now_ms: u64, half_period_ms: u64) {
        let on = now_ms
            .checked_div(half_period_ms)
            .is_none_or(|v| v % 2 == 0);
        if self.blink != on {
            self.blink = on;
            self.paint_rev += 1
        }
    }
    /// Suppress public text and use private glyph residency.
    pub fn set_protected(&mut self, value: bool) {
        if value != self.protected {
            if self.cancel_composition() {
                self.flush_pending_stream();
            }
            self.reset_authoring();
            self.protected = value;
            self.ime.generation += 1;
            self.flow.hosts.clear();
            self.view_id = unique();
            self.tokens.retire();
            self.pool.slots.clear();
            self.shapes.entries.clear();
            self.flow.items.clear();
            self.refresh_window()
        }
    }
}
