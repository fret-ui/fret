use std::collections::BTreeMap;

use dockspace::{
    DropZone, LayoutDirection, LogicalRect, NodeId, SolvedEdgeDock, SolvedFloating, SolvedOverlay,
    SolvedSplitter, SolvedTabs, SurfaceId, TabGapIndicator, TabMemberInfo,
};
use fret_core::text::TextLayoutCache;
use fret_dockspace::dockspace_chrome::{
    HeaderActionId, SolvedContentSlots, SolvedHeaderAction, SolvedTabStrip,
};
use fret_dockspace::{DockPainter, PanePlacement, SolvedOpenPopup, TabLabelMeasurer};
use fret_render::{
    Affine2d, BorderWidths, BoxShadow, ClipShape, Color, Corners, DrawCmd, DrawList,
    QuadDecorationView, QuadPaint, Rect, SnapMode, SurfaceMapping,
};

use super::super::{DockTabIndicatorPlacement, HostError};
#[cfg(feature = "backend-cpu")]
use super::dock_damage::{ChromeFrame, ChromePaint};

pub(super) use super::super::docking::DockChromeTheme as DockPalette;
use super::super::docking::{DockTitles, sanitize_color};
use fret_dockspace::dockspace_chrome::TabStripHit;
pub(super) struct Painter<'a, F> {
    pub(super) list: &'a mut DrawList,
    pub(super) text: &'a mut TextLayoutCache,
    pub(super) titles: &'a mut DockTitles,
    pub(super) strips: &'a BTreeMap<NodeId, SolvedTabStrip>,
    pub(super) layout: Option<&'a dockspace::SurfaceLayout>,
    pub(super) scale: f32,
    pub(super) palette: DockPalette,
    pub(super) pane: F,
    #[cfg(feature = "backend-cpu")]
    pub(super) chrome: Option<&'a mut ChromeFrame>,
}

fn rect(bounds: LogicalRect) -> Rect {
    Rect::new(
        bounds.x() as f32,
        bounds.y() as f32,
        bounds.width() as f32,
        bounds.height() as f32,
    )
}

fn shrink_rect(rect: Rect, inset: f32) -> Rect {
    let inset = inset.max(0.0).min(rect.width * 0.5).min(rect.height * 0.5);
    Rect::new(
        rect.x + inset,
        rect.y + inset,
        (rect.width - inset * 2.0).max(0.0),
        (rect.height - inset * 2.0).max(0.0),
    )
}

fn scale_alpha(color: Color, factor: f32) -> Color {
    let color = sanitize_color(color);
    let alpha = if factor.is_finite() {
        (color.a * factor).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Color::from_linear(color.r, color.g, color.b, alpha)
}

const GUIDE_CUE_INSET: f32 = 5.0;
const GUIDE_CUE_EDGE_FRACTION: f32 = 0.38;
const GUIDE_DISABLED_FILL_OPACITY: f32 = 0.35;
const GUIDE_DISABLED_CUE_OPACITY: f32 = 0.5;

fn describe_guide_cue(zone: DropZone, button: Rect) -> (Rect, Rect) {
    let pane = shrink_rect(button, GUIDE_CUE_INSET);
    let inner = shrink_rect(pane, 2.0);
    let width = (inner.width * GUIDE_CUE_EDGE_FRACTION)
        .max(1.0)
        .min(inner.width);
    let height = (inner.height * GUIDE_CUE_EDGE_FRACTION)
        .max(1.0)
        .min(inner.height);
    let emphasis = match zone {
        DropZone::Center => {
            let cw = inner.width * 0.62;
            let ch = inner.height * 0.62;
            Rect::new(
                inner.x + (inner.width - cw) * 0.5,
                inner.y + (inner.height - ch) * 0.5,
                cw,
                ch,
            )
        }
        DropZone::Left => Rect::new(inner.x, inner.y, width, inner.height),
        DropZone::Right => Rect::new(inner.x + inner.width - width, inner.y, width, inner.height),
        DropZone::Top => Rect::new(inner.x, inner.y, inner.width, height),
        DropZone::Bottom => Rect::new(
            inner.x,
            inner.y + inner.height - height,
            inner.width,
            height,
        ),
    };
    (pane, emphasis)
}

use std::sync::LazyLock;
static CLOSE: LazyLock<fret_render::Icon> =
    LazyLock::new(|| line_icon("M 5 5 L 19 19 M 19 5 L 5 19"));
static LEFT: LazyLock<fret_render::Icon> = LazyLock::new(|| line_icon("M 15 5 L 8 12 L 15 19"));
static RIGHT: LazyLock<fret_render::Icon> = LazyLock::new(|| line_icon("M 9 5 L 16 12 L 9 19"));
static MENU: LazyLock<fret_render::Icon> = LazyLock::new(|| line_icon("M 5 8 L 12 15 L 19 8"));

fn action_icon(action: HeaderActionId) -> &'static fret_render::Icon {
    static PIN: LazyLock<fret_render::Icon> =
        LazyLock::new(|| line_icon("M6 3H18 M8 3V10L5 14V15H19V14L16 10V3 M12 15V22"));
    static FLOAT: LazyLock<fret_render::Icon> =
        LazyLock::new(|| line_icon("M5 8H2V21H16V18 M8 3H22V15H8Z"));
    static ZOOM: LazyLock<fret_render::Icon> =
        LazyLock::new(|| line_icon("M3 9V3H9 M15 3H21V9 M21 15V21H15 M9 21H3V15"));
    static OUT: LazyLock<fret_render::Icon> =
        LazyLock::new(|| line_icon("M10 5H3V21H19V14 M13 3H21V11 M21 3L10 14"));
    static DOCK: LazyLock<fret_render::Icon> =
        LazyLock::new(|| line_icon("M3 4H21V20H3Z M15 4V20"));
    static MORE: LazyLock<fret_render::Icon> = LazyLock::new(|| {
        fret_render::Icon::new([fret_render::IconPath::new(
            "M10 3H14V7H10Z M10 10H14V14H10Z M10 17H14V21H10Z",
            fret_render::IconStyle::Fill,
        )])
    });
    match action {
        HeaderActionId::Close => &CLOSE,
        HeaderActionId::TabList => &MENU,
        HeaderActionId::Pin => &PIN,
        HeaderActionId::Float => &FLOAT,
        HeaderActionId::Zoom => &ZOOM,
        HeaderActionId::PopOut => &OUT,
        HeaderActionId::DockBack => &DOCK,
        HeaderActionId::CollapseDrawer => &MENU,
        HeaderActionId::PaneMenu | HeaderActionId::Custom(_) => &MORE,
    }
}

#[derive(Clone, Copy)]
struct Card {
    bounds: Rect,
    corners: Corners,
    border: BorderWidths,
    color: Color,
}

impl Card {
    fn new(bounds: Rect, palette: DockPalette) -> Self {
        let limit = bounds.width.min(bounds.height) * 0.5;
        let color = palette.resolved_group_border();
        let width = if color.is_some() {
            palette.resolved_group_border_width().min(limit)
        } else {
            0.
        };
        Self {
            bounds,
            corners: Corners::all(palette.resolved_group_corner_radius().min(limit)),
            border: BorderWidths::all(width),
            color: color.unwrap_or(Color::TRANSPARENT),
        }
    }

    fn clip(self) -> ClipShape {
        ClipShape::host_padding_box(self.bounds, self.corners, self.border)
    }
}

