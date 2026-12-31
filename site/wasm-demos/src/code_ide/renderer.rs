//! One paint publication for both backends, including the review navigator.
use crate::{frame::Size, scene::*};
use fret_core::{
    WakeDemand,
    layout::Length,
    text::{FontWeight, ParagraphShapeRequest, ShapedParagraph, TextStyle},
};
use fret_editor::*;
use fret_editor_ai::{AiHunkId, HunkState};
use fret_editor_diff::DiffError;
use fret_render::{Color, DrawList, Rect};
use std::fmt::Write;

const TOP: f32 = 44.;
const FOOT: f32 = 30.;
const PANEL: f32 = 294.;
const FIRST: f32 = 154.;
const ROW: f32 = 68.;

#[derive(Default)]
pub struct Renderer {
    pub list: DrawList,
    pub text: TextLayoutCache,
    labels: Vec<Label>,
    scratch: String,
    pub bounds: Rect,
    pub sidebar: f32,
}

fn rgb(hex: u32) -> Color {
    let [_, r, g, b] = hex.to_be_bytes();
    Color::from_srgb8(r, g, b, 255)
}
pub fn theme(name: &str) -> EditorTheme {
    match name {
        "light" => EditorTheme::light().with(|t| {
            t.syntax_keyword = rgb(0x8433af);
            t.syntax_type = rgb(0x006c77);
            t.syntax_comment = rgb(0x546677);
        }),
        "contrast" => EditorTheme::high_contrast().with(|t| {
            t.syntax_keyword = rgb(0xffeb6e);
            t.syntax_identifier = Color::WHITE;
            t.syntax_type = rgb(0x64f2ff);
            t.syntax_punctuation = rgb(0xdce3ff);
        }),
        _ => EditorTheme::dark().with(|t| {
            t.background = rgb(0x14171e);
            t.gutter_background = t.background;
            t.sticky_scroll_bg = rgb(0x1b1f28);
            t.gutter_divider = rgb(0x2b313d);
            t.syntax_keyword = rgb(0xd5a3ff);
            t.syntax_type = rgb(0x72d6ca);
            t.syntax_number = rgb(0xffbb80);
            t.syntax_comment = rgb(0x8a9ab0);
            t.syntax_identifier = rgb(0xdce6f5);
            t.syntax_operator = rgb(0x89baff);
            t.syntax_punctuation = rgb(0xb4c2db);
            t.line_number = rgb(0x8390a6);
        }),
    }
}

fn prepare(pane: &mut Pane, bounds: Rect, scale: f32) {
    let v = &mut pane.view;
    let map = bounds.width >= 600. && pane.minimap;
    if v.config().scale_factor != scale || v.config().show_minimap != map {
        v.set_config(v.config().clone().with(|c| {
            c.scale_factor = scale;
            c.show_minimap = map;
        }));
    }
    // EditorView owns the resumable SyntaxStepper and maps its pass across edits.
    v.advance_background_work(StepBudget::new(256, 16 * 1024, 96_000));
    v.set_bounds(bounds);
    if let Some(line) = pane.initial_line.take() {
        v.scroll_line_to_viewport_y(line, 0.);
    }
}

