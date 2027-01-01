#![forbid(unsafe_code)]

#[path = "damage.rs"]
mod damage;

use crate::{
    cards, document,
    frame::{PresentableFrame, Size, next_frame_source_id},
};
use fret_core::{
    semantics::{SemanticsActions, SemanticsRole},
    text::{TextDirection, TextInputRequest, TextInputTarget, TextLayoutCache},
};
use fret_render::{DamageRegion, DrawList, Rect};
use fret_rich_doc::{
    DecodeLimits, DocError, DocumentId, MarkKind, ParentId, RichDocument, VisibleRowLoc,
};
use fret_rich_editor::{
    CompanionSemanticItem, FrameStats, MarkPresence, RichClipboardOffer, RichEditorConfig,
    RichEditorTheme, RichEditorView, RichKey,
};
use serde::Serialize;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

const MARKS: [&str; 6] = ["Bold", "Italic", "Underline", "Strike", "Code", "Link"];

fn hit(r: Rect, [x, y]: [f32; 2]) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}

fn scale_factor(dpr: f32) -> f32 {
    if dpr.is_finite() {
        dpr.clamp(1., 2.)
    } else {
        1.
    }
}

fn editor(
    stress: bool,
    theme: RichEditorTheme,
    direction: TextDirection,
    scale: f32,
) -> RichEditorView {
    let doc = if stress {
        document::build_mega_document()
    } else {
        RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            document::observations(0),
        )
        .expect("valid survey notebook")
    };
    let config = RichEditorConfig::default().with(|c| {
        c.direction = direction;
        c.scale_factor = scale;
        c.markdown_shortcuts = true;
        c.show_authoring_chrome = true;
        c.code_pool_capacity = 16;
        c.projection.max_runs = 128;
    });
    RichEditorView::new(doc, config, theme)
}

#[derive(Serialize)]
struct Snapshot {
    total_blocks: u64,
    visible_rows: u64,
    mounted_code_slots: usize,
    visited_rows: usize,
    shape_hits: usize,
    shape_misses: usize,
    companion_a11y_nodes: usize,
    is_streaming: bool,
    is_composing: bool,
    has_pending_syntax: bool,
    has_pending_backfill: bool,
    slash_menu_open: bool,
    selection_toolbar_visible: bool,
    active_marks: [bool; 6],
    scroll_y: f64,
    scroll_limit: f64,
    caret: Option<[f32; 2]>,
}

