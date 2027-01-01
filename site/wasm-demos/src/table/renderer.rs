#[cfg(target_arch = "wasm32")]
mod presenters {
    //! Device resources are disposable. The data, viewport and selection live in the host.
    use crate::TableWeb;
    use crate::present::{CpuPresenter, GpuPresenter};
    use wasm_bindgen::prelude::*;
    use web_sys::HtmlCanvasElement;

    #[wasm_bindgen]
    pub struct TableCpu {
        presenter: CpuPresenter,
    }

    #[wasm_bindgen]
    impl TableCpu {
        #[wasm_bindgen(constructor)]
        pub fn new(canvas: HtmlCanvasElement) -> Result<Self, JsError> {
            Ok(Self {
                presenter: CpuPresenter::new(canvas)?,
            })
        }
        pub fn activate(&mut self, studio: &mut TableWeb) {
            studio.draw_calls = None;
            self.presenter.invalidate();
        }
        pub fn invalidate(&mut self) {
            self.presenter.invalidate();
        }
        pub fn present(&mut self, studio: &TableWeb) -> Result<bool, JsError> {
            self.presenter.present_frame(studio.frame())?;
            Ok(false)
        }
    }

    #[wasm_bindgen]
    pub struct TableGpu {
        presenter: GpuPresenter,
    }

    #[wasm_bindgen]
    impl TableGpu {
        pub async fn create(
            canvas: HtmlCanvasElement,
            on_invalidate: Option<js_sys::Function>,
        ) -> Result<TableGpu, JsError> {
            let presenter = GpuPresenter::create_with_wake(canvas, on_invalidate).await?;
            presenter.check_device()?;
            Ok(Self { presenter })
        }
        pub fn activate(&mut self, studio: &mut TableWeb) -> Result<(), JsError> {
            self.presenter.check_device()?;
            studio.draw_calls = None;
            self.presenter.invalidate();
            Ok(())
        }
        pub fn present(&mut self, studio: &mut TableWeb) -> Result<bool, JsError> {
            if let Some(stats) = self.presenter.present_frame(studio.frame())? {
                studio.draw_calls = Some(stats.draw_calls);
            }
            Ok(self.presenter.needs_retry())
        }
    }
}
use super::{scene::*, *};
use fret_core::{
    EditorPaintContext,
    paint::{PaintOverlay, PaintOverlayContext},
};
use fret_data::HostBindableMount;
use fret_editor::LayerLabel;
use fret_grid::{Cell, GridSlot};
use fret_render::{Color, Icon};
use fret_table::{ColumnPin, SortDirection, TableRowKey};
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct Palette {
    base: Color,
    panel: Color,
    raised: Color,
    hover: Color,
    line: Color,
    divider: Color,
    grip: Color,
    ink: Color,
    muted: Color,
    focus: Color,
    shadow: Color,
    tones: [(Color, Color); 4],
}
impl Palette {
    fn read(mount: &MountedBundle, tree: &UiTree, node: NodeId) -> Result<Self> {
        let color = |key| {
            mount
                .token_handle(key)
                .and_then(|token| mount.resolve_token(tree, node, token))
                .ok_or_else(|| format!("Missing theme token {key}"))
        };
        Ok(Self {
            base: color("AppTokens.surface.base")?,
            panel: color("AppTokens.surface.raised")?,
            raised: color("AppTokens.surface.muted_subtle")?,
            hover: color("AppTokens.surface.hover")?,
            line: color("AppTokens.border.subtle")?,
            divider: color("AppTokens.border.default")?,
            grip: color("AppTokens.border.choice")?,
            ink: color("AppTokens.text.primary")?,
            muted: color("AppTokens.text.secondary")?,
            focus: color("AppTokens.border.focus")?,
            shadow: color("AppTokens.shadow.popup_ambient")?,
            tones: [
                (
                    color("AppTokens.status.success_tint")?,
                    color("AppTokens.status.success_ink")?,
                ),
                (
                    color("AppTokens.status.info_tint")?,
                    color("AppTokens.status.info_ink")?,
                ),
                (
                    color("AppTokens.status.warning_tint")?,
                    color("AppTokens.status.warning_ink")?,
                ),
                (
                    color("AppTokens.status.danger_tint")?,
                    color("AppTokens.status.danger_ink")?,
                ),
            ],
        })
    }
}