impl<F> Painter<'_, F> {
    fn cards(&self) -> bool {
        self.palette.resolved_group_corner_radius() > 0.
            || self.palette.group_border.is_some()
            || self.palette.active_group_border.is_some()
            || self.palette.group_shadow.is_some()
    }

    fn card(&self, bounds: Rect, item: Option<dockspace::ItemId>) -> Card {
        let mut palette = self.palette;
        if item.is_some() && item == self.titles.active_item {
            palette.group_border = palette.active_group_border.or(palette.group_border);
        }
        Card::new(bounds, palette)
    }

    fn paint_card(&mut self, card: Card) {
        self.quad(
            card.bounds,
            self.palette.chrome,
            card.border,
            QuadPaint::default().with(|paint| {
                paint.border_color = card.color;
                paint.corners = card.corners;
                paint.decoration = None;
            }),
            self.palette.group_shadow.map(|color| BoxShadow {
                offset: [0., 2.],
                blur: 6.,
                spread: 0.,
                color,
                inset: false,
            }),
        );
    }

    fn quad(
        &mut self,
        bounds: Rect,
        color: Color,
        border: BorderWidths,
        mut paint: QuadPaint,
        shadow: Option<BoxShadow>,
    ) {
        let color = sanitize_color(color);
        paint.border_color = sanitize_color(paint.border_color);
        let shadow = shadow.map(|mut shadow| {
            shadow.color = sanitize_color(shadow.color);
            shadow
        });
        #[cfg(feature = "backend-cpu")]
        if let Some(chrome) = &mut self.chrome {
            let pad = shadow.map_or(0.0, BoxShadow::outer_outset);
            chrome.draw(
                Rect::new(
                    bounds.x - pad,
                    bounds.y - pad,
                    bounds.width + 2.0 * pad,
                    bounds.height + 2.0 * pad,
                ),
                ChromePaint::Quad(bounds, color, border, paint, shadow),
            );
        }
        if let Some(shadow) = shadow {
            paint.decoration = Some(
                self.list.push_decoration_view(
                    QuadDecorationView::default()
                        .with(|decoration| decoration.shadows = std::slice::from_ref(&shadow)),
                ),
            );
        }
        self.list.push_quad(bounds, color, border, 1.0, paint);
    }

    fn fill(&mut self, bounds: LogicalRect, color: Color) {
        self.quad(
            rect(bounds),
            color,
            Default::default(),
            QuadPaint::default(),
            None,
        );
    }

    fn fill_framed(&mut self, bounds: LogicalRect, color: Color, border: Color) {
        self.quad(
            rect(bounds),
            color,
            BorderWidths::all(1.0),
            QuadPaint::default().with(|paint| {
                paint.border_color = border;
                paint.corners = Corners::all(4.0);
                paint.decoration = None;
            }),
            None,
        );
    }

    fn fill_preview(&mut self, bounds: LogicalRect) {
        self.quad(
            rect(bounds),
            self.theme().preview,
            BorderWidths::all(1.5),
            QuadPaint::default().with(|paint| {
                paint.border_color = self.theme().preview_border;
                paint.corners = Corners::all(4.0);
                paint.decoration = None;
            }),
            None,
        );
    }

    fn paint_drop_target(&mut self, overlay: &SolvedOverlay) {
        use dockspace::SurfaceHitOwner;
        let clip = self.layout.and_then(|layout| match overlay.target_owner? {
            SurfaceHitOwner::Main => Some(layout.main_bounds),
            SurfaceHitOwner::DockedEdge(root) | SurfaceHitOwner::IslandEdge(root) => layout
                .edge_docks
                .iter()
                .find(|edge| edge.root == root)
                .map(|edge| edge.bounds),
            SurfaceHitOwner::Floating(id) => layout
                .contained
                .iter()
                .find(|frame| frame.id == id)
                .map(|frame| frame.clip_bounds),
        });
        if let Some(clip) = clip {
            self.list
                .push(DrawCmd::PushClip(ClipShape::rect(rect(clip))));
        }
        #[cfg(feature = "backend-cpu")]
        if let Some(chrome) = &mut self.chrome {
            chrome.clip = clip.map(rect);
        }
        for preview in [overlay.drop_preview, overlay.floating_preview]
            .into_iter()
            .flatten()
        {
            self.fill_preview(preview);
        }
        if let Some(TabGapIndicator {
            tabs_node, index, ..
        }) = overlay.tab_gap
            && let Some(strip) = self.strips.get(&tabs_node)
            && let Some(marker) = strip.gap_bounds(index, 2., 2.)
        {
            self.fill(marker, self.theme().preview_border);
        }
        if let Some(dwell) = overlay.hovered_tab_dwell
            && let Some(strip) = self.strips.get(&dwell.tabs_node)
            && let Some(tab) = strip.tabs.iter().find(|tab| tab.key == dwell.tab)
        {
            let bounds = tab.full_bounds;
            let width = bounds.width() * f64::from(dwell.progress);
            let height = 2.0_f64.min(bounds.height());
            let x = match strip.direction {
                LayoutDirection::Ltr => bounds.x(),
                LayoutDirection::Rtl => bounds.max().x() - width,
            };
            if let Ok(progress) = LogicalRect::new(x, bounds.max().y() - height, width, height)
                && let Some(visible) = progress.intersect(tab.visible_bounds)
            {
                self.fill(visible, self.theme().preview_border);
            }
        }
        if clip.is_some() {
            self.list.push(DrawCmd::PopClip);
        }
        #[cfg(feature = "backend-cpu")]
        if let Some(chrome) = &mut self.chrome {
            chrome.clip = None;
        }
    }

    fn paint_drop_guide_button(
        &mut self,
        zone: DropZone,
        draw_bounds: LogicalRect,
        active: bool,
        eligible: bool,
    ) {
        let button = rect(draw_bounds);
        let base_fill = if active {
            self.theme().guide_active_fill
        } else {
            self.theme().guide_fill
        };
        let base_border = if active {
            self.theme().guide_active_border
        } else {
            self.theme().guide_border
        };
        let base_cue = if active {
            self.theme().guide_active_cue
        } else {
            self.theme().guide_cue
        };
        let fill = if eligible {
            base_fill
        } else {
            scale_alpha(base_fill, GUIDE_DISABLED_FILL_OPACITY)
        };
        // Keep active border legible even when hovering a rejected target.
        let border_color = if eligible || active {
            base_border
        } else {
            scale_alpha(base_border, GUIDE_DISABLED_CUE_OPACITY)
        };
        let cue_color = if eligible {
            base_cue
        } else {
            scale_alpha(base_cue, GUIDE_DISABLED_CUE_OPACITY)
        };

        let face = shrink_rect(button, 1.5_f32.min(button.width.min(button.height) * 0.25));
        self.quad(
            face,
            fill,
            BorderWidths::all(if active { 1.75 } else { 1.0 }),
            QuadPaint::default().with(|paint| {
                paint.border_color = border_color;
                paint.corners = Corners::all(6.0);
                paint.decoration = None;
            }),
            Some(BoxShadow {
                offset: [0.0, 1.0],
                blur: 4.0,
                spread: 0.0,
                color: self.theme().guide_shadow,
                inset: false,
            }),
        );

        let (cue_rect, emphasis_rect) = describe_guide_cue(zone, button);
        self.quad(
            cue_rect,
            Color::TRANSPARENT,
            BorderWidths::all(1.0),
            QuadPaint::default().with(|paint| {
                paint.border_color = cue_color;
                paint.corners = Corners::all(2.0);
                paint.decoration = None;
            }),
            None,
        );
        self.quad(
            emphasis_rect,
            cue_color,
            BorderWidths::default(),
            QuadPaint::default().with(|paint| {
                paint.border_color = Color::TRANSPARENT;
                paint.corners = Corners::all(1.0);
                paint.decoration = None;
            }),
            None,
        );
    }

    fn theme(&self) -> DockPalette {
        self.palette
    }

    fn tab_control_fill(
        &self,
        key: Option<(NodeId, TabStripHit)>,
        active: bool,
    ) -> (Color, bool, bool) {
        let palette = self.theme();
        let focused = self.titles.focus == key;
        let hovered = self.titles.hover == key;
        let fill = if hovered && self.titles.pressed == key {
            palette.pressed
        } else if hovered {
            palette.hover
        } else if active {
            palette.selected
        } else {
            palette.chrome
        };
        (fill, focused, focused || active || hovered)
    }

    fn tab_control(&mut self, node: NodeId, hit: TabStripHit, bounds: LogicalRect, active: bool) {
        let (fill, focused, paint_fill) = self.tab_control_fill(Some((node, hit)), active);
        if focused {
            self.fill_framed(bounds, fill, self.theme().focus);
        } else if paint_fill {
            self.fill(bounds, fill);
        }
    }

    fn label_with_ink(
        &mut self,
        member: &TabMemberInfo,
        bounds: LogicalRect,
        clip: LogicalRect,
        ink: Color,
        menu_row: bool,
    ) {
        let ink = sanitize_color(ink);
        let mut style = self.titles.metrics.tab_style(&self.titles.tab_style);
        if menu_row
            || member
                .item
                .is_some_and(|item| self.titles.visuals.tabs.contains_key(&item))
        {
            // Keep mixed-script titles aligned to the icon regardless of paragraph direction.
            style.alignment = match self.titles.metrics.direction {
                LayoutDirection::Ltr => fret_core::text::Alignment::Left,
                LayoutDirection::Rtl => fret_core::text::Alignment::Right,
            };
            style.wrap = false;
            style.text_overflow = fret_core::text::TextOverflow::Ellipsis;
        }
        let mut measurer =
            TabLabelMeasurer::new(self.text, &mut self.titles.nodes, style, self.scale);
        let bounds = rect(bounds);
        let glyphs = measurer.glyphs_with_width(member, Some(bounds.width));
        let origin = [
            bounds.x,
            bounds.y + (bounds.height - style.font_size * (16. / 13.)).max(0.0) * 0.5,
        ];
        #[cfg(feature = "backend-cpu")]
        if let Some(chrome) = &mut self.chrome {
            chrome.label(rect(clip), origin, ink, glyphs);
        }
        self.list
            .push(DrawCmd::PushClip(ClipShape::rect(rect(clip))));
        self.list
            .push_glyph_run_at(glyphs, ink, (origin[0], origin[1]));
        self.list.push(DrawCmd::PopClip);
    }

    fn tab_label(
        &mut self,
        member: &TabMemberInfo,
        slots: &SolvedContentSlots,
        clip: LogicalRect,
        ink: Color,
        fill: Color,
        menu_row: bool,
    ) {
        let clip = rect(clip);
        let square = |slot: dockspace::LogicalRect| {
            let size = slot.width().min(slot.height());
            Rect::new(
                (slot.center().x() - size * 0.5) as f32,
                (slot.center().y() - size * 0.5) as f32,
                size as f32,
                size as f32,
            )
        };
        if let Some(slot) = slots.leading.filter(|s| s.is_visible())
            && let Some(icon) = member
                .item
                .and_then(|item| self.titles.visuals.tabs.get(&item))
                .and_then(|v| v.icon())
                .cloned()
        {
            // The outer clip preserves SVG stroke outsets in both paint and CPU damage.
            self.list.push(DrawCmd::PushClip(ClipShape::rect(clip)));
            self.icon(&icon, square(slot.layout_bounds), ink, clip);
            self.list.push(DrawCmd::PopClip);
        }
        if let Some(slot) = slots.status.filter(|s| s.is_visible()) {
            let dot = square(slot.layout_bounds);
            self.list.push(DrawCmd::PushClip(ClipShape::rect(clip)));
            #[cfg(feature = "backend-cpu")]
            if let Some(chrome) = &mut self.chrome {
                chrome.clip = Some(clip);
            }
            self.quad(
                dot,
                self.palette.dirty_indicator_for(fill),
                BorderWidths::default(),
                QuadPaint::default().with(|paint| paint.corners = Corners::all(dot.width * 0.5)),
                None,
            );
            #[cfg(feature = "backend-cpu")]
            if let Some(chrome) = &mut self.chrome {
                chrome.clip = None;
            }
            self.list.push(DrawCmd::PopClip);
        }
        if let Some(visible) = slots.text.visible_bounds {
            self.label_with_ink(member, slots.text.layout_bounds, visible, ink, menu_row);
        }
    }

    fn paint_tooltip(&mut self, surface: &fret_dockspace::SolvedSurface) {
        let Some((node, TabStripHit::Action(id))) = self.titles.hover else {
            return;
        };
        let Some(anchor) = surface.header_action_bounds(node, id) else {
            return;
        };
        let Some(fret_dockspace::SurfaceHit::TabStrip { tabs_node, hit, .. }) =
            surface.hit_test(anchor.center())
        else {
            return;
        };
        if self.titles.hover != Some((tabs_node, hit)) {
            return;
        }
        let visuals = self.titles.visuals.clone();
        let Some(label) = visuals
            .action(node, id)
            .and_then(|v| v.tooltip())
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let key = self.titles.nodes.tooltip_node();
        let mut style = self.titles.metrics.style();
        style.wrap = false;
        style.text_overflow = fret_core::text::TextOverflow::Ellipsis;
        let rtl = surface.layout().direction == LayoutDirection::Rtl;
        style.alignment = if rtl {
            fret_core::text::Alignment::Right
        } else {
            fret_core::text::Alignment::Left
        };
        let (width, height) = self.text.measure_intrinsic(
            key,
            label,
            style,
            fret_core::layout::AvailableSpace::MaxContent,
            self.scale,
        );
        let work = rect(surface.layout().bounds);
        let anchor = rect(anchor);
        let w = (width.ceil() + 20.).min(work.width);
        let h = (height.ceil() + 12.).min(work.height);
        if w <= 20. || h <= 12. {
            return;
        }
        let trailing = surface
            .strip(node)
            .is_some_and(|strip| strip.trailing_actions.iter().any(|action| action.id == id));
        let x = if trailing != rtl {
            anchor.x + anchor.width - w
        } else {
            anchor.x
        };
        let below = anchor.y + anchor.height + 5.;
        let y = if below + h <= work.y + work.height {
            below
        } else {
            anchor.y - h - 5.
        };
        let bounds = Rect::new(
            work.x + (x - work.x).clamp(0., work.width - w),
            work.y + (y - work.y).clamp(0., work.height - h),
            w,
            h,
        );
        self.quad(
            bounds,
            self.palette.tooltip_fill.unwrap_or(self.palette.selected),
            BorderWidths::all(1.),
            QuadPaint::default().with(|paint| {
                paint.border_color = self.palette.guide_border;
                paint.corners = Corners::all(5.);
                paint.decoration = None;
            }),
            Some(BoxShadow {
                offset: [0., 2.],
                blur: 5.,
                spread: 0.,
                color: self.palette.guide_shadow,
                inset: false,
            }),
        );
        let ink = sanitize_color(self.palette.ink);
        let origin = [bounds.x + 10., bounds.y + 6.];
        let glyphs = self
            .text
            .shape_glyph_runs(key, label, style, Some(w - 20.), self.scale);
        let clip = shrink_rect(bounds, 2.);
        #[cfg(feature = "backend-cpu")]
        if let Some(chrome) = &mut self.chrome {
            chrome.label(clip, origin, ink, glyphs);
        }
        self.list.push(DrawCmd::PushClip(ClipShape::rect(clip)));
        self.list
            .push_glyph_run_at(glyphs, ink, (origin[0], origin[1]));
        self.list.push(DrawCmd::PopClip);
    }

    fn header_control(&mut self, node: NodeId, action: &SolvedHeaderAction) {
        self.tab_control(node, TabStripHit::Action(action.id), action.bounds, false);
        let icon = self
            .titles
            .visuals
            .action(node, action.id)
            .and_then(|v| v.icon())
            .unwrap_or_else(|| action_icon(action.id))
            .clone();
        self.centered_icon(
            action.bounds,
            &icon,
            self.palette.ink,
            16. * self.titles.metrics.factor(),
        );
    }

    fn control(&mut self, bounds: LogicalRect, icon: &fret_render::Icon) {
        self.control_with_ink(bounds, icon, self.theme().ink);
    }

    fn control_with_ink(&mut self, bounds: LogicalRect, icon: &fret_render::Icon, ink: Color) {
        self.centered_icon(bounds, icon, ink, 12.0 * self.titles.metrics.factor());
    }

    fn centered_icon(
        &mut self,
        bounds: LogicalRect,
        icon: &fret_render::Icon,
        ink: Color,
        extent: f32,
    ) {
        let bounds = rect(bounds);
        let slot = bounds;
        let size = bounds.width.min(bounds.height).min(extent);
        let bounds = Rect::new(
            bounds.x + (bounds.width - size) * 0.5,
            bounds.y + (bounds.height - size) * 0.5,
            size,
            size,
        );
        self.list.push(DrawCmd::PushClip(ClipShape::rect(slot)));
        self.icon(icon, bounds, ink, slot);
        self.list.push(DrawCmd::PopClip);
    }

    fn icon(&mut self, icon: &fret_render::Icon, bounds: Rect, ink: Color, clip: Rect) {
        let ink = sanitize_color(ink);
        if icon.paint_bounds(bounds, None).intersection(clip).is_some() {
            #[cfg(feature = "backend-cpu")]
            if let Some(chrome) = &mut self.chrome {
                chrome.icon(icon, bounds, ink, clip);
            }
            self.list.push_icon(icon, bounds, ink);
        }
    }

    fn paint_active_tab_indicator(&mut self, bounds: LogicalRect, inset: f64) {
        let height = self.theme().active_tab_indicator_height;
        let color = sanitize_color(self.theme().resolved_active_tab_indicator());
        if !height.is_finite()
            || height <= 0.0
            || color.a <= 0.0
            || bounds.width() <= 0.0
            || bounds.height() <= 0.0
        {
            return;
        }
        let height = f64::from(height).min(bounds.height() - inset);
        let y = match self.theme().active_tab_indicator_placement {
            DockTabIndicatorPlacement::Top => bounds.y() + inset,
            DockTabIndicatorPlacement::Bottom => bounds.max().y() - height,
        };
        if let Ok(indicator) = LogicalRect::new(bounds.x(), y, bounds.width(), height) {
            self.fill(indicator, color);
        }
    }
}