impl Renderer {
    pub fn proposal_at(&self, [x, y]: [f32; 2]) -> Option<AiHunkId> {
        let i = ((y - FIRST) / ROW).floor();
        (self.sidebar > 0.
            && x >= self.bounds.width + 12.
            && x < self.bounds.width + PANEL - 12.
            && i >= 0.
            && i < PROPOSALS.len() as f32
            && (y - FIRST) % ROW < ROW - 6.)
            .then_some(AiHunkId(i as u64))
    }
    pub fn paint(
        &mut self,
        scene: &mut Scene,
        size: Size,
        now: u64,
    ) -> Result<Option<u64>, String> {
        let [w, h] = size.viewport().size;
        self.sidebar = if scene.mode == Mode::Ghost && w >= 1120. && h >= 510. {
            PANEL
        } else {
            0.
        };
        self.bounds = Rect::new(0., TOP, w - self.sidebar, (h - TOP - FOOT).max(1.));
        let bounds = self.bounds;
        let cache = &mut self.text;
        let mut more = false;
        let mut delay = None;
        if scene.mode == Mode::Ghost {
            scene.stream.tick(&scene.store.borrow(), now)?;
            scene
                .stream
                .ghost
                .sync(&scene.stream.session, &mut scene.ai.view, cache)
                .map_err(issue)?;
            delay = scene.stream.delay(now);
        }
        let (find, view) = scene.search_target();
        find.step(view);
        more |= find.searching();
        self.list.clear();
        let pending =
            |v: &EditorView| matches!(v.wake_demand(now * 1_000_000), WakeDemand::ContinuousFrame);
        if scene.mode == Mode::Split {
            let mid = (w / 2.).floor();
            let panes = [
                Rect::new(0., TOP, mid, bounds.height),
                Rect::new(mid, TOP, w - mid, bounds.height),
            ];
            let r = &mut scene.review;
            prepare(&mut r.base, panes[0], size.scale);
            prepare(&mut r.target, panes[1], size.scale);
            let Some(Projection::Split(pair)) = &mut r.projection else {
                return Err("Missing split view".into());
            };
            let (l, t) = (&mut r.base.view, &mut r.target.view);
            match pair.prepare_frame(r.leader, l, t, panes, cache) {
                Ok(_) => (),
                Err(DiffError::AlignmentUnsettled) => more = true,
                Err(e) => return Err(issue(e)),
            }
            l.paint_prepared(panes[0], 1., &mut self.list);
            t.paint_prepared(panes[1], 1., &mut self.list);
            more |= pending(l) || pending(t);
        } else {
            let pane = scene.active_mut();
            prepare(pane, bounds, size.scale);
            let v = &mut pane.view;
            v.prepare_frame(bounds, cache);
            v.paint_prepared(bounds, 1., &mut self.list);
            more |= pending(v);
        }
        let mut ctx = EditorPaintContext::new(
            &mut self.list,
            cache.font_scope(),
            Rect::new(0., 0., w, h),
            1.,
        );
        let mut ui = Chrome {
            labels: &mut self.labels,
            index: 0,
            scratch: &mut self.scratch,
            cache,
            scale: size.scale,
        };
        ui.paint(&mut ctx, scene, w, h, self.sidebar);
        Ok(if more { Some(0) } else { delay })
    }
}