pub(super) struct Renderer {
    pub canvas: NodeId,
    pub dirty: bool,
    list: DrawList,
    labels: Vec<LayerLabel>,
    scratch: String,
    icons: HashMap<&'static str, Icon>,
}
impl Renderer {
    pub fn new(canvas: NodeId) -> Result<Self> {
        macro_rules! icons {
            ($($name:literal),*) => {
                HashMap::from([$(
                    ($name, Icon::from_svg_bytes(include_bytes!(concat!(
                        "../../../../registries/fret-ui-icons/assets/icons/", $name, ".svg"
                    ))).ok_or($name)?)
                ),*])
            };
        }
        let icons = icons!(
            "folder_open",
            "folder",
            "chevron_down",
            "chevron_right",
            "chevron_left",
            "mesh",
            "material",
            "texture",
            "prefab",
            "arrow_up",
            "arrow_down",
            "pin",
            "check",
            "plus"
        );
        Ok(Self {
            canvas,
            dirty: true,
            list: DrawList::new(),
            labels: Vec::new(),
            scratch: String::new(),
            icons,
        })
    }
    pub fn prepare(
        &mut self,
        scene: &Scene,
        mount: &MountedBundle,
        frame: &mut SurfaceFrame<'_>,
        scale: f32,
    ) -> Result<()> {
        if !std::mem::take(&mut self.dirty) {
            return Ok(());
        }
        let p = Palette::read(mount, frame.tree(), self.canvas)?;
        self.list.clear();
        let mut ctx =
            EditorPaintContext::new(&mut self.list, frame.text().font_scope(), scene.bounds, 1.);
        let mut painter = Painter {
            scene,
            p,
            rtl: frame.tree().root_direction() == Direction::Rtl,
            labels: &mut self.labels,
            scratch: &mut self.scratch,
            index: 0,
            icons: &self.icons,
            text: frame.text_mut(),
            scale,
        };
        let r = scene.bounds;
        let content = scene.content_rect();
        let clip = painter.rect(content.x, content.y, content.width, content.height);
        ctx.with_clip(clip, 0., |ctx| match &scene.view {
            View::Table(s) => painter.table(ctx, s),
            View::Grid(g) => painter.grid(ctx, g),
        });
        for axis in 0..2 {
            let track = if axis == 0 {
                painter.rect(0., content.height, r.width, BAR)
            } else {
                painter.rect(content.width, 0., BAR, content.height)
            };
            ctx.fill_rect(track, p.base);
            if let Some((start, len)) = scene.thumb(axis) {
                let thumb = if axis == 0 {
                    painter.rect(start + 2., r.height - 9., len - 4., 6.)
                } else {
                    painter.rect(r.width - 9., start + 2., 6., len - 4.)
                };
                let active = scene
                    .drag
                    .as_ref()
                    .is_some_and(|d| matches!(d.gesture,Gesture::Scroll{axis:a,..} if a==axis));
                ctx.rounded_rect(thumb, 3., if active { p.ink } else { p.grip });
            }
        }
        Ok(())
    }
}
impl PaintOverlay for Renderer {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (node == self.canvas).then_some(bounds)
    }
    fn paint(&mut self, _tree: &UiTree, _context: PaintOverlayContext, out: &mut DrawList) {
        out.append_remapped(&self.list, None, |slot| slot)
            .expect("balanced workbench overlay in the surface font scope");
    }
}
struct Painter<'a> {
    scene: &'a Scene,
    p: Palette,
    rtl: bool,
    labels: &'a mut Vec<LayerLabel>,
    scratch: &'a mut String,
    index: usize,
    icons: &'a HashMap<&'static str, Icon>,
    text: &'a mut TextLayoutCache,
    scale: f32,
}
impl Painter<'_> {
    fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        let r = self.scene.bounds;
        Rect::new(
            r.x + if self.rtl { r.width - x - w } else { x },
            r.y + y,
            w,
            h,
        )
    }
    fn label(
        &mut self,
        ctx: &mut EditorPaintContext<'_>,
        mut rect: Rect,
        text: impl std::fmt::Display,
        color: Color,
        bold: bool,
    ) {
        if self.labels.len() <= self.index {
            self.labels.push(LayerLabel::default());
        }
        let label = &mut self.labels[self.index];
        self.index += 1;
        use std::fmt::Write;
        self.scratch.clear();
        write!(self.scratch, "{text}").unwrap();
        label.set_text(self.scratch);
        label.prepare(self.text, self.scale, 13., bold);
        if self.rtl {
            rect.x += (rect.width - label.width()).max(0.);
        }
        label.paint(ctx, rect, color);
    }
    fn icon(&self, ctx: &mut EditorPaintContext<'_>, name: &str, r: Rect, color: Color) {
        ctx.push_icon(&self.icons[name], r, color);
    }
    fn table(&mut self, ctx: &mut EditorPaintContext<'_>, s: &Sheet) {
        let w = s.window();
        let p = self.p;
        let (tint, accent) = p.tones[1];
        let hover = self.scene.hover;
        let active = hover.and_then(|pt| s.hit(pt));
        let resizing = match self.scene.drag.as_ref().map(|d| d.gesture) {
            Some(Gesture::Resize { column, .. }) => Some(column),
            _ => hover
                .filter(|pt| pt[1] < HEADER)
                .and_then(|pt| s.divider(pt[0]))
                .map(|c| c.index()),
        };
        let height = self.scene.content_rect().height;
        let width = w.viewport[0] as f32;
        ctx.fill_rect(self.rect(0., 0., width, HEADER), p.raised);
        for c in w.columns.iter().filter(|c| c.visible()) {
            let x = c.x() as f32;
            let cw = c.width() as f32;
            let clip = w.column_clip(c.pin());
            let pane = self.rect(
                clip.start as f32,
                0.,
                (clip.end - clip.start) as f32,
                height,
            );
            let Some(col) = pane.intersection(self.rect(x, 0., cw, height)) else {
                continue;
            };
            ctx.with_clip(col, 0., |ctx| {
                let sort = s.table.sort_spec();
                let sorted = sort.iter().enumerate().find(|(_, k)| k.column() == c.key());
                let head = self.rect(x, 0., cw, HEADER);
                if hover.is_some_and(|[mx, my]| my < HEADER && mx >= x && mx < x + cw) {
                    ctx.fill_rect(head, p.hover);
                }
                let mut left = x + 16.;
                if c.pin() != ColumnPin::None {
                    self.icon(ctx, "pin", self.rect(left, 13., 14., 14.), p.muted);
                    left += 20.;
                }
                self.label(
                    ctx,
                    self.rect(
                        left,
                        0.,
                        x + cw - left - if sorted.is_some() { 32. } else { 8. },
                        HEADER,
                    ),
                    c.key(),
                    if sorted.is_some() { accent } else { p.ink },
                    true,
                );
                if let Some((i, k)) = sorted {
                    self.icon(
                        ctx,
                        if k.direction() == SortDirection::Ascending {
                            "arrow_up"
                        } else {
                            "arrow_down"
                        },
                        self.rect(x + cw - 31., 12., 16., 16.),
                        accent,
                    );
                    if sort.len() > 1 {
                        self.label(
                            ctx,
                            self.rect(x + cw - 16., 0., 13., HEADER),
                            i + 1,
                            accent,
                            true,
                        );
                    }
                }
                let handle = Sheet::handle(c);
                ctx.fill_rect(self.rect(handle, 12., 2., 16.), p.grip);
                ctx.with_clip(self.rect(x, HEADER, cw, height - HEADER), 0., |ctx| {
                    for row in &w.rows {
                        let TableRowKey::Data(key) = row.row().key() else {
                            continue;
                        };
                        let Some(raw) = s.table.row(key) else {
                            continue;
                        };
                        let group = row.row().depth() == 0 && self.scene.preset == "table-tree";
                        let y = row.y() as f32 + HEADER;
                        let h = row.height() as f32;
                        let cell = Cell::new(row.index(), c.index());
                        let r = self.rect(x, y, cw, h);
                        let selected = s.selected_at(cell, key, c.key());
                        let bg = if selected {
                            tint
                        } else if active.is_some_and(|a| a.row() == cell.row()) {
                            p.hover
                        } else if group {
                            p.raised
                        } else if c.pin() != ColumnPin::None {
                            p.panel
                        } else {
                            p.base
                        };
                        ctx.fill_rect(r, bg);
                        ctx.fill_rect(self.rect(x, y + h - 1., cw, 1.), p.line);
                        let v = raw.cell(c.key());
                        let text = v.and_then(|v| v.as_str()).unwrap_or_default();
                        let n = v.and_then(|v| v.as_i64()).unwrap_or_default();
                        let mut left = x + 16.;
                        let mut ink = if selected || c.index() == 1 || group {
                            p.ink
                        } else {
                            p.muted
                        };
                        match c.key().as_str() {
                            "Status" => {
                                let tone = STATUSES.iter().position(|&s| s == text).unwrap_or(0);
                                let (bg, fg) = p.tones[tone];
                                let left = x + (cw - 90.) / 2.;
                                ctx.rounded_rect(self.rect(left, y + 8., 90., 22.), 11., bg);
                                ctx.rounded_rect(self.rect(left + 11., y + 16., 6., 6.), 3., fg);
                                self.label(ctx, self.rect(left + 24., y, 64., h), text, fg, true);
                            }
                            "Asset" => {
                                if row.row().has_children() {
                                    let arrow = if row.row().expanded() {
                                        "chevron_down"
                                    } else if self.rtl {
                                        "chevron_left"
                                    } else {
                                        "chevron_right"
                                    };
                                    self.icon(
                                        ctx,
                                        arrow,
                                        self.rect(left - 4., y + 11., 16., 16.),
                                        p.muted,
                                    );
                                    left += 20.;
                                    self.icon(
                                        ctx,
                                        if row.row().expanded() {
                                            "folder_open"
                                        } else {
                                            "folder"
                                        },
                                        self.rect(left, y + 10., 18., 18.),
                                        p.tones[2].1,
                                    );
                                } else {
                                    if row.row().depth() != 0 {
                                        left += 38.;
                                        ctx.fill_rect(self.rect(x + 43., y, 1., h), p.divider);
                                    }
                                    let ty = raw
                                        .cell("Type")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or_default();
                                    let index =
                                        TYPES.iter().position(|&t| ty == t).unwrap_or_default();
                                    self.icon(
                                        ctx,
                                        GLYPHS[index],
                                        self.rect(left, y + 11., 16., 16.),
                                        p.tones[index].1,
                                    );
                                }
                                left += 26.;
                                self.label(
                                    ctx,
                                    self.rect(left, y, x + cw - left - 8., h),
                                    text,
                                    ink,
                                    group,
                                );
                            }
                            "Budget" => {
                                let len = (cw - 76.).max(8.);
                                let tone = if n > 85 {
                                    3
                                } else if n > 70 {
                                    2
                                } else {
                                    0
                                };
                                ctx.rounded_rect(self.rect(left, y + 17., len, 5.), 2.5, p.divider);
                                ctx.rounded_rect(
                                    self.rect(left, y + 17., len * n as f32 / 100., 5.),
                                    2.5,
                                    p.tones[tone].1,
                                );
                                self.label(
                                    ctx,
                                    self.rect(left + len + 10., y, 44., h),
                                    format_args!("{n}%"),
                                    ink,
                                    false,
                                );
                            }
                            _ => {
                                let value = match c.key().as_str() {
                                    "Version" => format_args!("v{n:02}"),
                                    "Size" => format_args!("{:.1} MB", n as f32 / 10.),
                                    "Triangles" => format_args!("{},{:03}", n / 1000, n % 1000),
                                    "Updated" => format_args!("Jun {n:02}"),
                                    "Owner" => {
                                        let tone = text.as_bytes()[0] as usize % 4;
                                        let (bg, fg) = p.tones[tone];
                                        ctx.rounded_rect(
                                            self.rect(left, y + 8., 22., 22.),
                                            11.,
                                            bg,
                                        );
                                        self.label(
                                            ctx,
                                            self.rect(left + 6., y, 15., h),
                                            &text[..1],
                                            fg,
                                            true,
                                        );
                                        left += 30.;
                                        format_args!("{text}")
                                    }
                                    _ if v.is_none() => format_args!("–"),
                                    _ if text.is_empty() => {
                                        format_args!("{:.1} MB", n as f32 / 10.)
                                    }
                                    _ => format_args!("{text}"),
                                };
                                if c.index() == 0 && selected {
                                    ink = accent;
                                }
                                self.label(
                                    ctx,
                                    self.rect(left, y, x + cw - left - 6., h),
                                    value,
                                    ink,
                                    false,
                                );
                            }
                        }
                        if selected {
                            let contains = |ri: usize, ci: usize| {
                                w.rows.iter().find(|v| v.index() == ri).is_some_and(|v| {
                                    let TableRowKey::Data(k) = v.row().key() else {
                                        return false;
                                    };
                                    s.table.columns().get(ci).is_some_and(|c| {
                                        s.selected_at(Cell::new(ri, ci), k, c.key())
                                    })
                                })
                            };
                            if !contains(row.index().wrapping_sub(1), c.index()) {
                                ctx.fill_rect(self.rect(x, y, cw, 2.), accent);
                            }
                            if !contains(row.index() + 1, c.index()) {
                                ctx.fill_rect(self.rect(x, y + h - 2., cw, 2.), accent);
                            }
                            if !contains(row.index(), c.index().wrapping_sub(1)) {
                                ctx.fill_rect(self.rect(x, y, 2., h), accent);
                            }
                            if !contains(row.index(), c.index() + 1) {
                                ctx.fill_rect(self.rect(x + cw - 2., y, 2., h), accent);
                            }
                        }
                        if s.focus == Some(cell) {
                            ctx.stroke_rect(r, 2., p.focus);
                        } else if active == Some(cell) {
                            ctx.stroke_rect(r, 1., p.grip);
                        }
                    }
                });
                if resizing == Some(c.index()) {
                    ctx.fill_rect(self.rect(handle, 0., 2., height), accent);
                }
            });
        }
        let center = w.column_clip(ColumnPin::None);
        for (edge, sign) in [(center.start as f32, 1.), (center.end as f32, -1.)] {
            ctx.fill_rect(self.rect(edge, 0., 1., height), p.divider);
            for i in 0..5 {
                ctx.fill_rect(
                    self.rect(edge + sign * (i + 1) as f32, 0., 1., height),
                    p.shadow.modulate_alpha((5 - i) as f32 / 5.),
                );
            }
        }
        ctx.fill_rect(self.rect(0., HEADER - 1., width, 1.), p.divider);
    }
    fn grid(&mut self, ctx: &mut EditorPaintContext<'_>, g: &Catalog) {
        let p = self.p;
        ctx.fill_rect(self.scene.bounds, p.base);
        let hover = self.scene.hover.and_then(|point| g.hit(point));
        let moving = self
            .scene
            .drag
            .as_ref()
            .is_some_and(|d| d.moved && matches!(d.gesture, Gesture::Transfer(_)));
        for tile in g.plan.tiles() {
            let r = tile.rect();
            let (x, y, w, h) = (r.x as f32, r.y as f32, r.width as f32, r.height as f32);
            let slot = self.rect(x + 5., y + 5., w - 10., h - 10.);
            let over = hover == Some(tile);
            match tile.slot() {
                GridSlot::Header(key) => {
                    ctx.fill_rect(self.rect(0., y, self.scene.bounds.width, h), p.raised);
                    self.icon(
                        ctx,
                        "folder_open",
                        self.rect(16., y + 9., 18., 18.),
                        p.tones[2].1,
                    );
                    if let Some(cat) = g.grid.category(key) {
                        self.label(ctx, self.rect(44., y, w - 48., h), cat.label(), p.ink, true);
                    }
                }
                GridSlot::Empty(_) => {
                    ctx.rounded_rect(slot, 8., if over { p.hover } else { p.panel });
                    ctx.stroke_rounded_rect(
                        slot,
                        8.,
                        1.,
                        if over && moving {
                            p.tones[1].1
                        } else {
                            p.divider
                        },
                    );
                    self.icon(
                        ctx,
                        "plus",
                        self.rect(x + w / 2. - 7., y + h / 2. - 7., 14., 14.),
                        p.grip,
                    );
                }
                GridSlot::Item(key) => {
                    let id = g
                        .grid
                        .item(key)
                        .and_then(|i| i.value().as_u64())
                        .unwrap_or_default() as usize;
                    let idx = item_type(id);
                    let (bg, fg) = p.tones[idx];
                    let selected = g.grid.selected_view().contains(key);
                    let focused = g.grid.selection_cursor() == Some(key);
                    ctx.rounded_rect(
                        slot,
                        8.,
                        if selected {
                            p.tones[1].0
                        } else if over {
                            p.hover
                        } else {
                            p.panel
                        },
                    );
                    ctx.stroke_rounded_rect(
                        slot,
                        8.,
                        if selected || focused { 2. } else { 1. },
                        if focused {
                            p.focus
                        } else if selected {
                            p.tones[1].1
                        } else if over {
                            p.grip
                        } else {
                            p.divider
                        },
                    );
                    let side = if g.matrix { 28. } else { 36. };
                    ctx.rounded_rect(self.rect(x + 15., y + 14., side, side), 7., bg);
                    self.icon(
                        ctx,
                        GLYPHS[idx],
                        self.rect(x + 20., y + 19., side - 10., side - 10.),
                        fg,
                    );
                    if selected {
                        self.icon(
                            ctx,
                            "check",
                            self.rect(x + w - 32., y + 15., 16., 16.),
                            p.tones[1].1,
                        );
                    }
                    if g.matrix {
                        self.label(
                            ctx,
                            self.rect(x + 15., y + 46., w - 30., 24.),
                            format_args!("{} {:02}", TYPES[idx], id + 1),
                            p.ink,
                            true,
                        );
                    } else {
                        self.label(
                            ctx,
                            self.rect(x + 15., y + 56., w - 30., 22.),
                            format_args!("{} {:05}", TYPES[idx], id + 1),
                            p.ink,
                            true,
                        );
                        self.label(
                            ctx,
                            self.rect(x + 15., y + 78., w - 30., 20.),
                            format_args!("v{:02}   ·   {} MB", id % 17 + 1, id * 67 % 93 + 1),
                            p.muted,
                            false,
                        );
                    }
                }
            }
        }
        if let Some(d) = &self.scene.drag
            && d.moved
            && let Some([x, y]) = self.scene.hover
        {
            let [sx, sy] = d.start;
            if matches!(d.gesture, Gesture::Select { .. }) {
                let y = y.max(g.inset() as f32);
                let r = self.rect(x.min(sx), y.min(sy), (x - sx).abs(), (y - sy).abs());
                ctx.fill_rect(r, p.tones[1].1.modulate_alpha(0.1));
                ctx.stroke_rect(r, 1., p.tones[1].1);
            } else if moving {
                ctx.rounded_rect(self.rect(x - 17., y - 17., 34., 34.), 8., p.tones[1].0);
                self.icon(
                    ctx,
                    "prefab",
                    self.rect(x - 10., y - 10., 20., 20.),
                    p.tones[1].1,
                );
            }
        }
    }
}
const GLYPHS: [&str; 4] = ["mesh", "material", "texture", "prefab"];