impl<F> DockPainter for Painter<'_, F>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache) -> Result<(), HostError>,
{
    type Error = HostError;

    fn paint_edge_dock(
        &mut self,
        _surface: SurfaceId,
        dock: &SolvedEdgeDock,
    ) -> Result<(), HostError> {
        let bounds = if dock.open {
            dock.bounds
        } else {
            dock.collapsed_strip_bounds.unwrap_or(dock.bounds)
        };
        if dock.open && dock.mode == dockspace::EdgeDockMode::Island {
            let card = Card::new(rect(bounds), self.palette);
            let backdrop = self
                .palette
                .resolved_canvas_backdrop()
                .unwrap_or(self.palette.chrome);
            self.quad(
                card.bounds,
                Color::from_linear(backdrop.r, backdrop.g, backdrop.b, 1.),
                Default::default(),
                QuadPaint::default().with(|paint| paint.corners = card.corners),
                None,
            );
        } else if !dock.open || !self.cards() && self.palette.canvas_backdrop.is_none() {
            self.fill(bounds, self.theme().chrome);
        }
        Ok(())
    }

    fn paint_edge_strip(
        &mut self,
        dock: &SolvedEdgeDock,
        strip: &fret_dockspace::SolvedEdgeStrip,
    ) -> Result<(), HostError> {
        use dockspace::{DockSide, EdgeDockMode};
        static UP: LazyLock<fret_render::Icon> = LazyLock::new(|| line_icon("M5 15L12 8L19 15"));
        let expand = match strip.physical_side {
            DockSide::Top => &MENU,
            DockSide::Bottom => &UP,
            DockSide::Left => &RIGHT,
            DockSide::Right => &LEFT,
        };
        if dock.can_expand() {
            self.control(strip.content_bounds, expand);
        }
        if let Some(button) = strip.mode_bounds {
            let icon = match dock.mode {
                EdgeDockMode::Docked => HeaderActionId::DockBack,
                EdgeDockMode::Island => HeaderActionId::Float,
            };
            self.fill_framed(button, self.palette.selected, self.palette.guide_border);
            self.centered_icon(
                button,
                action_icon(icon),
                self.palette.resolved_active_tab_ink(),
                16. * self.titles.metrics.factor(),
            );
        }
        Ok(())
    }

    fn paint_floating_header(
        &mut self,
        frame: &SolvedFloating,
        title: &fret_dockspace::surface::FloatingHeader,
    ) -> Result<(), HostError> {
        let Some(clip) = frame.visible_title_bounds() else {
            return Ok(());
        };
        let fill = if frame.is_frontmost {
            self.palette.selected
        } else {
            self.palette.chrome
        };
        self.tab_label(
            title.member(),
            title.slots(),
            clip,
            self.palette.ink,
            fill,
            false,
        );
        let header = title.header();
        self.list
            .push(DrawCmd::PushClip(ClipShape::rect(rect(clip))));
        for action in header
            .leading_actions
            .iter()
            .chain(&header.trailing_actions)
        {
            self.header_control(title.node(), action);
        }
        self.list.push(DrawCmd::PopClip);
        Ok(())
    }

    fn paint_floating_frame(
        &mut self,
        _surface: SurfaceId,
        floating: &SolvedFloating,
    ) -> Result<(), HostError> {
        self.fill_framed(
            floating.outer_bounds,
            self.theme().chrome,
            if floating.is_frontmost {
                self.theme().guide_active_border
            } else {
                self.theme().guide_border
            },
        );
        self.fill(
            floating.title_bounds,
            if floating.is_frontmost {
                self.theme().selected
            } else {
                self.theme().chrome
            },
        );
        Ok(())
    }

    fn paint_tabs_chrome(
        &mut self,
        _surface: SurfaceId,
        tabs: &SolvedTabs,
        strip: Option<&SolvedTabStrip>,
    ) -> Result<(), HostError> {
        let palette = self.theme();
        let active_tab_ink = palette.resolved_active_tab_ink();
        let inactive_tab_ink = palette.resolved_inactive_tab_ink();
        let card = self
            .cards()
            .then(|| self.card(rect(tabs.bounds), tabs.selected.and_then(|key| key.item())));
        if let Some(card) = card {
            self.paint_card(card);
            if let Some(item) = tabs.selected.and_then(|key| key.item()) {
                self.titles.card_bounds.insert(item, tabs.bounds);
            }
        } else {
            self.fill(tabs.bounds, palette.chrome);
        }
        let Some(strip) = strip else {
            return Ok(());
        };
        if let Some(card) = card {
            self.list.push(DrawCmd::PushClip(card.clip()));
        }
        self.fill(strip.header_bounds, palette.chrome);
        for tab in &strip.tabs {
            let (fill, focused, paint_fill) = self.tab_control_fill(
                Some((tabs.node, TabStripHit::TabBody(tab.key))),
                tab.selected,
            );
            if paint_fill {
                self.fill(tab.visible_bounds, fill);
            }
            if tab.selected {
                self.paint_active_tab_indicator(
                    tab.visible_bounds,
                    card.map_or(0., |c| f64::from(c.border.0[2])),
                );
            }
            if focused {
                self.fill_framed(tab.visible_bounds, Color::TRANSPARENT, palette.focus);
            }
            let tab_ink = if tab.selected {
                active_tab_ink
            } else {
                inactive_tab_ink
            };
            if let Some(member) = tabs.members.get(tab.ordinal) {
                self.tab_label(member, &tab.slots, tab.visible_bounds, tab_ink, fill, false);
            }
            if let Some(close) = tab.close_bounds() {
                self.tab_control(tabs.node, TabStripHit::TabClose(tab.key), close, false);
                self.control_with_ink(close, &CLOSE, tab_ink);
            }
        }
        let (backward, forward) = match strip.direction {
            LayoutDirection::Ltr => (&*LEFT, &*RIGHT),
            LayoutDirection::Rtl => (&*RIGHT, &*LEFT),
        };
        for (bounds, hit, icon) in [
            (strip.scroll_backward, TabStripHit::ScrollBackward, backward),
            (strip.scroll_forward, TabStripHit::ScrollForward, forward),
        ] {
            if let Some(bounds) = bounds {
                self.tab_control(tabs.node, hit, bounds, false);
                self.control(bounds, icon);
            }
        }
        if let Some(bounds) = strip.overflow_menu {
            self.tab_control(
                tabs.node,
                TabStripHit::OverflowMenu,
                bounds,
                self.titles.popup == Some(tabs.node),
            );
            self.control(bounds, &MENU);
        }
        for action in strip.leading_actions.iter().chain(&strip.trailing_actions) {
            self.header_control(tabs.node, action);
        }
        if card.is_some() {
            self.list.push(DrawCmd::PopClip);
        }
        Ok(())
    }

    fn paint_splitter(
        &mut self,
        _surface: SurfaceId,
        splitter: &SolvedSplitter,
    ) -> Result<(), HostError> {
        let dragging = self.titles.splitter_dragging == Some(splitter.id);
        let highlight = if !splitter.operable {
            None
        } else if dragging {
            Some(self.palette.splitter_highlight(true))
        } else if self.titles.splitter_focus == Some(splitter.id) {
            Some(self.palette.focus)
        } else if self.titles.splitter_hover == Some(splitter.id) {
            Some(self.palette.splitter_highlight(false))
        } else {
            None
        };
        if self.cards() || self.palette.canvas_backdrop.is_some() {
            // The hit target can overlap both cards. Only the draw band lies in the gap.
            if let Some(color) = highlight {
                self.fill(splitter.draw_bounds, color);
            } else if self.palette.splitter.is_some() || self.palette.canvas_backdrop.is_none() {
                self.fill(splitter.draw_bounds, self.palette.resolved_splitter());
            }
        } else if let Some(color) = highlight {
            let hit = rect(splitter.hit_bounds);
            let mut band = hit;
            match splitter.axis {
                dockspace::Axis::Horizontal => {
                    band.width = hit.width.min(3.);
                    band.x += (hit.width - band.width) * 0.5;
                }
                dockspace::Axis::Vertical => {
                    band.height = hit.height.min(3.);
                    band.y += (hit.height - band.height) * 0.5;
                }
            }
            self.fill(splitter.hit_bounds, self.theme().chrome);
            self.quad(band, color, Default::default(), QuadPaint::default(), None);
        } else {
            self.fill(splitter.draw_bounds, self.theme().resolved_splitter());
        }
        Ok(())
    }

    fn paint_pane(&mut self, placement: PanePlacement) -> Result<(), HostError> {
        if !self.cards() {
            return self.paint_content(placement);
        }
        let card = if let Some(&bounds) = self.titles.card_bounds.get(&placement.item) {
            self.card(rect(bounds), Some(placement.item))
        } else {
            let card = self.card(placement.layout_bounds, Some(placement.item));
            self.paint_card(card);
            card
        };
        self.list.push(DrawCmd::PushClip(card.clip()));
        let result = self.paint_content(placement);
        self.list.push(DrawCmd::PopClip);
        result
    }

    fn paint_overlay(
        &mut self,
        _surface: SurfaceId,
        overlay: &SolvedOverlay,
    ) -> Result<(), HostError> {
        if overlay.drop_allowed {
            self.paint_drop_target(overlay);
        }
        for cluster in &overlay.guide_clusters {
            for button in &cluster.buttons {
                self.paint_drop_guide_button(
                    button.zone,
                    button.bounds,
                    button.active && overlay.drop_allowed,
                    button.enabled,
                );
            }
        }
        Ok(())
    }