#[derive(Serialize)]
struct Clipboard {
    plain: String,
    html: String,
    rich_json: String,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct RichDocumentWeb {
    view: RichEditorView,
    cards: Option<cards::Cards>,
    theme: RichEditorTheme,
    direction: TextDirection,
    semantics: Vec<CompanionSemanticItem>,
    text: TextLayoutCache,
    list: DrawList,
    size: Size,
    source: u64,
    painted: u64,
    stats: FrameStats,
    ink: damage::Ink,
    selecting: bool,
    follow_tail: bool,
    pending_backfill: bool,
    reveal_caret: bool,
}

impl Default for RichDocumentWeb {
    fn default() -> Self {
        Self::new(None)
    }
}

fn issue(e: DocError) -> String {
    e.to_string()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl RichDocumentWeb {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(dpr: Option<f32>) -> Self {
        // Keep glyph rasterization and both presentation paths at the same density.
        let scale = scale_factor(dpr.unwrap_or(1.));
        let theme = RichEditorTheme::light();
        let direction = TextDirection::Auto;
        let view = editor(false, theme.clone(), direction, scale);
        Self {
            view,
            cards: None,
            theme,
            direction,
            semantics: vec![],
            text: TextLayoutCache::new(),
            list: DrawList::new(),
            size: Size::with_max_edge(1., 1., scale, 4096),
            source: next_frame_source_id(),
            painted: 0,
            stats: FrameStats::default(),
            ink: damage::Ink::default(),
            selecting: false,
            follow_tail: false,
            pending_backfill: false,
            reveal_caret: false,
        }
    }

    pub fn register_font(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.text.register_font_bytes(bytes) == 0 {
            return Err("Could not register editor font".into());
        }
        Ok(())
    }

    pub fn set_document(&mut self, stress: bool) {
        self.composition_cancel();
        let focused = self.view.is_focused();
        self.view = editor(stress, self.theme.clone(), self.direction, self.size.scale);
        self.view.set_focused(focused);
        self.stats = FrameStats::default();
        self.cards = None;
        self.pending_backfill = false;
        self.semantics.clear();
        self.selecting = false;
        self.follow_tail = false;
        self.reveal_caret = false;
        let [width, height] = self.size.viewport().size();
        if width > 1. && height > 1. {
            self.prepare_viewport(Rect::new(0., 0., width, height), false);
        }
    }

    pub fn set_scale(&mut self, dpr: f32) {
        let scale = scale_factor(dpr);
        if scale == self.size.scale {
            return;
        }
        let [width, height] = self.size.viewport().size();
        self.size = Size::with_max_edge(width, height, scale, 4096);
        self.view.set_scale_factor(scale);
        if let Some(cards) = &self.cards {
            cards.set_scale_factor(&mut self.text, scale);
        }
        self.ink = damage::Ink::default();
    }

    pub fn set_theme(&mut self, name: &str) {
        self.theme = match name {
            "dark" => RichEditorTheme::dark(),
            "high_contrast" => RichEditorTheme::high_contrast(),
            _ => RichEditorTheme::light(),
        };
        if let Some(cards) = &self.cards {
            cards.set_theme(&self.theme);
        }
        self.view.set_theme(self.theme.clone());
    }

    pub fn set_direction(&mut self, name: &str) {
        self.direction = match name {
            "rtl" => TextDirection::Rtl,
            "ltr" => TextDirection::Ltr,
            _ => TextDirection::Auto,
        };
        self.view.set_direction(self.direction);
    }

    pub fn focus(&mut self, focused: bool) {
        if !focused {
            self.composition_cancel();
            self.selecting = false;
        }
        self.view.set_focused(focused);
    }

    pub fn paint(&mut self, width: f32, height: f32) {
        self.size = Size::with_max_edge(
            width.clamp(1., 2048.),
            height.clamp(1., 2048.),
            self.size.scale,
            4096,
        );
        let [w, h] = self.size.viewport().size();
        let bounds = Rect::new(0., 0., w, h);
        let v = &mut self.view;
        if self.follow_tail && !v.is_composing() {
            v.set_scroll(v.scroll_limit());
        } else if self.reveal_caret
            && let Some([_, point]) = v.selection()
            && v.query().block_rect(point.block()).is_none()
            && let Ok(VisibleRowLoc::VirtualRow(row) | VisibleRowLoc::OwnedByRow { row, .. }) =
                v.state().visible_row_of(point.block())
        {
            v.jump_to_row(row as usize);
        }
        self.prepare_viewport(bounds, true);
        let v = &mut self.view;
        // A newly measured tail can grow beyond the previous scroll limit.
        if self.follow_tail && !v.is_composing() && v.scroll_y() < v.scroll_limit() {
            v.set_scroll(v.scroll_limit());
            self.reprepare(bounds);
        } else if self.reveal_caret
            && let Some(r) = v.query().caret_rect()
        {
            let delta = r.y.min(0.) + (r.y + r.height - h).max(0.);
            if delta != 0. {
                v.scroll_by(delta.into());
                self.reprepare(bounds);
            }
        }
        self.follow_tail = false;
        self.reveal_caret = false;
        let v = &mut self.view;
        v.companion_semantics(&mut self.semantics);
        self.list.clear();
        v.paint(&mut self.list);
        self.painted += 1;
    }

    pub fn scroll_by(&mut self, dy: f64) -> bool {
        let before = self.view.scroll_y();
        if (dy < 0. && before <= 0.) || (dy > 0. && before >= self.view.scroll_limit()) {
            return false;
        }
        self.view.scroll_by(dy);
        before != self.view.scroll_y()
    }

    pub fn set_scroll(&mut self, y: f64) {
        self.view.set_scroll(y);
    }

    // Return the hit formatting action so the host can ask for a link destination.
    pub fn pointer_down(
        &mut self,
        x: f32,
        y: f32,
        double: bool,
        extend: bool,
    ) -> Result<Option<String>, String> {
        self.composition_cancel();
        let point = [x, y];
        let v = &mut self.view;
        self.selecting = false;
        if self
            .semantics
            .iter()
            .any(|i| i.node.role == SemanticsRole::Menu && hit(i.bounds, point))
        {
            if let Some(item) = self
                .semantics
                .iter()
                .find(|i| i.node.role == SemanticsRole::MenuItem && hit(i.bounds, point))
            {
                v.apply_companion_sub_action(
                    item.block_id,
                    item.sub_id,
                    SemanticsActions::ACTIVATE,
                )
                .map_err(issue)?;
            }
        } else if let Some(painted) = self
            .semantics
            .iter()
            .find(|i| i.node.role == SemanticsRole::Toolbar && hit(i.bounds, point))
        {
            return Ok(v
                .selection_toolbar()
                .filter(|bar| bar.anchor_rect == painted.bounds)
                .and_then(|bar| bar.button_at(point))
                .map(|index| MARKS[index].to_owned()));
        } else if let Some(grip) = v.hover_block_at(point)
            && grip.contains(point)
        {
            v.begin_block_drag(grip.block_id, point);
        } else if let Some((id, _)) = v.query().host_blocks().find(|(_, r)| hit(*r, point))
            && let Some(cards) = &self.cards
        {
            cards.toggle(id);
        } else if extend {
            v.drag(point).map_err(issue)?;
            self.selecting = true;
        } else {
            let rev = v.state().revision();
            v.click(point, double).map_err(issue)?;
            self.selecting = !double && v.state().revision() == rev;
        }
        Ok(None)
    }

    pub fn pointer_move(&mut self, x: f32, y: f32) -> Result<bool, String> {
        let v = &mut self.view;
        let before = v.paint_rev();
        if v.block_drag().is_some() {
            v.update_block_drag([x, y]);
        } else if self.selecting {
            v.drag([x, y]).map_err(issue)?;
        } else {
            v.hover_block_at([x, y]);
        }
        Ok(before != v.paint_rev())
    }

    pub fn pointer_up(&mut self, cancel: bool) -> Result<(), String> {
        self.selecting = false;
        if cancel {
            self.view.cancel_block_drag();
        } else if self.view.block_drag().is_some() {
            self.view.finish_block_drag().map_err(issue)?;
        }
        Ok(())
    }

    pub fn type_text(&mut self, text: &str) -> Result<(), String> {
        self.reveal_caret = true;
        self.view.type_text(text).map_err(issue)
    }

    pub fn key(&mut self, name: &str, shift: bool) -> Result<bool, String> {
        use RichKey::*;
        let key = match name {
            "ArrowLeft" => Left,
            "ArrowRight" => Right,
            "ArrowUp" => Up,
            "ArrowDown" => Down,
            "Home" => Home,
            "End" => End,
            "Tab" => Tab,
            "Enter" => Enter,
            "Escape" => Escape,
            "Backspace" => Backspace,
            "Delete" => Delete,
            "Undo" => Undo,
            "Redo" => Redo,
            "PageUp" | "PageDown" => {
                let delta = f64::from(self.size.viewport().size()[1]);
                return Ok(self.scroll_by(if name == "PageUp" { -delta } else { delta }));
            }
            "SelectAll" => {
                self.view.select_all().map_err(issue)?;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        self.reveal_caret = true;
        self.view.key(key, shift, &mut self.text).map_err(issue)?;
        Ok(true)
    }

    pub fn format(&mut self, action: &str, url: &str) -> Result<bool, String> {
        let Some(toolbar) = self.view.selection_toolbar() else {
            return Ok(false);
        };
        let mark = match action {
            "Bold" => MarkKind::Bold,
            "Italic" => MarkKind::Italic,
            "Underline" => MarkKind::Underline,
            "Strike" => MarkKind::Strike,
            "Code" => MarkKind::Code,
            "Link" if toolbar.link == MarkPresence::All => MarkKind::Link(String::new()),
            "Link" => {
                let url = url.trim();
                if !url.starts_with("https://") && !url.starts_with("http://") {
                    return Err("Enter an HTTP or HTTPS address".into());
                }
                MarkKind::Link(url.into())
            }
            _ => return Ok(false),
        };
        self.view.toggle_mark(mark).map_err(issue)
    }

    pub fn composition_start(&mut self) -> Result<bool, String> {
        if !self.view.is_focused() || self.view.is_composing() {
            return Ok(false);
        }
        self.follow_tail = false;
        self.set_mark("")
    }

    pub fn composition_update(&mut self, text: &str) -> Result<bool, String> {
        if !self.view.is_composing() {
            return Ok(false);
        }
        self.set_mark(text)
    }

    pub fn composition_end(&mut self, text: &str) -> Result<bool, String> {
        if !self.view.is_composing() {
            return Ok(false);
        }
        if text.is_empty() {
            self.composition_cancel();
            return Ok(false);
        }
        let expected = self.view.input_status().stamp();
        self.apply_ime(TextInputRequest::CommitComposition {
            expected,
            text: text.into(),
        })
    }

    pub fn composition_cancel(&mut self) {
        if self.view.is_composing() {
            let expected = self.view.input_status().stamp();
            let _ = self
                .view
                .apply_input(TextInputRequest::CancelComposition { expected });
            self.view.finish_input_batch();
        }
    }

    pub fn take_stream_error(&mut self) -> Option<String> {
        self.view.take_stream_error().map(issue)
    }

    pub fn bulletin(&self) -> String {
        document::BULLETIN.into()
    }
    pub fn begin_markdown_stream(&mut self) -> Result<(), String> {
        let start = self
            .view
            .state()
            .child_count(ParentId::Root)
            .map_err(issue)?;
        self.view
            .begin_markdown_stream(ParentId::Root, start, Default::default())
            .map_err(issue)
    }
    pub fn push_markdown_stream_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.follow_tail = !self.view.is_composing();
        self.view.push_markdown_stream_bytes(bytes).map_err(issue)
    }
    pub fn finish_markdown_stream(&mut self) -> Result<(), String> {
        self.follow_tail = !self.view.is_composing();
        self.view.finish_markdown_stream().map_err(issue)
    }
    pub fn cancel_markdown_stream(&mut self) {
        self.view.cancel_markdown_stream();
    }

    pub fn paste_clipboard(
        &mut self,
        plain: &str,
        html: &str,
        rich_json: &str,
    ) -> Result<(), String> {
        let limits = DecodeLimits::default();
        let max = limits.max_bytes;
        let parts = [plain, html, rich_json];
        let [plain, html, rich_json] = parts.map(|s| if s.len() <= max { s } else { "" });
        if plain.is_empty()
            && html.is_empty()
            && rich_json.is_empty()
            && parts.iter().any(|s| !s.is_empty())
        {
            return Err(issue(DocError::Clipboard));
        }
        let mut offer = if plain.contains('\r') {
            RichClipboardOffer::new(plain.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            RichClipboardOffer::new(plain)
        };
        if !html.is_empty() {
            offer = offer.with_html(html);
        }
        if !rich_json.is_empty() {
            offer = offer.with_rich_json(rich_json.as_bytes().to_vec());
        }
        self.reveal_caret = true;
        self.view
            .paste_clipboard(&offer, limits)
            .map(drop)
            .map_err(issue)
    }
}

impl RichDocumentWeb {
    fn set_mark(&mut self, text: &str) -> Result<bool, String> {
        let expected = self.view.input_status().stamp();
        self.apply_ime(TextInputRequest::SetMarkedText {
            expected_target: expected.target,
            expected_content: expected.content,
            expected_composition: expected.composition,
            replace_range_utf16: None,
            text: text.into(),
            relative_selection_utf16: [text.encode_utf16().count(); 2],
            clauses: vec![],
        })
    }

    fn apply_ime(&mut self, request: TextInputRequest) -> Result<bool, String> {
        if let Err(error) = self.view.apply_input(request) {
            self.composition_cancel();
            return Err(error.to_string());
        }
        self.view.finish_input_batch();
        self.reveal_caret = true;
        Ok(true)
    }

    fn prepare_viewport(&mut self, bounds: Rect, step_syntax: bool) {
        let cards = self.cards.get_or_insert_with(|| {
            let cards =
                cards::Cards::install_at_scale(&mut self.view, &mut self.text, self.size.scale);
            cards.set_theme(&self.theme);
            cards
        });
        self.stats = if step_syntax {
            self.view.prepare_frame(bounds, &mut self.text)
        } else {
            self.view.reprepare_geometry(bounds, &mut self.text)
        };
        let (changed, pending) = cards.backfill(&mut self.view);
        self.pending_backfill = pending;
        if changed {
            self.reprepare(bounds);
        }
    }

    // Count geometry feedback without advancing the shared syntax scheduler again.
    fn reprepare(&mut self, bounds: Rect) {
        let stats = self.view.reprepare_geometry(bounds, &mut self.text);
        self.pending_backfill = self
            .cards
            .as_ref()
            .is_some_and(|cards| cards.needs_backfill(&self.view));
        self.stats.visited_rows += stats.visited_rows;
        self.stats.shape_hits += stats.shape_hits;
        self.stats.shape_misses += stats.shape_misses;
        self.stats.syntax_lines += stats.syntax_lines;
    }

    fn frame(&self) -> PresentableFrame<'_> {
        PresentableFrame {
            source: self.source,
            size: self.size,
            painted: self.painted,
            list: &self.list,
            text: &self.text,
            damage: DamageRegion::FULL,
        }
    }
    fn cpu_frame(&mut self) -> PresentableFrame<'_> {
        let damage = self.ink.update(&self.list, &self.text, self.size);
        PresentableFrame {
            damage,
            ..self.frame()
        }
    }
    fn clipboard(&self) -> Result<Option<Clipboard>, DocError> {
        Ok(self
            .view
            .copy_selection_with_limits(DecodeLimits::default())?
            .map(|item| Clipboard {
                plain: item.plain_text().into(),
                html: item.html().unwrap_or_default().into(),
                rich_json: String::from_utf8_lossy(item.rich_json().unwrap_or_default())
                    .into_owned(),
            }))
    }
    fn snapshot(&self) -> Snapshot {
        let v = &self.view;
        let toolbar = v.selection_toolbar();
        Snapshot {
            total_blocks: v.state().total_blocks(),
            visible_rows: v.state().visible_row_count(),
            mounted_code_slots: v.mounted_code_slots(),
            visited_rows: self.stats.visited_rows,
            shape_hits: self.stats.shape_hits,
            shape_misses: self.stats.shape_misses,
            companion_a11y_nodes: self.semantics.len(),
            is_streaming: v.is_streaming_markdown(),
            is_composing: v.is_composing(),
            has_pending_syntax: v.has_pending_syntax_work(),
            has_pending_backfill: self.pending_backfill,
            slash_menu_open: v.is_slash_menu_open(),
            selection_toolbar_visible: toolbar.is_some(),
            active_marks: toolbar.map_or([false; 6], |t| {
                [t.bold, t.italic, t.underline, t.strike, t.code, t.link]
                    .map(|m| m == MarkPresence::All)
            }),
            scroll_y: v.scroll_y(),
            scroll_limit: v.scroll_limit(),
            caret: v.query().caret_rect().map(|r| [r.x, r.y]),
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl RichDocumentWeb {
    pub fn telemetry(&self) -> Result<JsValue, JsError> {
        serde_wasm_bindgen::to_value(&self.snapshot()).map_err(crate::error)
    }
    pub fn copy_selection(&self) -> Result<JsValue, JsError> {
        let offer = self.clipboard().map_err(|error| match error {
            DocError::Clipboard => JsError::new(
                "Selection exceeds clipboard limits (4 MiB, 10,000 blocks, depth 16). Selection unchanged.",
            ),
            other => crate::error(other),
        })?;
        serde_wasm_bindgen::to_value(&offer).map_err(crate::error)
    }
    pub fn present_cpu(
        &mut self,
        presenter: &mut crate::present::CpuPresenter,
    ) -> Result<(), JsError> {
        presenter.present_frame(self.cpu_frame()).map(drop)
    }
    pub fn present_gpu(&self, presenter: &mut crate::present::GpuPresenter) -> Result<(), JsError> {
        presenter.present_frame(self.frame()).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::CpuFrame;
    use fret_rich_doc::{BlockKind, DocPoint};

    fn notebook() -> RichDocumentWeb {
        notebook_at_scale(1.)
    }
    fn notebook_at_scale(scale: f32) -> RichDocumentWeb {
        let mut app = RichDocumentWeb::new(Some(scale));
        for font in [
            include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
            include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
                .as_slice(),
            include_bytes!("../../../../examples/NotoSansHebrew.ttf").as_slice(),
        ] {
            app.register_font(font).unwrap();
        }
        paint(&mut app);
        app
    }
    fn paint(app: &mut RichDocumentWeb) {
        app.paint(1024., 680.);
        assert!(app.list.is_balanced() && !app.list.glyphs().is_empty());
    }
    fn select(app: &mut RichDocumentWeb, row: u64, start: usize, end: usize) {
        let id = app.view.state().editable_at(row).unwrap().id();
        app.view
            .set_selection(DocPoint::new(id, start), DocPoint::new(id, end))
            .unwrap();
    }

    #[test]
    fn floating_buttons_use_painted_cells_even_in_a_clamped_viewport() {
        let mut app = notebook();
        app.view.set_focused(true);
        select(&mut app, 0, 0, 7);
        for width in [1024., 190.] {
            app.paint(width, 680.);
            let r = app.view.selection_toolbar().unwrap().anchor_rect;
            assert_eq!((r.width, r.height), (width.min(232.), 36.));
            let y = r.y + r.height * 0.5;
            for (i, command) in MARKS.iter().enumerate() {
                let x = r.x + 3. + (i as f32 + 0.5) * (r.width - 6.) / 6.;
                assert_eq!(
                    app.pointer_down(x, y, false, false).unwrap().as_deref(),
                    Some(*command)
                );
            }
            for x in [r.x + 2., r.x + r.width - 2.] {
                assert_eq!(app.pointer_down(x, y, false, false).unwrap(), None);
            }
        }
    }

    #[test]
    fn word_and_control_clicks_survive_pointer_jitter() {
        let mut app = notebook();
        let r = app.view.query().caret_rect().unwrap();
        let (x, y) = (r.x + 28., r.y + 10.);
        app.pointer_down(x, y, true, false).unwrap();
        app.pointer_move(x + 1., y).unwrap();
        app.pointer_up(false).unwrap();
        assert_eq!(app.clipboard().unwrap().unwrap().plain, "Coastal");

        app.paint(1024., 1600.);
        let state = app.view.state();
        let toggle = state.child(ParentId::Root, 9).unwrap();
        let task = state.child(ParentId::Block(toggle), 0).unwrap();
        for (id, expected) in [
            (task, BlockKind::TaskListItem { checked: false }),
            (toggle, BlockKind::Toggle { collapsed: true }),
        ] {
            let selection = app.view.selection();
            let r = app.view.query().block_rect(id).unwrap();
            let (x, y) = (r.x + 9., r.y + 12.);
            app.pointer_down(x, y, false, false).unwrap();
            assert_eq!(app.view.state().block_by_id(id).unwrap().kind(), &expected);
            assert!(!app.selecting);
            app.pointer_move(x + 1., y).unwrap();
            app.pointer_up(false).unwrap();
            assert_eq!(app.view.selection(), selection);
            app.paint(1024., 1600.);
        }
    }

    #[test]
    fn partial_links_use_the_requested_url_and_mixed_links_unlink_together() {
        let mut app = notebook();
        assert!(!app.format("Link", "").unwrap());
        select(&mut app, 0, 0, 3);
        paint(&mut app);
        assert!(app.format("Link", "https://old.example").unwrap());
        select(&mut app, 0, 0, 7);
        paint(&mut app);
        assert!(app.format("Link", "invalid").is_err());
        assert!(app.format("Link", "  https://new.example  ").unwrap());
        let toolbar = app.view.selection_toolbar().unwrap();
        assert_eq!(toolbar.link, MarkPresence::All);
        assert_eq!(toolbar.link_url.as_deref(), Some("https://new.example"));
        select(&mut app, 0, 7, 14);
        paint(&mut app);
        assert!(app.format("Link", "http://other.example").unwrap());
        select(&mut app, 0, 0, 14);
        paint(&mut app);
        let toolbar = app.view.selection_toolbar().unwrap();
        assert_eq!(toolbar.link, MarkPresence::All);
        assert!(toolbar.link_url.is_none());
        assert!(app.format("Link", "").unwrap());
        assert_eq!(
            app.view.selection_toolbar().unwrap().link,
            MarkPresence::None
        );
    }

    // Compare the rescaled, expanded layer with a fresh installation.
    #[test]
    fn rescaled_overlay_matches_the_native_card_layer() {
        let mut app = notebook();
        let (_, rect) = app.view.query().host_blocks().next().unwrap();
        app.pointer_down(rect.x + 30., rect.y + 30., false, false)
            .unwrap();
        app.pointer_up(false).unwrap();
        app.pointer_move(-1., -1.).unwrap();
        for scale in [1.5, 1.] {
            app.set_scale(scale);
            paint(&mut app);
            let mut native = editor(false, app.theme.clone(), app.direction, scale);
            let cards = cards::Cards::install_at_scale(&mut native, &mut app.text, scale);
            let bounds = Rect::new(0., 0., 1024., 680.);
            native.prepare_frame(bounds, &mut app.text);
            let (id, _) = native.query().host_blocks().next().unwrap();
            cards.toggle(id);
            assert_eq!(cards.backfill(&mut native), (true, false));
            native.reprepare_geometry(bounds, &mut app.text);
            let mut list = DrawList::new();
            native.paint(&mut list);
            let mut expected = CpuFrame::default();
            expected
                .render(&mut PresentableFrame {
                    list: &list,
                    ..app.frame()
                })
                .unwrap();
            let mut actual = CpuFrame::default();
            actual.render(&mut app.cpu_frame()).unwrap();
            assert!(actual.pixels == expected.pixels);
        }
    }

    #[test]
    fn scale_change_replaces_widget_ink_and_matches_a_fresh_cpu_frame() {
        let mut app = notebook_at_scale(2.);
        let mut cpu = CpuFrame::default();
        cpu.render(&mut app.cpu_frame()).unwrap();
        app.set_scale(3.);
        assert!(app.cards.is_some());
        for dpr in [1., 1.5, 2., f32::NAN] {
            app.set_scale(dpr);
            assert!(app.cards.is_some());
            paint(&mut app);
            let mut frame = app.cpu_frame();
            assert!(frame.damage.is_full());
            cpu.render(&mut frame).unwrap();
            let fresh = notebook_at_scale(dpr);
            let mut full = CpuFrame::default();
            full.render(&mut fresh.frame()).unwrap();
            assert_eq!(app.list.glyphs().len(), fresh.list.glyphs().len());
            assert!(cpu.pixels == full.pixels);
            paint(&mut app);
            assert!(app.cpu_frame().damage.is_empty());
        }
        assert_eq!(app.size.pixels, [1024, 680]);
        assert_eq!(app.size.scale, 1.);
    }

    #[test]
    fn card_feedback_cannot_spend_a_second_syntax_budget() {
        let mut app = notebook();
        let code = app.view.state().child(ParentId::Root, 6).unwrap();
        app.view
            .set_selection(DocPoint::new(code, 0), DocPoint::new(code, 0))
            .unwrap();
        app.type_text(&"let sample = 1;\n".repeat(320)).unwrap();
        let (id, _) = app.view.query().host_blocks().next().unwrap();
        app.cards.as_ref().unwrap().toggle(id);
        let budget = RichEditorConfig::default().syntax_step_budget.max_lines;
        paint(&mut app);
        assert!(app.stats.syntax_lines > 0 && app.stats.syntax_lines <= budget);
        assert!(app.snapshot().has_pending_syntax);
        for _ in 0..5 {
            paint(&mut app);
            assert!(app.stats.syntax_lines <= budget);
            if !app.snapshot().has_pending_syntax {
                return;
            }
        }
        panic!("syntax work did not converge");
    }

    #[test]
    fn composition_cancels_a_stream_jump_before_the_next_paint() {
        let mut app = notebook();
        let scroll = app.view.scroll_y();
        let caret = app.snapshot().caret.unwrap();
        app.begin_markdown_stream().unwrap();
        app.push_markdown_stream_bytes(document::BULLETIN.as_bytes())
            .unwrap();
        assert!(app.follow_tail && app.view.scroll_limit() > scroll);
        assert!(app.composition_start().unwrap());
        assert!(!app.follow_tail);
        for stale_follow in [false, true] {
            app.follow_tail = stale_follow;
            paint(&mut app);
            assert_eq!(app.view.scroll_y(), scroll);
            assert_eq!(app.snapshot().caret.unwrap()[1], caret[1]);
        }
    }

    #[test]
    fn visible_cards_converge_across_frames_scale_and_expansion() {
        use fret_rich_doc::Block;
        let mut app = notebook();
        let card = Block::new(
            BlockKind::CustomHostBlock {
                kind: "survey".into(),
                payload: vec![],
            },
            "",
        );
        let doc = RichDocument::new(
            DocumentId(std::num::NonZeroU64::MIN),
            Default::default(),
            vec![card; 5],
        )
        .unwrap();
        let ids = doc.state().root_ids();
        app.view = RichEditorView::new(doc, Default::default(), app.theme.clone());
        app.cards = None;
        for (scale, expanded) in [
            (1., None),
            (1.5, Some(ids[0])),
            (1.5, Some(ids[1])),
            (2., Some(ids[0])),
        ] {
            let reset = app.cards.is_none() || app.size.scale != scale;
            app.set_scale(scale);
            if let Some(id) = expanded {
                app.cards.as_ref().unwrap().toggle(id);
            }
            app.paint(1024., 680.);
            assert_eq!(app.snapshot().has_pending_backfill, reset);
            if reset {
                app.paint(1024., 680.);
            }
            assert!(!app.snapshot().has_pending_backfill);
            let actual: Vec<_> = app
                .view
                .query()
                .host_blocks()
                .map(|(id, r)| (id, r.height))
                .collect();
            let expected: Vec<_> = ids
                .iter()
                .map(|&id| (id, if expanded == Some(id) { 112. } else { 80. }))
                .collect();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn preedit_paints_without_committing_and_defers_markdown_until_commit() {
        let mut app = notebook();
        let start = app.view.state().child_count(ParentId::Root).unwrap();
        let rev = app.view.state().revision();
        let caret = app.snapshot().caret.unwrap();
        let first = app.view.selection().unwrap()[0].block();
        let glyphs = app.view.query().paragraph(first).unwrap().glyphs().len();
        assert!(app.composition_start().unwrap());
        assert!(app.composition_update("a").unwrap());
        assert!(app.composition_update("abc🌊").unwrap());
        app.begin_markdown_stream().unwrap();
        app.push_markdown_stream_bytes(document::BULLETIN.as_bytes())
            .unwrap();
        app.finish_markdown_stream().unwrap();
        paint(&mut app);
        assert!(app.snapshot().is_composing && app.snapshot().is_streaming);
        assert_eq!(app.view.state().revision(), rev);
        assert!(app.snapshot().caret.unwrap()[0] > caret[0]);
        assert!(app.view.query().paragraph(first).unwrap().glyphs().len() > glyphs);
        assert!(app.composition_end("海").unwrap());
        assert!(!app.composition_end("海").unwrap());
        assert!(!app.snapshot().is_composing && !app.snapshot().is_streaming);
        assert_eq!(app.take_stream_error(), None);
        assert_eq!(
            app.view.state().editable_at(0).unwrap().text(),
            "海Coastal survey notebook"
        );
        assert!(document::converged(app.view.state(), start));
    }

    #[test]
    fn caret_changes_cancel_preedit_and_reject_late_commits() {
        let mut app = notebook();
        let second = app.view.state().editable_at(1).unwrap().id();
        let rev = app.view.state().revision();
        app.composition_start().unwrap();
        app.composition_update("pending").unwrap();
        paint(&mut app);
        let r = app.view.query().block_rect(second).unwrap();
        app.pointer_down(r.x + 50., r.y + 10., false, false)
            .unwrap();
        app.pointer_up(false).unwrap();
        assert_eq!(app.view.selection().unwrap()[1].block(), second);
        assert!(!app.snapshot().is_composing);
        assert!(!app.composition_update("late").unwrap());
        assert!(!app.composition_end("late").unwrap());
        assert_eq!(app.view.state().revision(), rev);
        for blur in [true, false] {
            app.focus(true);
            app.composition_start().unwrap();
            app.composition_update("pending").unwrap();
            app.begin_markdown_stream().unwrap();
            app.push_markdown_stream_bytes(b"# Notes").unwrap();
            app.finish_markdown_stream().unwrap();
            if blur {
                app.focus(false);
                assert!(
                    app.view
                        .state()
                        .editable_at(1)
                        .unwrap()
                        .text()
                        .starts_with("Field team")
                );
                assert!(app.view.state().revision() > rev);
            } else {
                app.set_document(false);
            }
            assert!(!app.snapshot().is_composing && !app.snapshot().is_streaming);
            assert!(!app.composition_end("late").unwrap());
        }
    }

    #[test]
    fn editing_a_streamed_block_reports_the_deferred_conflict_once() {
        let mut app = notebook();
        app.begin_markdown_stream().unwrap();
        app.push_markdown_stream_bytes(b"# Bulletin").unwrap();
        let last = app.view.state().editable_count() - 1;
        select(&mut app, last, 0, 0);
        app.composition_start().unwrap();
        app.finish_markdown_stream().unwrap();
        app.composition_end("Updated ").unwrap();
        assert_eq!(app.take_stream_error(), Some(issue(DocError::StalePatch)));
        assert!(app.take_stream_error().is_none());
        app.cancel_markdown_stream();
        assert!(!app.snapshot().is_streaming);
        assert_eq!(
            app.view.state().editable_at(last).unwrap().text(),
            "Updated Bulletin"
        );
    }

    #[test]
    fn full_notebook_cut_after_slash_code_round_trips_in_two_transactions() {
        let mut app = notebook();
        app.set_document(true);
        app.type_text("/code").unwrap();
        app.key("Enter", false).unwrap();
        let original = app.view.state().export_blocks();
        assert!(matches!(original[0].kind, BlockKind::CodeBlock { .. }));
        app.key("SelectAll", false).unwrap();
        let clip = app.clipboard().unwrap().unwrap();
        app.key("Delete", false).unwrap();
        assert_eq!(
            app.view.state().export_blocks(),
            [fret_rich_doc::Block::default()]
        );
        app.paste_clipboard(&clip.plain, &clip.html, &clip.rich_json)
            .unwrap();
        assert!(app.view.state().export_blocks() == original);
        app.key("Undo", false).unwrap();
        assert_eq!(
            app.view.state().export_blocks(),
            [fret_rich_doc::Block::default()]
        );
        app.key("Undo", false).unwrap();
        assert!(app.view.state().export_blocks() == original);
    }

    #[test]
    fn oversized_document_cannot_produce_a_cut_offer() {
        let mut app = notebook();
        app.set_document(true);
        app.begin_markdown_stream().unwrap();
        app.push_markdown_stream_bytes(app.bulletin().as_bytes())
            .unwrap();
        app.finish_markdown_stream().unwrap();
        assert_eq!(app.view.state().total_blocks(), 10_015);
        app.key("SelectAll", false).unwrap();
        let before = (app.view.state().revision(), app.view.selection());
        assert!(matches!(app.clipboard(), Err(DocError::Clipboard)));
        assert_eq!((app.view.state().revision(), app.view.selection()), before);
        assert_eq!(app.view.state().total_blocks(), 10_015);
    }

    #[test]
    fn paste_limits_each_representation_before_normalization() {
        let mut app = notebook();
        let oversized = "\r\n".repeat(2 * 1024 * 1024 + 1);
        let rev = app.view.state().revision();
        for (plain, html, json) in [
            (oversized.as_str(), "", ""),
            ("", oversized.as_str(), ""),
            ("", "", oversized.as_str()),
        ] {
            assert_eq!(
                app.paste_clipboard(plain, html, json),
                Err(issue(DocError::Clipboard))
            );
        }
        assert_eq!(app.view.state().revision(), rev);
        app.paste_clipboard("safe", &oversized, &oversized).unwrap();
        assert!(
            app.view
                .state()
                .editable_at(0)
                .unwrap()
                .text()
                .starts_with("safe")
        );
        app.paste_clipboard(&oversized, "<b>html</b>", &oversized)
            .unwrap();
        assert!(
            app.view
                .state()
                .editable_at(0)
                .unwrap()
                .text()
                .starts_with("safehtml")
        );
    }

    #[test]
    fn document_replacement_preserves_clickable_bounds_before_the_next_paint() {
        let mut app = notebook_at_scale(2.);
        for stress in [true, false] {
            app.set_document(stress);
            assert_eq!(app.stats.syntax_lines, 0);
            let code = app.view.state().child(ParentId::Root, 6).unwrap();
            assert_eq!(app.view.mounted(code).unwrap().syntax_lines_scanned(), 0);
            app.pointer_down(180., 24., false, false).unwrap();
            app.pointer_up(false).unwrap();
            assert!(app.view.selection().unwrap()[1].offset() > 0);
            paint(&mut app);
            assert!(
                app.stats.syntax_lines <= RichEditorConfig::default().syntax_step_budget.max_lines
            );
        }
    }

    #[test]
    fn incremental_cpu_paint_matches_full_replay_during_editing() {
        let mut app = notebook();
        let mut cpu = CpuFrame::default();
        let mut full = CpuFrame::default();
        let mut compare = |app: &mut RichDocumentWeb| {
            paint(app);
            let mut frame = app.cpu_frame();
            cpu.render(&mut frame).unwrap();
            let area = frame.damage.area();
            full.render(&mut app.frame()).unwrap();
            assert!(cpu.pixels == full.pixels);
            area
        };
        compare(&mut app);
        assert_eq!(compare(&mut app), 0.);
        app.pointer_move(15., 20.).unwrap();
        assert!(compare(&mut app) < 2048.);
        select(&mut app, 3, 0, 0);
        compare(&mut app);
        app.type_text("abc").unwrap();
        assert!(compare(&mut app) < 1024. * 200.);
        select(&mut app, 2, 0, 0);
        app.type_text("שלום ").unwrap();
        compare(&mut app);
        select(&mut app, 0, 0, 0);
        app.type_text("/").unwrap();
        compare(&mut app);
        assert!(app.snapshot().slash_menu_open);
        app.key("ArrowDown", false).unwrap();
        compare(&mut app);
        app.key("Escape", false).unwrap();
        compare(&mut app);
        app.scroll_by(64.5);
        compare(&mut app);
        app.set_theme("dark");
        compare(&mut app);
    }

    #[test]
    fn high_density_glyphs_match_the_canvas_scale_including_widget_labels() {
        let mut app = notebook_at_scale(2.);
        app.paint(340., 540.);
        assert_eq!(app.size.pixels, [680, 1080]);
        let sizes = app
            .list
            .glyphs()
            .iter()
            .map(|g| g.key.size_px_q4)
            .collect::<Vec<_>>();
        for size in [32, 16, 15, 14] {
            assert!(sizes.contains(&(size * 2 * 16)));
        }
        assert!(sizes.iter().all(|&size| size >= 14 * 2 * 16));
    }

    #[test]
    fn command_menu_paints_and_handles_clicks_above_the_survey_card() {
        let mut app = notebook();
        app.type_text("/").unwrap();
        paint(&mut app);
        let (card_id, card) = app.view.query().host_blocks().next().unwrap();
        let menu = app.view.slash_menu().unwrap();
        let card_overlap = menu.anchor_rect.intersection(card).unwrap();
        // Clicking the 3px side padding where the menu overlaps the card must consume the click.
        let pad = [
            menu.anchor_rect.x + menu.anchor_rect.width - 1.,
            card_overlap.y + card_overlap.height * 0.5,
        ];
        assert!(card.contains(pad[0], pad[1]));
        assert!(menu.contains(pad) && menu.item_at(pad).is_none());
        app.pointer_down(pad[0], pad[1], false, false).unwrap();
        paint(&mut app);
        assert!(app.snapshot().slash_menu_open);
        assert_eq!(app.view.query().block_rect(card_id).unwrap().height, 80.);
        // Clicking the exact shared boundary between row 0 and row 1 matches native (row 1).
        let row = app
            .semantics
            .iter()
            .find(|item| {
                item.node.role == SemanticsRole::MenuItem
                    && item
                        .bounds
                        .intersection(card)
                        .is_some_and(|r| r.height > 16.)
            })
            .unwrap();
        let overlap = row.bounds.intersection(card).unwrap();
        let x = overlap.x + overlap.width - 12.;
        let y = overlap.y + overlap.height * 0.5;
        let mut cpu = CpuFrame::default();
        cpu.render(&mut app.frame()).unwrap();
        let offset = (y as usize * app.size.pixels[0] as usize + x as usize) * 4;
        assert_eq!(&cpu.pixels[offset..offset + 4], &[255; 4]);
        app.pointer_down(x, y, false, false).unwrap();
        assert!(!app.snapshot().slash_menu_open);
        assert_ne!(
            app.view.state().editable_at(0).unwrap().kind(),
            &BlockKind::Heading { level: 1 }
        );
        // Shared row boundary `menu.y + 33` must convert a paragraph into Heading 1 on Web too.
        let mut boundary_app = notebook();
        let para = boundary_app.view.state().editable_at(1).unwrap().id();
        let end = boundary_app.view.state().block_by_id(para).unwrap().end();
        boundary_app
            .view
            .set_selection(
                fret_rich_doc::DocPoint::new(para, end),
                fret_rich_doc::DocPoint::new(para, end),
            )
            .unwrap();
        boundary_app.type_text(" /").unwrap();
        paint(&mut boundary_app);
        let r = boundary_app.view.slash_menu().unwrap().anchor_rect;
        boundary_app
            .pointer_down(r.x + 20., r.y + 33., false, false)
            .unwrap();
        assert!(!boundary_app.snapshot().slash_menu_open);
        assert_eq!(
            boundary_app.view.state().block_by_id(para).unwrap().kind(),
            &BlockKind::Heading { level: 1 }
        );
        assert!(
            !boundary_app
                .view
                .state()
                .block_by_id(para)
                .unwrap()
                .text()
                .ends_with('/')
        );
    }

    #[test]
    fn pre_repaint_hits_follow_painted_toolbar_and_menu_identity() {
        // 1. After blur hides the floating toolbar, refocusing right before pointer_down
        //    must not let the unrepainted toolbar intercept a click on document text.
        let mut app = notebook();
        let heading = app.view.state().editable_at(0).unwrap().id();
        app.view
            .set_selection(
                fret_rich_doc::DocPoint::new(heading, 0),
                fret_rich_doc::DocPoint::new(heading, 7),
            )
            .unwrap();
        paint(&mut app);
        let bar = app.view.selection_toolbar().unwrap().anchor_rect;
        let bold_pt = [bar.x + 16., bar.y + bar.height * 0.5];
        app.view.set_focused(false);
        paint(&mut app);
        assert!(!app.snapshot().selection_toolbar_visible);
        // Simulate browser focus restoration just before pointer_down without repainting.
        app.view.set_focused(true);
        let action = app
            .pointer_down(bold_pt[0], bold_pt[1], false, false)
            .unwrap();
        assert_eq!(action, None);

        // 2. Pressing ArrowUp scrolls the slash menu before the next repaint; clicking the
        //    previously painted Bulleted list row must never execute scrolled-in CodeBlock.
        let mut menu_app = notebook();
        let para = menu_app.view.state().editable_at(1).unwrap().id();
        let end = menu_app.view.state().block_by_id(para).unwrap().end();
        menu_app
            .view
            .set_selection(
                fret_rich_doc::DocPoint::new(para, end),
                fret_rich_doc::DocPoint::new(para, end),
            )
            .unwrap();
        menu_app.type_text(" /").unwrap();
        paint(&mut menu_app);
        let bullet = menu_app
            .semantics
            .iter()
            .find(|i| {
                i.node.role == SemanticsRole::MenuItem
                    && i.node.label.as_deref() == Some("Bulleted list")
            })
            .unwrap()
            .bounds;
        menu_app.key("ArrowUp", false).unwrap();
        menu_app
            .pointer_down(bullet.x + 16., bullet.y + 10., false, false)
            .unwrap();
        assert!(!matches!(
            menu_app.view.state().block_by_id(para).unwrap().kind(),
            BlockKind::CodeBlock { .. }
        ));
    }

    #[test]
    fn scale_switch_keeps_a_bounded_live_pool_and_paints_cpu_frames() {
        let mut app = notebook();
        let initial = app.snapshot().total_blocks;
        let mut cpu = CpuFrame::default();
        assert!(cpu.render(&mut app.frame()).unwrap().unwrap() > 0);
        assert_eq!(cpu.render(&mut app.frame()).unwrap(), None);
        app.set_document(true);
        let (_, sources) = document::outline(app.view.state());
        assert_eq!(sources.len(), 50);
        for source in sources {
            let row = app.view.state().visible_subtree_rows(source).unwrap().start;
            app.view.jump_to_row(row);
            paint(&mut app);
            let s = app.snapshot();
            assert_eq!((s.total_blocks, s.visible_rows), (10000, 9400));
            assert!(s.visited_rows < 100 && (1..=128).contains(&s.companion_a11y_nodes));
            assert!(s.mounted_code_slots <= 16);
        }
        assert_eq!(app.snapshot().mounted_code_slots, 16);
        assert!(app.scroll_by(-100.));
        paint(&mut app);
        assert!(app.snapshot().caret.is_none());
        app.type_text("New ").unwrap();
        paint(&mut app);
        assert!(app.snapshot().caret.is_some());
        app.set_document(false);
        app.set_theme("high_contrast");
        app.set_direction("rtl");
        paint(&mut app);
        assert_eq!(app.snapshot().total_blocks, initial);
        assert_eq!(app.snapshot().scroll_y, 0.);
        assert!(cpu.render(&mut app.frame()).unwrap().unwrap() > 0);
    }

    #[test]
    fn typing_shortcuts_and_slash_commands_use_real_document_history() {
        let mut app = notebook();
        for (prefix, key, kind) in [
            ("#", " ", BlockKind::Heading { level: 1 }),
            ("-", " ", BlockKind::BulletListItem),
            ("[ ]", " ", BlockKind::TaskListItem { checked: false }),
            (
                "```rust",
                "Enter",
                BlockKind::CodeBlock {
                    language: "rust".into(),
                },
            ),
        ] {
            app.set_document(false);
            let end = app.view.state().editable_at(2).unwrap().end();
            select(&mut app, 2, 0, end);
            app.type_text(prefix).unwrap();
            if key == "Enter" {
                app.key(key, false).unwrap();
            } else {
                app.type_text(key).unwrap();
            }
            paint(&mut app);
            assert_eq!(app.view.state().editable_at(2).unwrap().kind(), &kind);
        }
        app.set_document(false);
        paint(&mut app);
        app.type_text("/").unwrap();
        paint(&mut app);
        assert!(app.snapshot().slash_menu_open);
        app.key("Escape", false).unwrap();
        assert!(!app.snapshot().slash_menu_open);
        app.key("Backspace", false).unwrap();
        app.type_text("/").unwrap();
        app.key("ArrowDown", false).unwrap();
        app.key("ArrowDown", false).unwrap();
        app.key("Enter", false).unwrap();
        let first = |app: &RichDocumentWeb| app.view.state().editable_at(0).unwrap().kind().clone();
        assert_eq!(first(&app), BlockKind::Heading { level: 2 });
        app.key("Undo", false).unwrap();
        assert_eq!(first(&app), BlockKind::Heading { level: 1 });
        app.key("Redo", false).unwrap();
        assert_eq!(first(&app), BlockKind::Heading { level: 2 });
    }

    #[test]
    fn drag_selection_formats_and_round_trips_rich_html_and_plain_offers() {
        let mut app = notebook();
        let r = app.view.query().caret_rect().unwrap();
        app.pointer_down(r.x + 1., r.y + 5., false, false).unwrap();
        app.pointer_move(r.x + 100., r.y + 5.).unwrap();
        app.pointer_up(false).unwrap();
        paint(&mut app);
        assert!(app.snapshot().selection_toolbar_visible);
        for (index, action) in MARKS.iter().enumerate() {
            for active in [true, false] {
                assert!(app.format(action, "https://example.org/").unwrap());
                assert_eq!(app.snapshot().active_marks[index], active);
            }
        }
        select(&mut app, 1, 0, 10);
        let clip = app.clipboard().unwrap().unwrap();
        assert_eq!(clip.plain, "Field team");
        assert!(!clip.rich_json.is_empty() && !clip.html.is_empty());
        for (json, html, bold) in [
            (clip.rich_json.as_str(), "", true),
            ("invalid", clip.html.as_str(), true),
            ("", "", false),
        ] {
            select(&mut app, 0, 0, 0);
            app.paste_clipboard(&clip.plain, html, json).unwrap();
            select(&mut app, 0, 0, clip.plain.len());
            assert_eq!(app.clipboard().unwrap().unwrap().plain, clip.plain);
            assert_eq!(app.snapshot().active_marks[0], bold);
            app.key("Undo", false).unwrap();
        }
    }

    #[test]
    fn drag_grip_reorders_and_stream_converges_at_the_document_tail() {
        let mut app = notebook();
        let first = app.view.state().child(ParentId::Root, 0).unwrap();
        let third = app.view.state().child(ParentId::Root, 2).unwrap();
        let r = app.view.query().block_rect(first).unwrap();
        let target = app.view.query().block_rect(third).unwrap();
        app.pointer_move(r.x + 2., r.y + 2.).unwrap();
        let grip = app.view.drag_handle().unwrap().handle_rect;
        app.pointer_down(grip.x + 5., grip.y + 5., false, false)
            .unwrap();
        app.pointer_move(target.x + 1., target.y + 1.).unwrap();
        app.pointer_up(false).unwrap();
        assert_eq!(app.view.state().child(ParentId::Root, 1), Some(first));
        let start = app.view.state().child_count(ParentId::Root).unwrap();
        app.begin_markdown_stream().unwrap();
        assert!(app.snapshot().is_streaming);
        for bytes in app.bulletin().as_bytes().chunks(5) {
            app.push_markdown_stream_bytes(bytes).unwrap();
            paint(&mut app);
        }
        app.finish_markdown_stream().unwrap();
        paint(&mut app);
        assert!(!app.snapshot().is_streaming);
        assert!(document::converged(app.view.state(), start));
        assert!((app.snapshot().scroll_y - app.snapshot().scroll_limit).abs() < 1.);
    }
}