#[derive(Default)]
struct Label {
    text: String,
    shape: ShapedParagraph,
    key: Option<(fret_render::FontScope, f32, f32, bool)>,
}
struct Chrome<'a> {
    cache: &'a mut TextLayoutCache,
    labels: &'a mut Vec<Label>,
    index: usize,
    scratch: &'a mut String,
    scale: f32,
}
impl Chrome<'_> {
    fn label(
        &mut self,
        ctx: &mut EditorPaintContext<'_>,
        r: Rect,
        text: impl std::fmt::Display,
        ink: Color,
        size: f32,
        bold: bool,
    ) {
        if r.width <= 0. {
            return;
        }
        if self.labels.len() <= self.index {
            self.labels.push(Label::default());
        }
        let label = &mut self.labels[self.index];
        self.index += 1;
        self.scratch.clear();
        write!(self.scratch, "{text}").unwrap();
        let key = (self.cache.font_scope(), self.scale, size, bold);
        if label.key != Some(key) || label.text != *self.scratch {
            label.text.clone_from(self.scratch);
            let style = TextStyle::default().with(|s| {
                s.font_family = "Inter Variable, sans-serif".into();
                s.font_size = Length::Px(size);
                s.font_weight = FontWeight::new(if bold { 620. } else { 450. });
            });
            self.cache.shape_paragraph(
                &ParagraphShapeRequest::new(&label.text, style).with_scale_factor(self.scale),
                &mut label.shape,
            );
            label.key = Some(key);
        }
        ctx.with_clip(r, 0., |ctx| {
            let y = (r.y + (r.height - label.shape.height()) * 0.5).round();
            let _ = label.shape.paint_glyphs([r.x, y], ink, &[], ctx);
        });
    }
    fn paint(&mut self, ctx: &mut EditorPaintContext<'_>, s: &Scene, w: f32, h: f32, sidebar: f32) {
        let v = &s.active().view;
        let t = v.theme();
        let light = t.background == EditorTheme::light().background;
        let contrast = t.background == Color::BLACK;
        let (panel, muted, accent, raised, green, orange) = if light {
            (0xf5f7fa, 0x4d5e77, 0x6040c0, 0xe8e4ff, 0x097049, 0x994100)
        } else if contrast {
            (0x000000, 0xe3edff, 0xffed89, 0x253149, 0x76ffc7, 0xffbd99)
        } else {
            (0x1b1f28, 0x9eacc2, 0xbda5ff, 0x302c48, 0x71dfb5, 0xffac7b)
        };
        let [panel, muted, accent, raised, green, orange] =
            [panel, muted, accent, raised, green, orange].map(rgb);
        let ink = t.foreground;
        let rule = t.gutter_divider;
        let bottom = h - FOOT;
        let edge = w - sidebar;
        ctx.fill_rect(Rect::new(0., 0., w, TOP), panel);
        ctx.fill_rect(Rect::new(0., TOP - 1., w, 1.), rule);
        ctx.fill_rect(Rect::new(0., bottom, w, FOOT), panel);
        ctx.fill_rect(Rect::new(0., bottom, w, 1.), rule);
        let split = s.mode == Mode::Split;
        for pane in 0..if split { 2 } else { 1 } {
            let width = if split { (w * 0.5).floor() } else { edge };
            let x = width * pane as f32;
            let name = if s.mode == Mode::Code {
                "kernel.rs"
            } else {
                "route.rs"
            };
            let path = match s.mode {
                Mode::Code => "editor-core  /  src",
                Mode::Split if pane == 0 => "Original",
                Mode::Split => "Modified",
                Mode::Inline => "Unified diff",
                Mode::Ghost => "geometry  /  src",
            };
            if pane == 1 {
                ctx.fill_rect(Rect::new(x, 0., 1., bottom), rule);
            }
            self.label(
                ctx,
                Rect::new(x + 18., 0., 24., TOP),
                "RS",
                orange,
                13.,
                true,
            );
            self.label(
                ctx,
                Rect::new(x + 46., 0., (width - 52.).min(90.), TOP),
                name,
                ink,
                15.,
                true,
            );
            self.label(
                ctx,
                Rect::new(
                    x + 136.,
                    0.,
                    if width >= 250. { width - 146. } else { 0. },
                    TOP,
                ),
                path,
                muted,
                13.,
                false,
            );
            ctx.fill_rect(
                Rect::new(x + 1., TOP - 2., (width - 2.).clamp(0., 122.), 2.),
                if split && pane == 1 { green } else { accent },
            );
        }
        // Mark the exact hunk addressed by the toolbar, including in narrow views.
        let mark = |ctx: &mut EditorPaintContext<'_>, pane: &Pane, line| {
            let frame = pane.view.snapshot();
            if let Some(row) = frame.line_screen_y_range(line) {
                let y = (row.start + row.end) * 0.5;
                if y >= TOP + frame.top_occlusion_px() && y < bottom {
                    ctx.rounded_rect(
                        Rect::new(frame.regions().gutter_rect.x + 5., y - 3., 6., 6.),
                        3.,
                        accent,
                    );
                }
            }
        };
        if s.mode.review()
            && let Some(hunk) = s.review.doc().and_then(|d| d.hunks().get(s.review.index))
        {
            if split {
                mark(ctx, &s.review.base, hunk.base_lines.start);
            }
            mark(ctx, &s.review.target, hunk.target_lines.start);
        } else if s.mode == Mode::Ghost
            && let Some(h) = s.stream.selected.and_then(|id| s.stream.session.hunk(id))
        {
            mark(ctx, &s.ai, v.rope().byte_to_line(h.anchor_range().start));
        }
        if s.mode.review() && w > 800. {
            let n = s.review.count();
            self.label(
                ctx,
                Rect::new(w - 144., 0., 138., TOP),
                format_args!("Hunk {} of {n}", (s.review.index + 1).min(n)),
                accent,
                13.,
                true,
            );
        }
        if s.mode == Mode::Ghost && edge > 540. {
            let stream = &s.stream;
            let ready = stream
                .session
                .hunks()
                .filter(|h| h.state() == HunkState::Ready)
                .count();
            let state = if stream.pending() {
                if stream.paused {
                    "Stream paused"
                } else {
                    "Streaming edits"
                }
            } else {
                "AI Ghost Diff"
            };
            ctx.rounded_rect(Rect::new(edge - 220., 18., 8., 8.), 4., green);
            self.label(
                ctx,
                Rect::new(edge - 202., 0., 196., TOP),
                format_args!("{state}   /   {ready} ready"),
                ink,
                13.,
                true,
            );
        }
        if sidebar > 0. {
            let x = edge + 22.;
            ctx.fill_rect(Rect::new(edge, 0., sidebar, bottom), panel);
            ctx.fill_rect(Rect::new(edge, 0., 1., bottom), rule);
            ctx.fill_rect(Rect::new(edge, TOP - 1., sidebar, 1.), rule);
            self.label(
                ctx,
                Rect::new(x, 0., 245., TOP),
                "AI  /  REVIEW",
                accent,
                12.,
                true,
            );
            self.label(
                ctx,
                Rect::new(x, 63., 250., 28.),
                "Refactor route sampling",
                ink,
                18.,
                true,
            );
            self.label(
                ctx,
                Rect::new(x, 97., 254., 20.),
                "Check spacing and simplify",
                muted,
                14.,
                false,
            );
            self.label(
                ctx,
                Rect::new(x, 117., 254., 20.),
                "interpolation along the path.",
                muted,
                14.,
                false,
            );
            for (i, p) in PROPOSALS.iter().enumerate() {
                let y = FIRST + ROW * i as f32;
                let id = AiHunkId(i as u64);
                let stream = &s.stream;
                let selected = stream.selected == Some(id);
                if selected {
                    ctx.rounded_rect(
                        Rect::new(edge + 12., y, sidebar - 24., ROW - 6.),
                        7.,
                        raised,
                    );
                    ctx.rounded_rect(Rect::new(edge + 12., y + 12., 3., 32.), 1.5, accent);
                }
                let (state, color) = match stream.state(id) {
                    Some(HunkState::Ready) => ("Ready", green),
                    Some(HunkState::Streaming) => ("Streaming", accent),
                    Some(HunkState::Accepted) => ("Accepted", green),
                    Some(HunkState::Rejected) => ("Rejected", muted),
                    Some(HunkState::Conflicted { .. }) => ("Conflict", orange),
                    None if stream.pending() => ("Queued", muted),
                    _ => ("Skipped", muted),
                };
                self.label(
                    ctx,
                    Rect::new(x + 4., y + 7., 30., 23.),
                    format_args!("{:02}", i + 1),
                    if selected { accent } else { muted },
                    13.,
                    true,
                );
                self.label(
                    ctx,
                    Rect::new(x + 34., y + 7., 217., 23.),
                    p.title,
                    ink,
                    14.,
                    true,
                );
                ctx.rounded_rect(Rect::new(x + 35., y + 39., 6., 6.), 3., color);
                self.label(
                    ctx,
                    Rect::new(x + 48., y + 31., 78., 22.),
                    state,
                    color,
                    12.,
                    false,
                );
                if let Some(hunk) = stream.session.hunk(id)
                    && let Some(range) = hunk.display_anchor()
                {
                    let line = v.rope().byte_to_line(range.start) + 1;
                    self.label(
                        ctx,
                        Rect::new(x + 138., y + 31., 100., 22.),
                        format_args!("Line {line}"),
                        muted,
                        12.,
                        false,
                    );
                }
            }
            if h > 630. {
                ctx.fill_rect(Rect::new(x, bottom - 121., sidebar - 44., 1.), rule);
                self.label(
                    ctx,
                    Rect::new(x, bottom - 108., 250., 22.),
                    "REVIEW SHORTCUTS",
                    muted,
                    11.,
                    true,
                );
                for (i, (key, caption)) in [("Alt + ]", "Next hunk"), ("Alt + [", "Previous hunk")]
                    .iter()
                    .enumerate()
                {
                    let y = bottom - 78. + i as f32 * 32.;
                    ctx.stroke_rounded_rect(Rect::new(x, y, 58., 24.), 5., 1., t.line_number);
                    self.label(ctx, Rect::new(x + 9., y, 50., 24.), key, ink, 12., false);
                    self.label(
                        ctx,
                        Rect::new(x + 72., y, 165., 24.),
                        caption,
                        muted,
                        13.,
                        false,
                    );
                }
            }
        }
        let status = v.status_snapshot();
        self.label(
            ctx,
            Rect::new(17., bottom, 165., FOOT),
            format_args!("Ln {},  Col {}", status.line, status.column),
            ink,
            13.,
            false,
        );
        if w > 390. {
            self.label(
                ctx,
                Rect::new(178., bottom, 190., FOOT),
                format_args!(
                    "{} lines    /    Rev {}",
                    v.rope().line_count(),
                    v.revision()
                ),
                muted,
                13.,
                false,
            );
        }
        if w > 690. {
            let state = if s.mode.review() {
                "Review only"
            } else if v.background_pending() {
                "Highlighting"
            } else {
                "Rust"
            };
            let eol = match status.eol {
                LineEnding::CrLf => "CRLF",
                LineEnding::Cr => "CR",
                _ => "LF",
            };
            self.label(
                ctx,
                Rect::new(w - 263., bottom, 260., FOOT),
                format_args!("{state}     UTF-8     {eol}     Spaces  4"),
                muted,
                13.,
                false,
            );
        }
    }
}