    fn paint_popup(
        &mut self,
        _surface: SurfaceId,
        popup: &SolvedOpenPopup,
    ) -> Result<(), HostError> {
        let palette = self.theme();
        self.fill_framed(popup.menu.bounds, palette.chrome, palette.guide_border);
        for row in &popup.menu.rows {
            if let Some(clip) = row.visible_bounds {
                let highlight = self
                    .titles
                    .highlight
                    .map_or(row.selected, |key| key == row.key);
                if highlight {
                    self.fill(clip, palette.selected);
                }
                if let Some(member) = popup.members.get(row.member_ordinal) {
                    let fill = if highlight {
                        palette.selected
                    } else {
                        palette.chrome
                    };
                    self.tab_label(member, &row.slots, clip, palette.ink, fill, true);
                    if let Some(close) = row.close_bounds() {
                        let target = self.titles.popup_id.map(|id| (id, row.key));
                        if target.is_some() && self.titles.popup_hover == target {
                            let fill = if self.titles.popup_pressed == target {
                                palette.pressed
                            } else {
                                palette.hover
                            };
                            self.fill(close, fill);
                        }
                        self.control(close, &CLOSE);
                    }
                }
            }
        }
        Ok(())
    }
}

impl<F> Painter<'_, F>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache) -> Result<(), HostError>,
{
    pub(super) fn paint_content(&mut self, placement: PanePlacement) -> Result<(), HostError> {
        #[cfg(feature = "backend-cpu")]
        if let Some(chrome) = &mut self.chrome {
            chrome.advance_pane();
        }
        (self.pane)(placement, self.list, self.text)
    }
}

fn line_icon(path: &'static str) -> fret_render::Icon {
    fret_render::Icon::new([fret_render::IconPath::new(
        path,
        fret_render::IconStyle::Stroke { width: 2.0 },
    )])
}

/// Native CPU, GPU and offscreen rendering share the same clips and paint order.
pub(super) fn paint_window<F>(
    surface: &super::super::docking::SolvedWindow,
    painter: &mut Painter<'_, F>,
) -> Result<(), HostError>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache) -> Result<(), HostError>,
{
    if let Some(top) = surface.bars[0] {
        painter.paint_content(top)?;
    }
    let work = rect(surface.layout().bounds);
    if surface.has_work_area() {
        let clip = surface.bars.iter().any(Option::is_some);
        if clip {
            painter
                .list
                .push(DrawCmd::PushClip(ClipShape::host_rect(work)));
        }
        painter.titles.card_bounds.clear();
        if let Some(color) = painter.palette.resolved_canvas_backdrop() {
            painter.fill(surface.layout().bounds, color);
        }
        let result = fret_dockspace::paint_surface(surface, painter);
        if result.is_ok() && painter.titles.tooltip_visible {
            painter.paint_tooltip(surface);
        }
        if clip {
            painter.list.push(DrawCmd::PopClip);
        }
        result?;
    }
    if let Some(bottom) = surface.bars[1] {
        painter.paint_content(bottom)?;
    }
    Ok(())
}

pub(super) fn compose_surface(
    list: &mut DrawList,
    mapping: SurfaceMapping,
    paint: impl FnOnce(&mut DrawList) -> Result<(), HostError>,
) -> Result<(), HostError> {
    let Some(clip) = mapping.letterbox_clip() else {
        return paint(list);
    };
    let origin = mapping.physical_content_rect();
    let scale = mapping.scale();
    list.push_transform([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [origin.x / scale, origin.y / scale, 0.0, 1.0],
    ]);
    list.push(DrawCmd::PushClip(ClipShape::host_rect(clip)));
    let result = paint(list);
    list.push(DrawCmd::PopClip);
    list.push(DrawCmd::PopTransform);
    result
}

pub(super) fn compose_pane(
    destination: &mut DrawList,
    source: &DrawList,
    pane: PanePlacement,
    place_slot: impl FnMut(u32) -> u32,
) -> Result<(), HostError> {
    destination.push(DrawCmd::PushClip(ClipShape::host_rect(pane.clip)));
    let transform = Affine2d::translation([pane.layout_bounds.x, pane.layout_bounds.y]).matrix();
    let result =
        destination.append_remapped(source, Some((transform, SnapMode::Pixel)), place_slot);
    destination.push(DrawCmd::PopClip);
    result.map_err(|_| HostError::InvalidDockDrawList)
}

#[test]
fn dock_overflow_renders_decorations_and_close_on_both_edges() {
    use super::super::DockTabDecoration;
    use dockspace::{DockLayout, DockNode, DockPolicy, Dockspace, ItemId};
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_dockspace::{DockChromeState, StaticMetrics};
    let item = ItemId::const_new::<1>();
    let surface = SurfaceId::const_new::<1>();
    let dock = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs((1..=5).map(|i| ItemId::try_new(i).unwrap()))),
        DockPolicy::default(),
    )
    .unwrap();
    let mut titles = DockTitles::default();
    for (index, label) in ["Scene", "Materials", "Inspector", "History", "Timeline"]
        .into_iter()
        .enumerate()
    {
        titles
            .nodes
            .set_title(ItemId::try_new(index as u64 + 1).unwrap(), label);
    }
    std::sync::Arc::make_mut(&mut titles.visuals).tabs.insert(
        item,
        DockTabDecoration::default()
            .with_icon(Some(line_icon("M4 4H20V20H4Z")))
            .with_dirty(true),
    );
    titles.nodes.set_tab_slots(item, 16., 6.);
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    let node = dock.item_location(item).unwrap().node;
    for (direction, mut palette, scale, suffix) in [
        (LayoutDirection::Ltr, DockPalette::dark(), 1., "dark"),
        (LayoutDirection::Rtl, DockPalette::light(), 2., "rtl"),
        (
            LayoutDirection::Ltr,
            DockPalette::studio_high_contrast(),
            1.,
            "contrast",
        ),
    ] {
        titles.metrics.direction = direction;
        palette.dirty_indicator = Some(Color::from_srgb8(255, 0, 127, 255));
        let mut chrome = DockChromeState::new();
        let bounds = LogicalRect::new(0., 0., 260., 232.).unwrap();
        chrome.open_popup(node, bounds);
        let frame = chrome
            .solve(
                &dock,
                surface,
                bounds,
                direction,
                &StaticMetrics::default(),
                &mut TabLabelMeasurer::new(
                    &mut text,
                    &mut titles.nodes,
                    titles.metrics.style(),
                    scale,
                ),
            )
            .unwrap();
        let popup = frame.popup().unwrap();
        let row = &popup.menu.rows[0];
        titles.popup_id = frame.popup_id();
        let target = (frame.popup_id().unwrap(), row.key);
        titles.update_popup_close(Some(target), Some(direction == LayoutDirection::Rtl));
        let mut list = DrawList::new();
        Painter {
            list: &mut list,
            text: &mut text,
            titles: &mut titles,
            strips: frame.strips(),
            layout: None,
            scale,
            palette,
            pane: |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| Ok(()),
            #[cfg(feature = "backend-cpu")]
            chrome: None,
        }
        .paint_popup(surface, popup)
        .unwrap();
        let width = (260. * scale) as u32;
        let height = (232. * scale) as u32;
        let mut pixels = vec![0; (width * height * 4) as usize];
        CpuUiRenderer::new()
            .render(
                &list,
                CpuTarget {
                    pixels: &mut pixels,
                    width,
                    height,
                    stride: width as usize * 4,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor: scale,
                },
                fret_render::DamageRegion::FULL,
                &text,
            )
            .unwrap();
        let px = |v: f64| (v * f64::from(scale)) as usize;
        let pixel = |x: usize, y: usize| &pixels[(y * width as usize + x) * 4..][..4];
        let close = row.close_bounds().unwrap();
        let edge = pixel(px(close.x() + 1.), px(close.y() + 1.));
        assert_ne!(edge, pixel(px(row.bounds.x() + 1.), px(close.y() + 1.)));
        let plain = popup.menu.rows[1].slots.text.layout_bounds;
        let start = match direction {
            LayoutDirection::Ltr => plain.x(),
            LayoutDirection::Rtl => plain.x() + plain.width() - 20.,
        };
        let y = px(plain.center().y());
        let background = pixel(px(plain.center().x()), y);
        assert!((px(start)..px(start + 20.)).any(|x| pixel(x, y) != background));
        let dot = row.slots.status.unwrap().layout_bounds.center();
        assert_eq!(pixel(px(dot.x()), px(dot.y())), [255, 0, 127, 255]);
        for slot in [
            row.slots.leading.unwrap().layout_bounds,
            row.close_bounds().unwrap(),
        ] {
            let y = px(slot.center().y());
            let bg = pixel(px(row.bounds.x() + 1.), y);
            assert!((px(slot.x())..px(slot.x() + slot.width())).any(|x| pixel(x, y) != bg));
        }
        if let Some(dir) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") {
            let path = std::path::PathBuf::from(dir).join(format!("dock-overflow-{suffix}.png"));
            let mut png = png::Encoder::new(std::fs::File::create(path).unwrap(), width, height);
            png.set_color(png::ColorType::Rgba);
            png.write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
        }
    }
}

#[test]
fn dock_narrow_tab_decorations_stay_clear_of_close_slots() {
    use super::super::DockTabDecoration;
    use dockspace::{DockLayout, DockNode, DockPolicy, Dockspace, ItemId};
    use fret_dockspace::{DockChromeState, StaticMetrics};
    let item = ItemId::const_new::<1>();
    let surface = SurfaceId::const_new::<1>();
    let dock = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([item])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut titles = DockTitles::default();
    std::sync::Arc::make_mut(&mut titles.visuals).tabs.insert(
        item,
        DockTabDecoration::default()
            .with_icon(Some(line_icon("M3 3H21")))
            .with_dirty(true),
    );
    let mut text = TextLayoutCache::new();
    let mut palette = DockPalette::dark();
    let dot = Color::from_srgb8(255, 0, 255, 255);
    palette.dirty_indicator = Some(dot);
    titles.nodes.set_tab_slots(item, 16., 6.);
    for direction in [LayoutDirection::Ltr, LayoutDirection::Rtl] {
        for width in [32., 48., 64.] {
            let mut chrome = DockChromeState::new();
            chrome.strip_config.min_tab_width = width;
            chrome.strip_config.max_tab_width = width;
            let frame = chrome
                .solve(
                    &dock,
                    surface,
                    LogicalRect::new(0., 0., width, 80.).unwrap(),
                    direction,
                    &StaticMetrics::default(),
                    &mut TabLabelMeasurer::new(
                        &mut text,
                        &mut titles.nodes,
                        titles.metrics.style(),
                        1.,
                    ),
                )
                .unwrap();
            let tabs = frame.layout().all_tabs().next().unwrap();
            let strip = frame.strip(tabs.node).unwrap();
            let tab = &strip.tabs[0];
            assert_eq!(tab.full_bounds.width(), width);
            let close = rect(tab.close_bounds().unwrap());
            let mut list = DrawList::new();
            Painter {
                list: &mut list,
                text: &mut text,
                titles: &mut titles,
                strips: frame.strips(),
                layout: None,
                scale: 1.,
                palette,
                pane: |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| Ok(()),
                #[cfg(feature = "backend-cpu")]
                chrome: None,
            }
            .paint_tabs_chrome(surface, tabs, Some(strip))
            .unwrap();
            let dots: Vec<_> = list
                .commands()
                .iter()
                .filter_map(|cmd| match cmd {
                    DrawCmd::SdfQuad { bounds, fill, .. } if *fill == dot => Some(bounds),
                    _ => None,
                })
                .collect();
            assert_eq!(dots.len(), usize::from(width >= 48.));
            for bounds in dots {
                assert!(bounds.intersection(close).is_none());
            }
        }
    }
}

