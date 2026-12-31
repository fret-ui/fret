//! Browser-independent input and scheduling. Only presentation crosses the JS boundary.
#[path = "../rich_editor/damage.rs"]
mod damage;
use crate::{
    frame::{PresentableFrame, Size, next_frame_source_id},
    renderer::{Renderer, theme},
    scene::*,
};
use fret_core::text::BeforeInputKind;
use fret_editor::*;
use fret_editor_ai::{GhostDiffAction, HunkState};
use fret_editor_diff::{DiffPane, HunkAction, HunkId};
use fret_render::DamageRegion;
use serde::Serialize;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
pub(crate) struct ReviewIdentity {
    frame: u64,
    mode: Mode,
    revision: u64,
    original_revision: Option<u64>,
    selected_hunk_id: Option<u64>,
    stream: Option<[u64; 2]>,
}

#[derive(Serialize)]
pub(crate) struct Snapshot {
    pub review: Option<ReviewIdentity>,
    pub lines: usize,
    pub matches: usize,
    pub current: usize,
    pub searching: bool,
    pub limited: bool,
    pub invalid: bool,
    pub caret: Option<[f32; 2]>,
    pub can_accept: bool,
    pub can_reject: bool,
    pub hunks: usize,
    pub selected: usize,
    pub streaming: bool,
    pub paused: bool,
    pub conflicts: usize,
    pub ready: usize,
    pub revision: u64,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct CodeIdeWeb {
    pub(crate) scene: Scene,
    pub(crate) renderer: Renderer,
    ink: damage::Ink,
    size: Size,
    source: u64,
    painted: u64,
    last_paint_ms: u64,
    event_ms: u64,
    presented: Option<ReviewIdentity>,
    pub(crate) dragging: bool,
    composition: Option<u64>,
    sticky_hover: Option<OverlayActionId>,
}

impl Default for CodeIdeWeb {
    fn default() -> Self {
        Self::new()
    }
}
fn point(values: &[f32]) -> Option<[f32; 2]> {
    let &[x, y, ..] = values else { return None };
    (x.is_finite() && y.is_finite()).then_some([x, y])
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl CodeIdeWeb {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new() -> Self {
        let mut app = Self {
            scene: Scene::new(),
            renderer: Renderer::default(),
            ink: damage::Ink::default(),
            size: Size::with_max_edge(1., 1., 1., 4096),
            source: next_frame_source_id(),
            painted: 0,
            last_paint_ms: 0,
            event_ms: 0,
            presented: None,
            dragging: false,
            composition: None,
            sticky_hover: None,
        };
        app.set_theme("dark");
        app
    }
    pub fn register_font(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.renderer.text.register_font_bytes(bytes) == 0 {
            return Err("Could not register editor font".into());
        }
        Ok(())
    }
    pub fn set_theme(&mut self, name: &str) {
        let t = theme(name);
        let s = &mut self.scene;
        for p in [
            &mut s.code,
            &mut s.ai,
            &mut s.review.base,
            &mut s.review.target,
        ] {
            p.view.set_theme(t);
        }
    }
    pub fn set_mode(&mut self, name: &str) -> Result<(), String> {
        let mode = match name {
            "code" => Mode::Code,
            "diff-split" => Mode::Split,
            "diff-inline" => Mode::Inline,
            "ai-ghost" => Mode::Ghost,
            _ => return Err("Unknown view".into()),
        };
        if mode == self.scene.mode {
            return Ok(());
        }
        self.focus(false);
        if mode.review() {
            self.scene.review.project(mode, &mut self.renderer.text)?;
        }
        self.presented = None;
        self.scene.mode = mode;
        self.scene.left = false;
        let (find, v) = self.scene.search_target();
        find.start(v);
        Ok(())
    }
    /// Sample the host's monotonic clock at input dispatch, including while painting is parked.
    pub fn advance_event_time(&mut self, now_ms: f64) {
        if now_ms.is_finite() {
            self.event_ms = self.event_ms.max((now_ms as u64).min(u64::MAX / 1_000_000));
        }
    }
    /// Milliseconds until the next cooperative tick. A negative value parks the host.
    pub fn paint(&mut self, width: f32, height: f32, dpr: f32, now_ms: f64) -> Result<f64, String> {
        let dt = (now_ms as u64)
            .saturating_sub(self.last_paint_ms)
            .clamp(1, 50);
        self.last_paint_ms = (now_ms as u64).min(u64::MAX / 1_000_000);
        if self.dragging {
            self.scene
                .active_mut()
                .view
                .tick_drag_edge_scroll(dt as f32, &mut self.renderer.text);
        }
        let scale = if dpr.is_finite() {
            dpr.clamp(1., 2.)
        } else {
            1.
        };
        self.size = Size::with_max_edge(
            width.clamp(2., 4096.),
            height.clamp(76., 4096.),
            scale,
            4096,
        );
        let delay = self
            .renderer
            .paint(&mut self.scene, self.size, self.last_paint_ms)?;
        self.painted += 1;
        self.presented = self.review_identity();
        Ok(delay.map_or(-1., |ms| ms as f64))
    }
    pub fn focus(&mut self, value: bool) {
        if !value {
            self.pointer_up();
            self.composition_cancel();
        }
        self.scene
            .active_mut()
            .view
            .set_focused(value, self.event_ms * 1_000_000);
    }
    pub fn pointer_down(
        &mut self,
        xy: &[f32],
        clicks: u8,
        shift: bool,
        primary: bool,
        alt: bool,
    ) -> Result<bool, String> {
        self.pointer_up();
        self.composition_cancel();
        let Some(pos) = point(xy) else {
            return Ok(false);
        };
        let bounds = self.renderer.bounds;
        if let Some(id) = self.renderer.proposal_at(pos)
            && self.scene.mode == Mode::Ghost
        {
            self.scene.select_proposal(id);
            return Ok(true);
        }
        if pos[0] < 0.
            || pos[0] >= bounds.width
            || pos[1] < bounds.y
            || pos[1] >= bounds.y + bounds.height
        {
            return Ok(false);
        }
        let s = &mut self.scene;
        if s.mode == Mode::Split {
            s.active_mut()
                .view
                .set_focused(false, self.event_ms * 1_000_000);
            s.left = pos[0] < (bounds.width / 2.).floor();
            s.review.leader = if s.left {
                DiffPane::Left
            } else {
                DiffPane::Right
            };
        }
        let pane = s.active_mut();
        let result = pane.view.pointer_down(
            pos,
            clicks.clamp(1, 3),
            EditorModifiers::new(shift, primary, alt),
            self.event_ms * 1_000_000,
            &mut self.renderer.text,
        );
        if let Some(action) = result.overlay_action {
            let hit = pane.view.release_pointer();
            if let Some(sticky) = pane.sticky.decode_hit_action(action) {
                pane.view
                    .jump_to_sticky_header(sticky, &mut self.renderer.text);
            } else if s.mode == Mode::Ghost
                && let Some(intent) = hit.and_then(|h| s.stream.ghost.resolve_hit(&h))
            {
                s.resolve_ai(intent, self.event_ms)?;
            } else if s.mode == Mode::Inline
                && let Some(Projection::Inline(projection)) = &s.review.projection
                && let Some(intent) = projection.action_for(&s.review.target.view, action)
            {
                s.review.resolve(intent, self.event_ms)?;
                s.review.project(s.mode, &mut self.renderer.text)?;
            }
        } else {
            self.dragging = result.handled;
            if let EditorViewHit::Text { doc_line, .. }
            | EditorViewHit::GutterLineNumber { doc_line } = pane.view.snapshot().hit_test(pos)
            {
                s.select_at_line(doc_line);
            }
        }
        Ok(result.handled)
    }
    pub fn pointer_move(&mut self, xy: &[f32]) -> bool {
        let Some(pos) = point(xy) else {
            self.pointer_up();
            return false;
        };
        let pane = self.scene.active_mut();
        let hover = pane
            .view
            .hit_test_overlay(pos)
            .map(|h| h.action())
            .filter(|&id| pane.sticky.decode_hit_action(id).is_some());
        let changed = self.sticky_hover != hover;
        self.sticky_hover = hover;
        pane.view.set_sticky_hover(hover);
        pane.view
            .pointer_move(pos, &mut self.renderer.text)
            .needs_repaint
            || changed
    }
    pub fn pointer_up(&mut self) {
        self.dragging = false;
        self.scene.active_mut().view.pointer_up();
    }
    pub fn wheel(&mut self, xy: &[f32], delta: &[f32]) -> bool {
        let (Some(pos), Some(d)) = (point(xy), point(delta)) else {
            self.pointer_up();
            return false;
        };
        let s = &mut self.scene;
        let v = if s.mode == Mode::Split {
            if pos[0] < (self.renderer.bounds.width / 2.).floor() {
                s.review.leader = DiffPane::Left;
                &mut s.review.base.view
            } else {
                s.review.leader = DiffPane::Right;
                &mut s.review.target.view
            }
        } else {
            &mut s.active_mut().view
        };
        v.scroll_at(pos, d) != d
    }
    pub fn search(&mut self, query: &str) {
        let (find, v) = self.scene.search_target();
        find.query = query.to_owned();
        find.start(v);
    }
    pub fn search_next(&mut self, prev: bool) -> bool {
        let (find, v) = self.scene.search_target();
        if !find.jump(v, &mut self.renderer.text, prev) {
            return false;
        }
        self.pointer_up();
        if self.scene.mode == Mode::Split {
            if self.scene.left {
                let focused = self.scene.review.base.view.is_focused();
                self.scene
                    .review
                    .base
                    .view
                    .set_focused(false, self.event_ms * 1_000_000);
                self.scene.left = false;
                self.scene
                    .review
                    .target
                    .view
                    .set_focused(focused, self.event_ms * 1_000_000);
            }
            self.scene.review.leader = DiffPane::Right;
        }
        true
    }
    pub fn navigate(&mut self, prev: bool) {
        self.scene.navigate(prev);
    }
    pub fn toggle_stream(&mut self) {
        self.scene.stream.paused = !self.scene.stream.paused;
    }
    pub fn restart_stream(&mut self) {
        self.composition_cancel();
        self.scene.restart();
    }
    pub fn copy_selections(&self) -> Option<String> {
        self.scene.active().view.copy_selections()
    }
    pub fn type_text(&mut self, text: &str) -> Result<(), String> {
        self.insert(text, BeforeInputKind::InsertText)
    }
    pub fn paste(&mut self, text: &str) -> Result<(), String> {
        self.insert(text, BeforeInputKind::InsertPaste)
    }
    pub fn key(&mut self, name: &str, shift: bool) -> Result<bool, String> {
        use CommandId::*;
        use Movement::*;
        let review = self.scene.mode.review();
        if review && matches!(name, "Undo" | "Redo") {
            self.scene.review.history(name == "Redo")?;
            self.scene
                .review
                .project(self.scene.mode, &mut self.renderer.text)?;
            return Ok(true);
        }
        if self.scene.mode == Mode::Split {
            self.scene.review.leader = if self.scene.left {
                DiffPane::Left
            } else {
                DiffPane::Right
            };
        }
        let v = &mut self.scene.active_mut().view;
        let movement = |m| if shift { Extend(m) } else { Move(m) };
        let command = match name {
            "ArrowLeft" => movement(Left),
            "ArrowRight" => movement(Right),
            "WordLeft" => movement(WordLeft),
            "WordRight" => movement(WordRight),
            "Home" => movement(LineStart),
            "End" => movement(LineEnd),
            "DocumentStart" => movement(DocumentStart),
            "DocumentEnd" => movement(DocumentEnd),
            "ArrowUp" | "ArrowDown" => {
                v.move_vertical(
                    if name == "ArrowUp" { -1 } else { 1 },
                    shift,
                    &mut self.renderer.text,
                );
                self.reveal();
                return Ok(true);
            }
            "SelectAll" => SelectAll,
            "AddNext" => AddNextOccurrence,
            "CursorAbove" => AddCursorAbove,
            "CursorBelow" => AddCursorBelow,
            _ if review => return Ok(matches!(name, "Backspace" | "Enter" | "Delete")),
            "Undo" => Undo,
            "Redo" => Redo,
            "Backspace" => DeleteBackward,
            "Delete" => DeleteForward,
            "WordBackspace" => DeleteWordBackward,
            "WordDelete" => DeleteWordForward,
            "Tab" if shift => Outdent,
            "Tab" => InsertTab,
            "Enter" => {
                v.smart_newline("    ", self.event_ms).map_err(issue)?;
                self.reveal();
                return Ok(true);
            }
            _ => return Ok(false),
        };
        v.execute_command(command, self.event_ms).map_err(issue)?;
        self.reveal();
        Ok(true)
    }
    pub fn composition_start(&mut self) -> Result<bool, String> {
        if self.scene.mode.review() {
            return Ok(false);
        }
        let v = &mut self.scene.active_mut().view;
        self.composition = Some(
            v.ime_begin_or_update(ActivePreedit::new(v.selection().primary().from(), "", 0..0))
                .map_err(issue)?,
        );
        Ok(true)
    }
    pub fn composition_update(&mut self, text: &str) -> Result<bool, String> {
        let v = &mut self.scene.active_mut().view;
        if self.composition != Some(v.composition_generation()) || v.active_preedit().is_none() {
            return Ok(false);
        }
        let end = text.len();
        self.composition = Some(
            v.ime_begin_or_update(ActivePreedit::new(
                v.selection().primary().from(),
                text,
                end..end,
            ))
            .map_err(issue)?,
        );
        self.reveal();
        Ok(true)
    }
    pub fn composition_end(&mut self, text: &str) -> Result<bool, String> {
        if text.is_empty() {
            self.composition_cancel();
            return Ok(false);
        }
        let Some(token) = self.composition.take() else {
            return Ok(false);
        };
        let changed = self
            .scene
            .active_mut()
            .view
            .ime_commit_for_generation(token, text, self.event_ms)
            .map_err(issue)?;
        self.reveal();
        Ok(changed)
    }
    pub fn composition_cancel(&mut self) {
        if self.composition.take().is_some() {
            let _ = self.scene.active_mut().view.ime_set_preedit(None);
        }
    }
}
impl CodeIdeWeb {
    pub(crate) fn cut_selections(&mut self, write: impl FnOnce(&str) -> bool) -> Option<String> {
        if self.scene.mode.review() || self.composition.is_some() {
            return None;
        }
        let text = self
            .scene
            .active_mut()
            .view
            .cut_selections_if(self.event_ms, write)?;
        self.reveal();
        Some(text)
    }
    fn review_identity(&self) -> Option<ReviewIdentity> {
        let s = &self.scene;
        let (revision, original_revision, selected_hunk_id, stream) = match s.mode {
            Mode::Code => return None,
            Mode::Ghost => (
                s.ai.view.revision(),
                None,
                s.stream.selected.map(|id| id.0),
                Some([s.stream.session.id().0, s.stream.session.generation()]),
            ),
            Mode::Split | Mode::Inline => (
                s.review.target.view.revision(),
                Some(s.review.base.view.revision()),
                (s.review.count() > 0).then_some(s.review.index as u64),
                None,
            ),
        };
        Some(ReviewIdentity {
            frame: self.painted,
            mode: s.mode,
            revision,
            original_revision,
            selected_hunk_id,
            stream,
        })
    }
    pub(crate) fn review_hunk(
        &mut self,
        accept: bool,
        all: bool,
        identity: ReviewIdentity,
    ) -> Result<(), String> {
        if self.presented != Some(identity) || self.review_identity() != Some(identity) {
            return Err("Review changed. Wait for the updated preview.".into());
        }
        self.composition_cancel();
        let s = &mut self.scene;
        if s.mode == Mode::Ghost {
            let intent = match (accept, all, s.stream.selected) {
                (true, true, _) => GhostDiffAction::AcceptAll,
                (false, true, _) => GhostDiffAction::RejectAll,
                (true, false, Some(id)) => GhostDiffAction::Accept(id),
                (false, false, Some(id)) => GhostDiffAction::Reject(id),
                _ => return Ok(()),
            };
            s.resolve_ai(intent, self.event_ms)?;
        } else if s.mode.review() && !all && s.review.count() > 0 {
            let id = HunkId::new(s.review.index);
            s.review.resolve(
                if accept {
                    HunkAction::Accept(id)
                } else {
                    HunkAction::Reject(id)
                },
                self.event_ms,
            )?;
            s.review.project(s.mode, &mut self.renderer.text)?;
        }
        self.presented = None;
        Ok(())
    }
    fn insert(&mut self, text: &str, kind: BeforeInputKind) -> Result<(), String> {
        if !self.scene.mode.review() && !text.is_empty() {
            self.scene
                .active_mut()
                .view
                .insert_text(text, kind, self.event_ms)
                .map_err(issue)?;
            self.reveal();
        }
        Ok(())
    }
    fn reveal(&mut self) {
        self.scene
            .active_mut()
            .view
            .ensure_primary_caret_visible(&mut self.renderer.text);
        if self.scene.mode == Mode::Ghost {
            self.scene.stream.reconcile(&self.scene.store.borrow());
        }
    }
    pub(crate) fn snapshot(&self) -> Snapshot {
        let s = &self.scene;
        let v = &s.active().view;
        let a = &s.stream;
        let ghost = s.mode == Mode::Ghost;
        let ready = a
            .session
            .hunks()
            .filter(|h| h.state() == HunkState::Ready)
            .count();
        let conflicts = a
            .session
            .hunks()
            .filter(|h| matches!(h.state(), HunkState::Conflicted { .. }))
            .count();
        let hunks = if ghost {
            a.unresolved().count()
        } else if s.mode.review() {
            s.review.count()
        } else {
            0
        };
        let selected = if ghost {
            a.selected
                .and_then(|id| a.unresolved().position(|key| key == id))
                .map_or(0, |i| i + 1)
        } else {
            (s.review.index + 1).min(hunks)
        };
        let search = if s.mode.review() {
            s.review.target.view.search()
        } else {
            v.search()
        };
        Snapshot {
            review: self.presented,
            lines: v.rope().line_count(),
            matches: search.total_indexed_count(),
            current: search.active_match_index().map_or(0, |i| i + 1),
            searching: !search.is_scan_complete(),
            limited: search.is_scan_truncated(),
            invalid: search.regex_error().is_some(),
            caret: v.snapshot().primary_caret().map(|r| [r.x, r.y + r.height]),
            can_accept: if ghost {
                a.selected.and_then(|id| a.state(id)) == Some(HunkState::Ready)
            } else {
                hunks > 0
            },
            can_reject: hunks > 0,
            hunks,
            selected,
            streaming: ghost && a.pending(),
            paused: a.paused,
            conflicts: if ghost { conflicts } else { 0 },
            ready,
            revision: v.revision(),
        }
    }
    fn frame(&self) -> PresentableFrame<'_> {
        PresentableFrame {
            source: self.source,
            size: self.size,
            painted: self.painted,
            list: &self.renderer.list,
            text: &self.renderer.text,
            damage: DamageRegion::FULL,
        }
    }
    pub(crate) fn cpu_frame(&mut self) -> PresentableFrame<'_> {
        let damage = self
            .ink
            .update(&self.renderer.list, &self.renderer.text, self.size);
        PresentableFrame {
            damage,
            ..self.frame()
        }
    }
}
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl CodeIdeWeb {
    #[wasm_bindgen(js_name = cut_selections)]
    pub fn cut_to_clipboard(&mut self, write: &js_sys::Function) -> bool {
        self.cut_selections(|text| {
            write
                .call1(&JsValue::UNDEFINED, &JsValue::from_str(text))
                .is_ok_and(|ok| ok.is_truthy())
        })
        .is_some()
    }
    #[wasm_bindgen(js_name = review_hunk)]
    pub fn dispatch_review(
        &mut self,
        accept: bool,
        all: bool,
        identity: JsValue,
    ) -> Result<(), JsError> {
        let identity = serde_wasm_bindgen::from_value(identity).map_err(crate::error)?;
        self.review_hunk(accept, all, identity)
            .map_err(crate::error)
    }
    pub fn telemetry(&self) -> Result<JsValue, JsError> {
        serde_wasm_bindgen::to_value(&self.snapshot()).map_err(crate::error)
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

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub async fn create_gpu(
    canvas: web_sys::HtmlCanvasElement,
    wake: js_sys::Function,
) -> Result<crate::present::GpuPresenter, JsError> {
    crate::present::GpuPresenter::create_with_wake(canvas, Some(wake)).await
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub fn check_gpu(presenter: &crate::present::GpuPresenter) -> Result<(), JsError> {
    presenter.check_device()
}