#[test]
fn scroll_buttons_paint_and_scroll_logically_in_ltr_and_rtl() {
    use dockspace::{DockLayout, DockNode, DockPolicy, Dockspace, ItemId};
    use fret_core::{PointerButton, PointerId};
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_dockspace::{
        DockChromeState, DockInputController, DockPointerButton, PointerClearance, StaticMetrics,
        SurfaceHit,
    };
    use fret_render::DamageRegion;

    const SIZE: [u32; 2] = [280, 80];
    let surface = SurfaceId::const_new::<1>();
    let metrics = StaticMetrics::default();
    for (direction, suffix) in [(LayoutDirection::Ltr, "ltr"), (LayoutDirection::Rtl, "rtl")] {
        let ids = (1..=8).map(|id| ItemId::try_new(id).unwrap());
        let mut dock = Dockspace::from_layout(
            DockLayout::single(DockNode::tabs(ids)),
            DockPolicy::default(),
        )
        .unwrap();
        let mut chrome = DockChromeState::new();
        chrome.strip_config.min_tab_width = 82.;
        chrome.strip_config.max_tab_width = 82.;
        let mut text = TextLayoutCache::new();
        let mut titles = DockTitles::default();
        let solve = |dock: &mut Dockspace,
                     chrome: &mut DockChromeState,
                     text: &mut TextLayoutCache,
                     titles: &mut DockTitles| {
            let mut measurer =
                TabLabelMeasurer::new(text, &mut titles.nodes, titles.metrics.style(), 1.);
            chrome
                .solve_frame(
                    dock,
                    surface,
                    LogicalRect::new(0., 0., SIZE[0].into(), SIZE[1].into()).unwrap(),
                    direction,
                    &metrics,
                    &mut measurer,
                )
                .unwrap()
        };
        let frame = solve(&mut dock, &mut chrome, &mut text, &mut titles);
        let tabs = frame.layout().all_tabs().next().unwrap();
        let strip = frame.strip(tabs.node).unwrap();
        let backward = strip.scroll_backward.unwrap();
        let forward = strip.scroll_forward.unwrap();
        let palette = DockPalette {
            ink: Color::WHITE,
            hover: Color::from_srgb8(40, 60, 80, 255),
            pressed: Color::from_srgb8(10, 30, 50, 255),
            focus: Color::from_srgb8(0, 255, 0, 255),
            ..DockPalette::dark()
        };
        titles.focus = Some((tabs.node, TabStripHit::ScrollBackward));
        titles.hover = Some((tabs.node, TabStripHit::ScrollForward));
        for (pressed, fill) in [(false, [40, 60, 80, 255]), (true, [10, 30, 50, 255])] {
            titles.pressed = pressed.then_some((tabs.node, TabStripHit::ScrollForward));
            let mut list = DrawList::new();
            Painter {
                list: &mut list,
                text: &mut text,
                titles: &mut titles,
                strips: frame.strips(),
                layout: None,
                scale: 1.,
                palette,
                pane: |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| Ok(()),
                #[cfg(feature = "backend-cpu")]
                chrome: None,
            }
            .paint_tabs_chrome(surface, tabs, Some(strip))
            .unwrap();
            let mut pixels = vec![0; (SIZE[0] * SIZE[1] * 4) as usize];
            CpuUiRenderer::new()
                .render(
                    &list,
                    CpuTarget {
                        pixels: &mut pixels,
                        width: SIZE[0],
                        height: SIZE[1],
                        stride: SIZE[0] as usize * 4,
                        format: CpuPixelFormat::Rgba8Srgb,
                        scale_factor: 1.,
                    },
                    DamageRegion::FULL,
                    &text,
                )
                .unwrap();
            let pixel = |x: f64, y: f64| -> [u8; 4] {
                let start = (y as usize * SIZE[0] as usize + x as usize) * 4;
                pixels[start..start + 4].try_into().unwrap()
            };
            assert_eq!(pixel(forward.center().x(), forward.y() + 2.), fill);
            assert_eq!(pixel(backward.center().x(), backward.y()), [0, 255, 0, 255]);
            for (bounds, points_left) in [
                (backward, direction == LayoutDirection::Ltr),
                (forward, direction == LayoutDirection::Rtl),
            ] {
                let center = bounds.center();
                let left = pixel(center.x() - 2., center.y())[0];
                let right = pixel(center.x() + 1., center.y())[0];
                assert!(
                    left.abs_diff(right) > 45,
                    "{suffix} {bounds:?}: {left} {right}"
                );
                assert_eq!(left > right, points_left, "{suffix} {bounds:?}");
            }
            if pressed && let Some(dir) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") {
                let path = std::path::PathBuf::from(dir).join(format!("dock-scroll-{suffix}.png"));
                let mut png =
                    png::Encoder::new(std::fs::File::create(path).unwrap(), SIZE[0], SIZE[1]);
                png.set_color(png::ColorType::Rgba);
                png.write_header()
                    .unwrap()
                    .write_image_data(&pixels)
                    .unwrap();
            }
        }

        let mut input = DockInputController::new();
        let press = DockPointerButton {
            device: Default::default(),
            pointer: PointerId::Mouse,
            button: PointerButton::Primary,
        };
        let mut frame = frame;
        let mut advanced = 0.;
        for (hit, point) in [
            (TabStripHit::ScrollForward, forward.center()),
            (TabStripHit::ScrollBackward, backward.center()),
        ] {
            assert!(
                matches!(frame.hit_test(point), Some(SurfaceHit::TabStrip { hit: actual, .. }) if actual == hit)
            );
            let (_, outcome) = input
                .pointer_down(
                    &mut dock,
                    &mut chrome,
                    &frame,
                    point,
                    press,
                    PointerClearance::Unobstructed,
                    &metrics,
                )
                .unwrap();
            assert!(outcome.repaint);
            input
                .pointer_up(&mut dock, &mut chrome, &frame, point, press, &metrics)
                .unwrap();
            frame = solve(&mut dock, &mut chrome, &mut text, &mut titles);
            let tabs = frame.layout().all_tabs().next().unwrap();
            let offset = frame.strip(tabs.node).unwrap().scroll_offset;
            if hit == TabStripHit::ScrollForward {
                assert!(offset > advanced);
                advanced = offset;
            } else {
                assert!(offset < advanced);
                assert_eq!(offset, 0.);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn dock_focus_rings_stay_out_of_the_neighbor_and_tab_header() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{DamageRegion, font_resolver};

    const SIZE: [u32; 2] = [128, 64];
    let pane_bounds = Rect::new(8.0, 12.0, 24.0, 24.0);
    let pane = PanePlacement {
        surface: SurfaceId::const_new::<1>(),
        item: dockspace::ItemId::const_new::<1>(),
        layout_bounds: pane_bounds,
        clip: pane_bounds,
    };
    let mut list = DrawList::new();
    let header = Color::from_srgb8(36, 54, 95, 255);
    let neighbor = Color::from_srgb8(48, 85, 61, 255);
    for (bounds, fill) in [
        (Rect::new(8.0, 6.0, 24.0, 6.0), header),
        (Rect::new(32.0, 12.0, 24.0, 24.0), neighbor),
    ] {
        list.push_quad(bounds, fill, Default::default(), 1.0, Default::default());
    }
    let mut focus = DrawList::new();
    let control = Rect::new(4.0, 1.0, 19.0, 16.0);
    focus.push(DrawCmd::PushClip(ClipShape::rect(control)));
    let mut ring = fret_render::QuadDecoration::default();
    ring.ring_color = Color::WHITE;
    ring.ring_width = 3.0;
    ring.ring_offset = 1.0;
    let decoration = focus.push_decoration(&ring);
    focus.push_quad(
        control,
        Color::BLACK,
        Default::default(),
        1.0,
        QuadPaint::default().with(|paint| paint.decoration = Some(decoration)),
    );
    focus.push(DrawCmd::PopClip);
    compose_pane(&mut list, &focus, pane, |id| id).unwrap();

    let ordinary = pane_bounds.translated([0.0, 29.0]);
    list.push(DrawCmd::PushClip(ClipShape::rect(ordinary)));
    list.append_remapped(
        &focus,
        Some((
            Affine2d::translation([ordinary.x, ordinary.y]).matrix(),
            SnapMode::Pixel,
        )),
        |id| id,
    )
    .unwrap();
    list.push(DrawCmd::PopClip);

    // The same focus ring touches the lower corners of a bare and a tabbed card.
    let mut titles = DockTitles::default();
    let mut text = TextLayoutCache::new();
    let mut palette = DockPalette::dark();
    palette.group_corner_radius = 9.;
    palette.group_border = Some(Color::from_srgb8(255, 0, 0, 255));
    palette.group_border_width = 2.;
    for (x, tabbed) in [(68., false), (100., true)] {
        let bounds = Rect::new(x, 12., 24., 24.);
        let placement = PanePlacement {
            layout_bounds: bounds,
            clip: bounds,
            ..pane
        };
        let card = Rect::new(x, 6., 24., 30.);
        if tabbed {
            titles
                .card_bounds
                .insert(pane.item, LogicalRect::new(x.into(), 6., 24., 30.).unwrap());
        }
        let mut painter = Painter {
            list: &mut list,
            text: &mut text,
            titles: &mut titles,
            strips: &BTreeMap::new(),
            layout: None,
            scale: 1.,
            palette,
            pane: |placement, list: &mut DrawList, _: &mut TextLayoutCache| {
                let mut contents = DrawList::new();
                let decoration = contents.push_decoration(&ring);
                contents.push_quad(
                    Rect::new(3., 3., 18., 18.),
                    Color::BLACK,
                    Default::default(),
                    1.,
                    QuadPaint::default().with(|paint| paint.decoration = Some(decoration)),
                );
                compose_pane(list, &contents, placement, |id| id)
            },
            #[cfg(feature = "backend-cpu")]
            chrome: None,
        };
        if tabbed {
            painter.paint_card(Card::new(card, palette));
        }
        painter.paint_pane(placement).unwrap();
    }
    let check = |pixels: &[u8], gpu: bool| {
        let at = |x: usize, y: usize| -> &[u8] { &pixels[(y * SIZE[0] as usize + x) * 4..][..4] };
        for x in [68, 100] {
            assert_eq!(at(x, 35), [0; 4], "outside rounded corner");
            assert_eq!(at(x + 3, 32), [255, 0, 0, 255], "inner corner border");
            assert_eq!(at(x + 12, 35), [255, 0, 0, 255], "bottom border");
            assert_eq!(at(x, 22), [255, 0, 0, 255], "side border");
        }
        // GPU quantization can dither SDR color by one code value, never alpha.
        for (xs, ys, rgb) in [(8..32, 6..12, [36, 54, 95]), (32..56, 12..36, [48, 85, 61])] {
            for y in ys {
                for x in xs.clone() {
                    let pixel = at(x, y);
                    assert_eq!(pixel[3], 255);
                    assert!(
                        pixel[..3]
                            .iter()
                            .zip(rgb)
                            .all(|(a, b)| a.abs_diff(b) <= u8::from(gpu)),
                        "pixel at {x},{y}: {pixel:?} expected {rgb:?}"
                    );
                }
            }
        }
        assert_eq!(
            at(9, 20),
            [255; 4],
            "ring extends beyond the inner clip inside the pane"
        );
        assert_eq!(
            at(33, 49),
            [255; 4],
            "ordinary clips allow the ring to extend"
        );
    };
    let mut cpu = vec![0; SIZE[0] as usize * SIZE[1] as usize * 4];
    CpuUiRenderer::new()
        .render(
            &list,
            CpuTarget {
                pixels: &mut cpu,
                width: SIZE[0],
                height: SIZE[1],
                stride: SIZE[0] as usize * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
    check(&cpu, false);

    #[cfg(feature = "backend-wgpu")]
    {
        use crate::session::native_backend_tests::{GPU, gpu_pool::GpuContext};
        use fret_wgpu::{PassTargetKey, Rgba8Readback, UiRenderPass, WgpuUiRenderer};

        let GpuContext {
            adapter,
            device,
            queue,
            ..
        } = match GPU.shared_gpu() {
            Ok(gpu) => gpu,
            Err(error) => {
                eprintln!("Dock focus-ring GPU readback requires an adapter: {error}");
                return;
            }
        };
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let readback = Rgba8Readback::new(SIZE, &device.limits()).unwrap();
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Dock focus-ring readback"),
            size: readback.extent(),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        renderer
            .prepare(
                &mut state,
                &queue,
                &list,
                PassTargetKey::new(format),
                fret_render::UiSurface::Offscreen {
                    width: SIZE[0] as f32,
                    height: SIZE[1] as f32,
                    scale_factor: 1.0,
                },
            )
            .unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let view = target.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer
            .render_screen(&state, &mut UiRenderPass::new(&mut pass, SIZE))
            .unwrap();
        drop(pass);
        let gpu = readback.read(&device, &queue, encoder, &target).unwrap();
        // CPU output is straight alpha, GPU readback premultiplied. Compare coverage
        // everywhere and sRGB ink where both targets are opaque.
        for x in [68, 100] {
            for row in 6..36 {
                for column in x..x + 24 {
                    let offset = (row * SIZE[0] as usize + column) * 4;
                    let a = &cpu[offset..offset + 4];
                    let b = &gpu[offset..offset + 4];
                    assert!(a[3].abs_diff(b[3]) <= 1, "card coverage at {column},{row}");
                    if a[3] == 255 && b[3] == 255 {
                        assert!(
                            a.iter().zip(b).all(|(c, g)| c.abs_diff(*g) <= 1),
                            "card ink at {column},{row}: {a:?} vs {b:?}"
                        );
                    }
                }
            }
        }
        check(&gpu, true);
        if let Some(directory) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") {
            let directory = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            let diff: Vec<_> = cpu.iter().zip(&gpu).map(|(&a, &b)| a.abs_diff(b)).collect();
            for (label, bytes) in [("cpu", &cpu), ("gpu", &gpu), ("diff", &diff)] {
                let file =
                    std::fs::File::create(directory.join(format!("dock-focus-ring-{label}.png")))
                        .unwrap();
                let mut png = png::Encoder::new(file, SIZE[0], SIZE[1]);
                png.set_color(png::ColorType::Rgba);
                png.write_header().unwrap().write_image_data(bytes).unwrap();
            }
        }
    }
}

#[cfg(test)]
#[test]
fn dock_overlay_marks_only_legal_gaps_and_clips_dwell_to_the_floating_strip() {
    use dockspace::{
        DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace, FloatingId, ItemId,
        LogicalPoint, RootId, TabDwellIndicator,
    };
    use fret_dockspace::{DockChromeState, StaticMetrics};

    let surface = SurfaceId::const_new::<1>();
    let floating = FloatingId::const_new::<1>();
    let [main, first, second] = [1, 2, 3].map(|id| ItemId::try_new(id).unwrap());
    let layout = DockLayout::new([DockSurface::new(
        surface,
        DockRoot::new(RootId::const_new::<1>(), DockNode::pane(main)),
    )
    .with_floating(dockspace::FloatingSpec::new(
        floating,
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([first, second])),
        LogicalRect::new(50.0, 30.0, 250.0, 140.0).unwrap(),
    ))])
    .unwrap();
    let mut dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let mut text = TextLayoutCache::new();
    let mut titles = DockTitles::default();
    let solved = DockChromeState::new()
        .solve_frame(
            &mut dock,
            surface,
            LogicalRect::new(0.0, 0.0, 280.0, 180.0).unwrap(),
            LayoutDirection::Rtl,
            &StaticMetrics::default(),
            &mut TabLabelMeasurer::new(
                &mut text,
                &mut titles,
                super::super::DockMetrics::default().style(),
                1.0,
            ),
        )
        .unwrap();
    let frame = &solved.layout().contained[0];
    let tabs_node = frame.tree.tabs[0].node;
    let strip = solved.strip(tabs_node).unwrap();
    let tab = strip.tabs.iter().find(|tab| !tab.selected).unwrap();
    let point = LogicalPoint::new(
        tab.visible_bounds.max().x() - 4.0,
        tab.visible_bounds.center().y(),
    )
    .unwrap();
    let slot = solved.tab_drop_slot_at(point).unwrap();
    assert_eq!(slot.index, tab.ordinal);
    let mut overlay = SolvedOverlay {
        tab_gap: Some(TabGapIndicator {
            tabs_node,
            index: slot.index,
            header_bounds: strip.header_bounds,
        }),
        target_owner: Some(dockspace::SurfaceHitOwner::Floating(floating)),
        hovered_tab_dwell: Some(TabDwellIndicator {
            tabs_node,
            tab: tab.key,
            progress: 0.5,
        }),
        drop_allowed: false,
        ..SolvedOverlay::default()
    };
    let mut list = DrawList::new();
    let mut painter = Painter {
        list: &mut list,
        text: &mut text,
        titles: &mut titles,
        strips: solved.strips(),
        layout: Some(solved.layout()),
        scale: 1.0,
        palette: DockPalette::dark(),
        #[cfg(feature = "backend-cpu")]
        chrome: None,
        pane: |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| Ok(()),
    };
    painter.paint_overlay(surface, &overlay).unwrap();
    assert!(painter.list.commands().is_empty());

    overlay.drop_allowed = true;
    painter.paint_overlay(surface, &overlay).unwrap();
    let [
        DrawCmd::PushClip(clip),
        DrawCmd::SdfQuad { bounds: gap, .. },
        DrawCmd::SdfQuad { bounds: dwell, .. },
        DrawCmd::PopClip,
    ] = painter.list.commands()
    else {
        panic!("expected a clipped gap and dwell indicator");
    };
    assert_eq!(*clip, ClipShape::rect(rect(frame.clip_bounds)));
    assert_eq!(gap.x + gap.width * 0.5, tab.visible_bounds.max().x() as f32);
    assert_eq!(dwell.width, (tab.full_bounds.width() * 0.5) as f32);
    assert_eq!(dwell.x + dwell.width, tab.visible_bounds.max().x() as f32);
}

#[cfg(all(test, feature = "backend-cpu"))]
#[test]
fn dock_composition_uses_the_content_origin_and_clip_at_native_scale() {
    use dockspace::{Axis, DockLayout, DockNode, DockPolicy, Dockspace, ItemId, LayoutDirection};
    use fret_core::{UiScalePolicy, UiScaleSnap};
    use fret_cpu::{CpuTarget, CpuUiRenderer};
    use fret_dockspace::{DockChromeState, StaticMetrics};
    use fret_render::DamageRegion;

    let surface = SurfaceId::const_new::<1>();
    let [scene, console, preview] = [1, 2, 3].map(|id| ItemId::try_new(id).unwrap());
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([scene, preview]), DockNode::pane(console)],
        )
        .unwrap(),
    );
    let dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let size = [640, 480];
    let mapping = UiScalePolicy::ContainAspect {
        reference: [320.0, 180.0],
    }
    .resolve(
        size.map(|size| size as f32),
        2.0,
        1.0,
        UiScaleSnap::Continuous,
        Default::default(),
    );
    let [width, height] = mapping.logical_size();
    let bounds = LogicalRect::new(0.0, 0.0, width.into(), height.into()).unwrap();
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    let mut titles = DockTitles::default();
    for (item, title) in [(scene, "Scene"), (console, "Console"), (preview, "Preview")] {
        titles.set_title(item, title);
    }
    let mut chrome = DockChromeState::new();
    let metrics = StaticMetrics::default();
    let solved = {
        let mut measurer = TabLabelMeasurer::new(
            &mut text,
            &mut titles,
            super::super::DockMetrics::default().style(),
            mapping.scale(),
        );
        chrome
            .solve(
                &dock,
                surface,
                bounds,
                LayoutDirection::Ltr,
                &metrics,
                &mut measurer,
            )
            .unwrap()
    };
    let mut list = DrawList::new();
    list.set_font_scope(text.font_scope());
    let pane_ink = |item| {
        if item == scene {
            [33, 90, 118]
        } else {
            [56, 119, 93]
        }
    };
    compose_surface(&mut list, mapping, |list| {
        // An oversized background exercises the surface clip independently of pane clipping.
        list.push_quad(
            Rect::new(-40.0, -40.0, 400.0, 260.0),
            DockPalette::dark().chrome,
            Default::default(),
            1.0,
            QuadPaint::default(),
        );
        fret_dockspace::paint_surface(
            &solved,
            &mut Painter {
                list,
                text: &mut text,
                titles: &mut titles,
                strips: solved.strips(),
                layout: Some(solved.layout()),
                scale: mapping.scale(),
                palette: DockPalette::dark(),
                #[cfg(feature = "backend-cpu")]
                chrome: None,
                pane: |pane: PanePlacement, list: &mut DrawList, _: &mut TextLayoutCache| {
                    let [red, green, blue] = pane_ink(pane.item);
                    let mut source = DrawList::new();
                    source.push_quad(
                        Rect::new(
                            0.0,
                            0.0,
                            pane.layout_bounds.width,
                            pane.layout_bounds.height,
                        ),
                        Color::from_srgb8(red, green, blue, 255),
                        Default::default(),
                        1.0,
                        QuadPaint::default(),
                    );
                    compose_pane(list, &source, pane, |id| id)
                },
            },
        )
    })
    .unwrap();
    let [width, height] = size;
    let stride = width as usize * 4;
    let mut pixels = vec![0; stride * height as usize];
    let mut renderer = CpuUiRenderer::new();
    renderer.set_clear_color(Color::from_srgb8(12, 16, 20, 255));
    renderer
        .render(
            &list,
            CpuTarget {
                pixels: &mut pixels,
                width,
                height,
                stride,
                format: Default::default(),
                scale_factor: mapping.scale(),
            },
            DamageRegion::FULL,
            &text,
        )
        .unwrap();
    let pixel = |x: u32, y: u32| {
        let i = y as usize * stride + x as usize * 4;
        &pixels[i..i + 4]
    };
    let content = mapping.physical_content_rect();
    assert_eq!(pixel(10, content.y as u32 - 1), [12, 16, 20, 255]);
    assert_eq!(
        pixel(10, (content.y + content.height) as u32),
        [12, 16, 20, 255]
    );
    assert_ne!(pixel(10, content.y as u32), [12, 16, 20, 255]);
    for &pane in solved.panes() {
        let point = [pane.layout_bounds.x + 20.0, pane.layout_bounds.y + 20.0];
        let [x, y] = mapping.physical_point(point);
        let [red, green, blue] = pane_ink(pane.item);
        assert_eq!(pixel(x as u32, y as u32), [red, green, blue, 255]);
    }
    if let Some(path) = std::env::var_os("FRET_DOCK_CAPTURE_RGBA") {
        std::fs::write(path, pixels).unwrap();
    }
}

#[cfg(all(test, feature = "backend-cpu"))]
#[test]
fn drop_guide_renders_five_way_directional_cues_in_dark_and_light() {
    use fret_cpu::{CpuTarget, CpuUiRenderer};
    use fret_render::DamageRegion;

    let size = [320_u32, 160_u32];
    let stride = size[0] as usize * 4;
    let mut pixels = vec![0_u8; stride * size[1] as usize];
    let mut list = DrawList::new();
    let mut text = TextLayoutCache::new();
    let mut titles = DockTitles::default();
    let strips = BTreeMap::new();

    // Left half: Dark theme backdrop + 5-way compass (Center active).
    // Right half: Light theme backdrop + 5-way compass (Right active, Bottom rejected).
    list.push_quad(
        Rect::new(0.0, 0.0, 160.0, 160.0),
        DockPalette::dark().chrome,
        Default::default(),
        1.0,
        QuadPaint::default(),
    );
    list.push_quad(
        Rect::new(160.0, 0.0, 160.0, 160.0),
        DockPalette::light().chrome,
        Default::default(),
        1.0,
        QuadPaint::default(),
    );

    let compass = |ox: f64, oy: f64| {
        [
            (
                DropZone::Top,
                LogicalRect::new(ox + 40.0, oy, 32.0, 32.0).unwrap(),
            ),
            (
                DropZone::Left,
                LogicalRect::new(ox, oy + 40.0, 32.0, 32.0).unwrap(),
            ),
            (
                DropZone::Center,
                LogicalRect::new(ox + 40.0, oy + 40.0, 32.0, 32.0).unwrap(),
            ),
            (
                DropZone::Right,
                LogicalRect::new(ox + 80.0, oy + 40.0, 32.0, 32.0).unwrap(),
            ),
            (
                DropZone::Bottom,
                LogicalRect::new(ox + 40.0, oy + 80.0, 32.0, 32.0).unwrap(),
            ),
        ]
    };

    for (palette, ox, active_dir, rejected_dir) in [
        (DockPalette::dark(), 24.0, DropZone::Center, None),
        (
            DockPalette::light(),
            184.0,
            DropZone::Right,
            Some(DropZone::Bottom),
        ),
    ] {
        let mut painter = Painter {
            list: &mut list,
            text: &mut text,
            titles: &mut titles,
            strips: &strips,
            layout: None,
            scale: 1.0,
            palette,
            #[cfg(feature = "backend-cpu")]
            chrome: None,
            pane: |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| {
                Ok::<(), HostError>(())
            },
        };
        for (zone, draw_bounds) in compass(ox, 24.0) {
            painter.paint_drop_guide_button(
                zone,
                draw_bounds,
                zone == active_dir,
                Some(zone) != rejected_dir,
            );
        }
    }

    let mut renderer = CpuUiRenderer::new();
    renderer
        .render(
            &list,
            CpuTarget {
                pixels: &mut pixels,
                width: size[0],
                height: size[1],
                stride,
                format: Default::default(),
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            &text,
        )
        .unwrap();

    // Sample interior left vs right pixels of Left vs Right buttons to prove directional cues render.
    let pixel = |x: u32, y: u32| -> [u8; 4] {
        let i = y as usize * stride + x as usize * 4;
        pixels[i..i + 4].try_into().unwrap()
    };
    assert_ne!(
        pixel(33, 80),
        pixel(47, 80),
        "Left compass button must paint left directional cue"
    );
    assert_ne!(
        pixel(127, 80),
        pixel(113, 80),
        "Right compass button must paint right directional cue"
    );
    assert_ne!(
        pixel(80, 33),
        pixel(80, 47),
        "Top compass button must paint top directional cue"
    );
    assert_ne!(
        pixel(80, 127),
        pixel(80, 113),
        "Bottom compass button must paint bottom directional cue"
    );
    assert!(pixel(165, 5)[0] > 200 && pixel(5, 5)[0] < 80);

    if let Some(path) = std::env::var_os("FRET_COMPASS_PNG") {
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = png::Encoder::new(file, size[0], size[1]);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
    }
}

#[cfg(test)]
#[test]
fn focused_splitter_paints_contrasting_divider() {
    use dockspace::{DockLayout, DockNode, DockPolicy, Dockspace, ItemId};
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    const WIDTH: u32 = 361;
    const HEIGHT: u32 = 140;
    let surface = SurfaceId::const_new::<1>();
    let pair = DockNode::split(
        dockspace::Axis::Horizontal,
        [ItemId::const_new::<1>(), ItemId::const_new::<2>()].map(|id| (DockNode::pane(id), 1.)),
    )
    .unwrap();
    let dock = Dockspace::from_layout(DockLayout::single(pair), DockPolicy::default()).unwrap();
    let layout = dock
        .solve(
            surface,
            LogicalRect::new(0., 0., WIDTH.into(), HEIGHT.into()).unwrap(),
            LayoutDirection::Ltr,
            &dockspace::DefaultMetrics,
        )
        .unwrap();
    let split = layout.all_splitters().next().unwrap();
    let mut text = TextLayoutCache::new();
    let mut titles = DockTitles::default();
    let palette = DockPalette {
        chrome: Color::from_srgb8(34, 38, 46, 255),
        splitter: Some(Color::from_srgb8(50, 56, 68, 255)),
        ..DockPalette::dark()
    };
    for focused in [false, true] {
        let mut list = DrawList::new();
        list.push_quad(
            Rect::new(0., 0., WIDTH as f32, HEIGHT as f32),
            palette.selected,
            Default::default(),
            1.,
            Default::default(),
        );
        titles.splitter_focus = focused.then_some(split.id);
        Painter {
            list: &mut list,
            text: &mut text,
            titles: &mut titles,
            strips: &BTreeMap::new(),
            layout: None,
            scale: 1.,
            palette,
            pane: |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| Ok(()),
            #[cfg(feature = "backend-cpu")]
            chrome: None,
        }
        .paint_splitter(surface, split)
        .unwrap();
        let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
        CpuUiRenderer::new()
            .render(
                &list,
                CpuTarget {
                    pixels: &mut pixels,
                    width: WIDTH,
                    height: HEIGHT,
                    stride: WIDTH as usize * 4,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor: 1.,
                },
                fret_render::DamageRegion::FULL,
                &text,
            )
            .unwrap();
        let center = split.draw_bounds.center();
        let at = (center.y() as usize * WIDTH as usize + center.x() as usize) * 4;
        let expected = if focused {
            [96, 165, 250, 255]
        } else {
            [50, 56, 68, 255]
        };
        assert_eq!(&pixels[at..at + 4], &expected, "focused={focused}");
        if focused && let Some(path) = std::env::var_os("FRET_SPLITTER_CAPTURE") {
            let mut encoder =
                png::Encoder::new(std::fs::File::create(path).unwrap(), WIDTH, HEIGHT);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
        }
    }
}

#[cfg(all(test, feature = "backend-cpu"))]
#[test]
fn non_finite_theme_colors_sanitize_and_keep_steady_state_damage_empty() {
    use dockspace::{Axis, DockLayout, DockNode, DockPolicy, Dockspace, ItemId};
    use fret_dockspace::{DockChromeState, StaticMetrics};

    use super::{super::SurfaceCoordinates, dock_damage::DockDamage};

    const WIDTH: u32 = 320;
    const HEIGHT: u32 = 120;
    let surface = SurfaceId::const_new::<1>();
    let [left, right, side] = [1, 2, 3].map(|id| ItemId::try_new(id).unwrap());
    let layout = DockLayout::single(
        DockNode::equal_split(
            Axis::Horizontal,
            [DockNode::tabs([left, right]), DockNode::pane(side)],
        )
        .unwrap(),
    );
    let dock = Dockspace::from_layout(layout, DockPolicy::default()).unwrap();
    let mut text = TextLayoutCache::new();
    let mut titles = DockTitles::default();
    titles.set_title(left, "Scene");
    titles.set_title(right, "Assets");
    titles.set_title(side, "Inspector");
    let mut chrome = DockChromeState::new();
    let metrics = StaticMetrics::default();
    let bounds = LogicalRect::new(0.0, 0.0, f64::from(WIDTH), f64::from(HEIGHT)).unwrap();
    let solved = {
        let mut measurer = TabLabelMeasurer::new(
            &mut text,
            &mut titles,
            super::super::DockMetrics::default().style(),
            1.0,
        );
        chrome
            .solve(
                &dock,
                surface,
                bounds,
                LayoutDirection::Ltr,
                &metrics,
                &mut measurer,
            )
            .unwrap()
    };

    let mut palette = DockPalette::dark();
    palette.active_tab_indicator = Some(Color::from_linear(f32::NAN, 0.5, 0.8, 1.0));
    palette.splitter = Some(Color::from_linear(f32::INFINITY, 0.25, 0.5, 1.0));
    palette.active_tab_ink = Some(Color::from_linear(f32::NEG_INFINITY, 0.8, 0.9, 1.0));
    palette.inactive_tab_ink = Some(Color::from_linear(0.5, f32::NAN, 0.7, 1.5));

    let mapping = SurfaceCoordinates::new([WIDTH, HEIGHT], 1.0, 1.0).mapping();
    let mut damage = DockDamage::default();
    let mut list = DrawList::new();
    let assert_finite = |color: Color| {
        assert!(
            color.r.is_finite()
                && color.g.is_finite()
                && color.b.is_finite()
                && color.a.is_finite()
                && (0.0..=1.0).contains(&color.a),
            "non-finite color escaped painter: {color:?}"
        );
    };

    for frame in 0..2 {
        list.clear();
        damage.begin(true, list.font_scope());
        fret_dockspace::paint_surface(
            &solved,
            &mut Painter {
                list: &mut list,
                text: &mut text,
                titles: &mut titles,
                strips: solved.strips(),
                layout: Some(solved.layout()),
                scale: 1.0,
                palette,
                chrome: Some(damage.chrome()),
                pane: |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| Ok(()),
            },
        )
        .unwrap();

        let mut saw_sanitized_indicator = false;
        let mut saw_sanitized_splitter = false;
        for cmd in list.commands() {
            match *cmd {
                DrawCmd::SdfQuad { fill, paint, .. } => {
                    assert_finite(fill);
                    if fill == Color::from_linear(0.0, 0.5, 0.8, 1.0) {
                        saw_sanitized_indicator = true;
                    }
                    if fill == Color::from_linear(0.0, 0.25, 0.5, 1.0) {
                        saw_sanitized_splitter = true;
                    }
                    if let Some(paint) = paint.and_then(|id| list.quad_paint(id)) {
                        assert_finite(paint.border_color);
                    }
                }
                DrawCmd::GlyphRun { color, .. } => {
                    assert_finite(color);
                }
                _ => {}
            }
        }
        assert!(
            saw_sanitized_indicator,
            "frame {frame}: expected sanitized indicator"
        );
        assert!(
            saw_sanitized_splitter,
            "frame {frame}: expected sanitized splitter"
        );

        let region = damage.finish(mapping);
        if frame == 0 {
            assert!(region.is_full(), "initial frame must emit full damage");
        } else {
            assert!(
                region.is_empty(),
                "steady-state frame with sanitized non-finite theme must emit empty damage"
            );
        }
        damage.commit();
    }
}

#[cfg(all(test, feature = "backend-cpu"))]
#[test]
fn oversized_active_tab_indicator_never_covers_keyboard_focus_frame() {
    use dockspace::{DockLayout, DockNode, DockPolicy, Dockspace, ItemId};
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_dockspace::{DockChromeState, StaticMetrics};
    use fret_render::DamageRegion;

    const SIZE: [u32; 2] = [240, 80];
    let surface = SurfaceId::const_new::<1>();
    let [first, second] = [1, 2].map(|id| ItemId::try_new(id).unwrap());
    let mut dock = Dockspace::from_layout(
        DockLayout::single(DockNode::tabs([first, second])),
        DockPolicy::default(),
    )
    .unwrap();
    let mut chrome = DockChromeState::new();
    chrome.strip_config.min_tab_width = 96.0;
    chrome.strip_config.max_tab_width = 96.0;
    let mut text = TextLayoutCache::new();
    let mut titles = DockTitles::default();
    let frame = {
        let mut measurer =
            TabLabelMeasurer::new(&mut text, &mut titles.nodes, titles.metrics.style(), 1.0);
        chrome
            .solve_frame(
                &mut dock,
                surface,
                LogicalRect::new(0.0, 0.0, f64::from(SIZE[0]), f64::from(SIZE[1])).unwrap(),
                LayoutDirection::Ltr,
                &StaticMetrics::default(),
                &mut measurer,
            )
            .unwrap()
    };
    let tabs = frame.layout().all_tabs().next().unwrap();
    let strip = frame.strip(tabs.node).unwrap();
    let active = strip.tabs.iter().find(|tab| tab.selected).unwrap();
    titles.focus = Some((tabs.node, TabStripHit::TabBody(active.key)));

    let mut palette = DockPalette::dark();
    palette.focus = Color::from_srgb8(0, 255, 0, 255);
    palette.active_tab_indicator = Some(Color::from_srgb8(255, 96, 32, 255));
    palette.active_tab_indicator_height = 128.0;

    let mut list = DrawList::new();
    Painter {
        list: &mut list,
        text: &mut text,
        titles: &mut titles,
        strips: frame.strips(),
        layout: None,
        scale: 1.0,
        palette,
        pane: |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| Ok(()),
        chrome: None,
    }
    .paint_tabs_chrome(surface, tabs, Some(strip))
    .unwrap();

    let mut pixels = vec![0_u8; (SIZE[0] * SIZE[1] * 4) as usize];
    CpuUiRenderer::new()
        .render(
            &list,
            CpuTarget {
                pixels: &mut pixels,
                width: SIZE[0],
                height: SIZE[1],
                stride: SIZE[0] as usize * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            &text,
        )
        .unwrap();

    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let start = (y * SIZE[0] as usize + x) * 4;
        pixels[start..start + 4].try_into().unwrap()
    };
    let x0 = active.visible_bounds.x().round() as usize;
    let x1 = active.visible_bounds.max().x().round() as usize - 1;
    let y0 = active.visible_bounds.y().round() as usize;
    let y1 = active.visible_bounds.max().y().round() as usize - 1;
    let cx = active.visible_bounds.center().x() as usize;
    let cy = active.visible_bounds.center().y() as usize;

    assert_eq!(
        pixel(cx, y0),
        [0, 255, 0, 255],
        "top focus border must remain visible above oversized indicator"
    );
    assert_eq!(
        pixel(cx, y1),
        [0, 255, 0, 255],
        "bottom focus border must remain visible above oversized indicator"
    );
    assert_eq!(
        pixel(x0, cy),
        [0, 255, 0, 255],
        "left focus border must remain visible above oversized indicator"
    );
    assert_eq!(
        pixel(x1, cy),
        [0, 255, 0, 255],
        "right focus border must remain visible above oversized indicator"
    );
    assert_eq!(
        pixel(cx, y0 + 2),
        [255, 96, 32, 255],
        "active tab indicator must still paint inside the focus frame"
    );
}

#[test]
fn dock_chrome_polish() {
    use crate::session::{
        DockHeaderActionVisual, DockTabDecoration, HeaderActionSlot, HostApp, HostSession,
        HostedSurface,
    };
    use dockspace::{DockLayout, DockNode, ItemId};
    use fret_core::behaviors::KeepLifecycle;
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use std::time::Duration;
    struct Studio;
    impl HostApp for Studio {
        fn pane_title(&self, id: crate::SurfaceId) -> Option<&str> {
            Some(["Scene", "Materials", "Inspector", "History"][id.0 as usize - 1])
        }
    }
    let pane = || {
        let mut tree = fret_core::UiTree::new();
        let root = tree.spawn(fret_core::NodeKind::Box, Default::default());
        HostedSurface::new(tree, Default::default(), Default::default(), root)
    };
    let mut host =
        HostSession::new_with_fonts(Default::default(), pane(), crate::FontPolicy::BundledOnly);
    host.text.register_font_bytes(ttf_noto_sans::REGULAR);
    host.text.register_font_bytes(ttf_noto_sans::BOLD);
    for i in 2..=4 {
        assert!(host.add_tab(crate::SurfaceId(i), pane(), KeepLifecycle::Keep));
    }
    let [scene, materials, inspector, history] = [1, 2, 3, 4].map(|i| ItemId::try_new(i).unwrap());
    let root = DockNode::split(
        dockspace::Axis::Horizontal,
        [
            (DockNode::tabs([scene, materials]), 1.2),
            (DockNode::tabs([inspector, history]), 1.),
        ],
    )
    .unwrap();
    host.set_dockspace(DockLayout::single(root)).unwrap();
    let group = host.dock_tabs_node(crate::SurfaceId::ROOT).unwrap();
    let pin = HeaderActionId::Pin;
    host.set_dock_header_actions(group, &[], &[HeaderActionSlot::new(pin, 38., 1)])
        .unwrap();
    host.set_dock_header_action_visual(
        pin,
        DockHeaderActionVisual::default().with_tooltip("Pin scene panel"),
    );
    host.set_dock_tab_decoration(
        crate::SurfaceId::ROOT,
        DockTabDecoration::default().with_dirty(true),
    )
    .unwrap();
    let mut config = dockspace::LayoutConfig::island();
    config.surface_padding = dockspace::EdgeInsets::uniform(18.);
    config.tabs_chrome.header_height = 40.;
    config.pane_gap = 20.;
    config.splitter_thickness = 4.;
    host.set_dock_layout_config(config).unwrap();
    let teal = Color::from_srgb8(48, 221, 193, 255);
    let palette = DockPalette {
        tab_font_family: Some("Noto Sans"),
        tab_font_weight: Some(700),
        tab_font_size: Some(16.),
        active_tab_indicator: Some(teal),
        active_tab_indicator_height: 3.,
        active_tab_indicator_placement: DockTabIndicatorPlacement::Bottom,
        dirty_indicator_size: 10.,
        dirty_indicator: Some(Color::from_srgb8(255, 184, 76, 255)),
        active_group_border: Some(Color::from_srgb8(55, 186, 171, 255)),
        group_border: Some(Color::from_srgb8(91, 104, 121, 255)),
        group_corner_radius: 9.,
        group_border_width: 2.,
        group_shadow: Some(Color::from_srgb8(0, 0, 0, 180)),
        canvas_backdrop: Some(Color::from_srgb8(35, 43, 55, 255)),
        splitter_hover: Some(Color::from_srgb8(115, 177, 255, 255)),
        ..DockPalette::dark()
    };
    const WIDTH: u32 = 860;
    const HEIGHT: u32 = 192;
    let dock = host.dock.as_mut().unwrap();
    let frame = dock
        .prepare_with_theme(
            &Studio,
            &mut host.text,
            [WIDTH as f32, HEIGHT as f32],
            1.,
            palette,
        )
        .unwrap();
    let split = frame.layout().all_splitters().next().unwrap();
    let tab = &frame.strip(group).unwrap().tabs[0];
    assert_eq!(tab.slots.status.unwrap().layout_bounds.width(), 10.);
    let anchor = frame.header_action_bounds(group, pin).unwrap();
    let Some(fret_dockspace::SurfaceHit::TabStrip { tabs_node, hit, .. }) =
        frame.hit_test(anchor.center())
    else {
        panic!("header hit")
    };
    let titles = &mut dock.titles;
    titles.active_item = Some(scene);
    assert!(titles.update_hover(Some((tabs_node, hit)), None, Duration::ZERO, true));
    assert!(!titles.poll_tooltip(Duration::from_millis(499)));
    assert!(titles.poll_tooltip(Duration::from_millis(500)));
    // Display both independent pointer states together for the visual fixture.
    titles.splitter_hover = Some(split.id);
    let mut list = DrawList::new();
    paint_window(
        &frame,
        &mut Painter {
            list: &mut list,
            text: &mut host.text,
            titles,
            strips: frame.strips(),
            layout: Some(frame.layout()),
            scale: 1.,
            palette,
            pane: |placement: PanePlacement, list: &mut DrawList, _: &mut TextLayoutCache| {
                list.push_quad(
                    placement.layout_bounds,
                    Color::from_srgb8(28, 34, 44, 255),
                    Default::default(),
                    1.,
                    Default::default(),
                );
                Ok(())
            },
            #[cfg(feature = "backend-cpu")]
            chrome: None,
        },
    )
    .unwrap();
    let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
    CpuUiRenderer::new()
        .render(
            &list,
            CpuTarget {
                pixels: &mut pixels,
                width: WIDTH,
                height: HEIGHT,
                stride: WIDTH as usize * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.,
            },
            fret_render::DamageRegion::FULL,
            &host.text,
        )
        .unwrap();
    if let Some(dir) = std::env::var_os("FRET_P47_PNG_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        let path = std::path::PathBuf::from(dir).join("dock-chrome-p47-polish.png");
        let mut encoder = png::Encoder::new(std::fs::File::create(path).unwrap(), WIDTH, HEIGHT);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&pixels)
            .unwrap();
    }
    let pixel = |x: f64, y: f64| &pixels[4 * (y as usize * WIDTH as usize + x as usize)..][..4];
    assert_eq!(
        pixel(
            tab.visible_bounds.center().x(),
            tab.visible_bounds.max().y() - 2.
        ),
        [48, 221, 193, 255]
    );
    assert_eq!(
        pixel(split.draw_bounds.center().x(), 130.),
        [115, 177, 255, 255]
    );
    assert!(pixels.as_chunks::<4>().0.contains(&[255, 184, 76, 255]));
    assert!(((anchor.max().y() as u32 + 6)..100).any(|y| {
        (anchor.max().x() as u32 - 120..anchor.max().x() as u32)
            .any(|x| pixel(x.into(), y.into())[0] > 190)
    }));
    assert!(titles.clear_hover());
    assert!(!titles.tooltip_visible && titles.splitter_hover.is_none());
    let action = Some((tabs_node, hit));
    assert!(titles.update_hover(action, None, Duration::ZERO, true));
    assert!(titles.update_hover(None, Some(split.id), Duration::ZERO, true));
    assert!(!titles.poll_tooltip(Duration::from_secs(1)));
    assert!(titles.update_hover(action, None, Duration::ZERO, true));
    assert!(titles.poll_tooltip(Duration::from_secs(1)));
    assert!(titles.update_hover(action, None, Duration::from_secs(1), false));
    assert!(!titles.tooltip_visible);
}

#[cfg(all(test, feature = "backend-cpu"))]
#[test]
fn splitter_feedback_damages_only_its_band_and_parks_when_unchanged() {
    use super::{super::SurfaceCoordinates, dock_damage::DockDamage};
    use dockspace::{Axis, DockLayout, DockNode, DockPolicy, Dockspace, ItemId};
    let root = DockNode::equal_split(
        Axis::Horizontal,
        [1, 2].map(|id| DockNode::pane(ItemId::try_new(id).unwrap())),
    )
    .unwrap();
    let dock = Dockspace::from_layout(DockLayout::single(root), DockPolicy::default()).unwrap();
    let mapping = SurfaceCoordinates::new([640, 320], 1., 1.).mapping();
    let layout = dock
        .solve(
            dockspace::MAIN_SURFACE,
            LogicalRect::new(0., 0., 640., 320.).unwrap(),
            LayoutDirection::Ltr,
            &dockspace::DefaultMetrics,
        )
        .unwrap();
    let split = layout.all_splitters().next().unwrap();
    let mut text = TextLayoutCache::new();
    let mut titles = DockTitles::default();
    let mut damage = DockDamage::default();
    let palette = DockPalette::dark();
    let mut list = DrawList::new();
    for (frame, (hovered, dragging)) in [
        (false, false),
        (true, false),
        (true, true),
        (true, true),
        (false, false),
    ]
    .into_iter()
    .enumerate()
    {
        list.clear();
        damage.begin(true, list.font_scope());
        titles.splitter_hover = hovered.then_some(split.id);
        titles.splitter_dragging = dragging.then_some(split.id);
        Painter {
            list: &mut list,
            text: &mut text,
            titles: &mut titles,
            strips: &BTreeMap::new(),
            layout: Some(&layout),
            scale: 1.,
            palette,
            chrome: Some(damage.chrome()),
            pane: |_: PanePlacement, _: &mut DrawList, _: &mut TextLayoutCache| Ok(()),
        }
        .paint_splitter(dockspace::MAIN_SURFACE, split)
        .unwrap();
        let region = damage.finish(mapping);
        match frame {
            0 => assert!(region.is_full()),
            3 => assert!(region.is_empty()),
            _ => {
                assert!(!region.is_empty() && !region.is_full());
                assert!(
                    region
                        .iter()
                        .all(|r| r.width <= split.hit_bounds.width() as f32 + 2.)
                );
            }
        }
        damage.commit();
    }
}
