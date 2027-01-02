//! Hostless `DrawList` implementation of [`DockPainter`], shared by native hosts and WASM embedders.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use dockspace::{
    DockSide, DropZone, EdgeDockMode, ItemId, LayoutDirection, LogicalPoint, LogicalRect, NodeId,
    SolvedEdgeDock, SolvedFloating, SolvedJunction, SolvedOverlay, SolvedSplitter, SolvedTabs,
    SurfaceHitOwner, SurfaceId, SurfaceLayout, TabGapIndicator, TabKey, TabMemberInfo,
};
use dockspace_chrome::{
    HeaderActionId, SolvedContentSlots, SolvedHeaderAction, SolvedTabStrip, TabStripHit,
};
use dockspace_host::drag::DragHintKind;
use fret_core::text::TextLayoutCache;
use fret_render::{
    Affine2d, BorderWidths, BoxShadow, ClipShape, Color, Corners, DrawCmd, DrawList, Icon,
    IconPath, IconStyle, QuadDecorationView, QuadPaint, Rect, SnapMode, SurfaceMapping,
};

use crate::chrome::{DockHeaderActionVisual, DockTabDecoration, DockTitles};
use crate::measure::TabLabelMeasurer;
use crate::paint::DockPainter;
use crate::paint::damage::{ChromeFrame, ChromePaint};
use crate::pane::PanePlacement;
use crate::surface::{FloatingHeader, SolvedOpenPopup, SolvedSurface, SurfaceHit};
use crate::theme::{DockChromeTheme, DockTabIndicatorPlacement, sanitize_color};

/// Error returned by [`compose_pane`] when a pane's `DrawList` cannot be remapped into the surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("invalid dock pane draw list")]
pub struct DrawListComposeError;

/// Optional floating drag pill rendered near the pointer during an active dock drag.
#[derive(Clone, Debug, PartialEq)]
pub struct DragPillOverlay {
    /// Pointer position in surface-logical coordinates.
    pub position: LogicalPoint,
    /// Primary label (e.g. tab title or `"3 tabs"`).
    pub label: String,
    /// Optional action hint resolved via `dockspace_host::drag::resolve_drag_pill`.
    pub hint: Option<DragHintKind>,
    /// Whether the current drop target is rejected.
    pub rejected: bool,
}

impl DragPillOverlay {
    /// Creates a drag pill at `position` with `label`.
    pub fn new(position: LogicalPoint, label: impl Into<String>) -> Self {
        Self {
            position,
            label: label.into(),
            hint: None,
            rejected: false,
        }
    }

    /// Attaches an optional action hint from `resolve_drag_pill`.
    #[must_use]
    pub fn with_hint(mut self, hint: Option<DragHintKind>) -> Self {
        self.hint = hint;
        self
    }

    /// Marks whether the hovered drop target rejects the drag payload.
    #[must_use]
    pub fn with_rejected(mut self, rejected: bool) -> Self {
        self.rejected = rejected;
        self
    }
}

/// Hostless [`DockPainter`] emitting `fret_render::DrawList` commands and optional [`ChromeFrame`] damage.
pub struct DrawListDockPainter<'a, E, F> {
    /// Destination draw list for chrome and pane composition.
    pub list: &'a mut DrawList,
    /// Text layout cache for shaping tab labels, badges, tooltips, and drag pills.
    pub text: &'a mut TextLayoutCache,
    /// Retained title nodes, decorations, and transient hover/press/focus state.
    pub titles: &'a mut DockTitles,
    /// Solved tab strips for the current surface.
    pub strips: &'a BTreeMap<NodeId, SolvedTabStrip>,
    /// Optional full surface layout used to clip drag overlays to their target owner.
    pub layout: Option<&'a SurfaceLayout>,
    /// Physical-to-logical scale factor for crisp text shaping.
    pub scale: f32,
    /// Active dock chrome color palette and geometry settings.
    pub palette: DockChromeTheme,
    /// Callback painting each visible pane into `list`.
    pub pane: F,
    /// Optional incremental chrome damage recorder.
    pub chrome: Option<&'a mut ChromeFrame>,
    /// Optional floating drag pill rendered above drop overlays.
    pub drag_pill: Option<&'a DragPillOverlay>,
    _error: std::marker::PhantomData<fn() -> E>,
}

impl<E, F> fmt::Debug for DrawListDockPainter<'_, E, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DrawListDockPainter")
            .field("scale", &self.scale)
            .field("palette", &self.palette)
            .field("has_layout", &self.layout.is_some())
            .field("has_chrome_damage", &self.chrome.is_some())
            .field("has_drag_pill", &self.drag_pill.is_some())
            .finish()
    }
}

impl<'a, E, F> DrawListDockPainter<'a, E, F> {
    /// Creates a new hostless draw-list dock painter.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        list: &'a mut DrawList,
        text: &'a mut TextLayoutCache,
        titles: &'a mut DockTitles,
        strips: &'a BTreeMap<NodeId, SolvedTabStrip>,
        layout: Option<&'a SurfaceLayout>,
        scale: f32,
        palette: DockChromeTheme,
        pane: F,
    ) -> Self {
        Self {
            list,
            text,
            titles,
            strips,
            layout,
            scale,
            palette,
            pane,
            chrome: None,
            drag_pill: None,
            _error: std::marker::PhantomData,
        }
    }

    /// Attaches an incremental [`ChromeFrame`] damage sink.
    #[must_use]
    pub fn with_chrome_damage(mut self, chrome: Option<&'a mut ChromeFrame>) -> Self {
        self.chrome = chrome;
        self
    }

    /// Attaches an optional floating [`DragPillOverlay`] painted above overlays.
    #[must_use]
    pub fn with_drag_pill(mut self, pill: Option<&'a DragPillOverlay>) -> Self {
        self.drag_pill = pill;
        self
    }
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

fn line_icon(path: &'static str) -> Icon {
    Icon::new([IconPath::new(path, IconStyle::Stroke { width: 2.0 })])
}

static CLOSE: LazyLock<Icon> = LazyLock::new(|| line_icon("M 5 5 L 19 19 M 19 5 L 5 19"));
static LEFT: LazyLock<Icon> = LazyLock::new(|| line_icon("M 15 5 L 8 12 L 15 19"));
static RIGHT: LazyLock<Icon> = LazyLock::new(|| line_icon("M 9 5 L 16 12 L 9 19"));
static MENU: LazyLock<Icon> = LazyLock::new(|| line_icon("M 5 8 L 12 15 L 19 8"));
static PIN: LazyLock<Icon> =
    LazyLock::new(|| line_icon("M6 3H18 M8 3V10L5 14V15H19V14L16 10V3 M12 15V22"));

/// Built-in monochrome vector icon for a standard dock header action.
#[must_use]
pub fn default_action_icon(action: HeaderActionId) -> &'static Icon {
    static FLOAT: LazyLock<Icon> = LazyLock::new(|| line_icon("M5 8H2V21H16V18 M8 3H22V15H8Z"));
    static ZOOM: LazyLock<Icon> =
        LazyLock::new(|| line_icon("M3 9V3H9 M15 3H21V9 M21 15V21H15 M9 21H3V15"));
    static OUT: LazyLock<Icon> =
        LazyLock::new(|| line_icon("M10 5H3V21H19V14 M13 3H21V11 M21 3L10 14"));
    static DOCK: LazyLock<Icon> = LazyLock::new(|| line_icon("M3 4H21V20H3Z M15 4V20"));
    static MORE: LazyLock<Icon> = LazyLock::new(|| {
        Icon::new([IconPath::new(
            "M10 3H14V7H10Z M10 10H14V14H10Z M10 17H14V21H10Z",
            IconStyle::Fill,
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
    fn new(bounds: Rect, palette: DockChromeTheme) -> Self {
        let limit = bounds.width.min(bounds.height) * 0.5;
        let color = palette.resolved_group_border();
        let width = if color.is_some() {
            palette.resolved_group_border_width().min(limit)
        } else {
            0.0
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

impl<E, F> DrawListDockPainter<'_, E, F> {
    fn cards(&self) -> bool {
        self.palette.resolved_group_corner_radius() > 0.0
            || self.palette.group_border.is_some()
            || self.palette.active_group_border.is_some()
            || self.palette.group_shadow.is_some()
    }

    fn card(&self, bounds: Rect, item: Option<ItemId>) -> Card {
        let mut palette = self.palette;
        if item.is_some() && item == self.titles.active_item {
            palette.group_border = palette.active_group_border.or(palette.group_border);
        }
        Card::new(bounds, palette)
    }

    /// Paints a rounded/bordered/shadowed pane group card.
    pub fn paint_group_card(&mut self, bounds: Rect, item: Option<ItemId>) {
        let card = self.card(bounds, item);
        self.paint_card(card);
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
            self.palette
                .group_shadow
                .map(|color| BoxShadow::new([0.0, 2.0], 6.0, 0.0, color, false)),
        );
    }

    /// Emits a sanitized rounded/shadowed quad into `self.list` and records it to `self.chrome`.
    pub fn quad(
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
            *shadow.color_mut() = sanitize_color(shadow.color());
            shadow
        });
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

    /// Fills a logical rectangle with `color`.
    pub fn fill(&mut self, bounds: LogicalRect, color: Color) {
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
            self.palette.preview,
            BorderWidths::all(1.5),
            QuadPaint::default().with(|paint| {
                paint.border_color = self.palette.preview_border;
                paint.corners = Corners::all(4.0);
                paint.decoration = None;
            }),
            None,
        );
    }

    fn paint_drop_target(&mut self, overlay: &SolvedOverlay) {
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
            && let Some(marker) = strip.gap_bounds(index, 2.0, 2.0)
        {
            self.fill(marker, self.palette.preview_border);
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
                self.fill(visible, self.palette.preview_border);
            }
        }
        if clip.is_some() {
            self.list.push(DrawCmd::PopClip);
        }
        if let Some(chrome) = &mut self.chrome {
            chrome.clip = None;
        }
    }

    /// Paints one directional drop-guide compass button.
    pub fn paint_drop_guide_button(
        &mut self,
        zone: DropZone,
        draw_bounds: LogicalRect,
        active: bool,
        eligible: bool,
    ) {
        let button = rect(draw_bounds);
        let base_fill = if active {
            self.palette.guide_active_fill
        } else {
            self.palette.guide_fill
        };
        let base_border = if active {
            self.palette.guide_active_border
        } else {
            self.palette.guide_border
        };
        let base_cue = if active {
            self.palette.guide_active_cue
        } else {
            self.palette.guide_cue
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
            Some(BoxShadow::new(
                [0.0, 1.0],
                4.0,
                0.0,
                self.palette.guide_shadow,
                false,
            )),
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

    fn tab_control_fill(
        &self,
        key: Option<(NodeId, TabStripHit)>,
        active: bool,
    ) -> (Color, bool, bool) {
        let palette = self.palette;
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
            self.fill_framed(bounds, fill, self.palette.focus);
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
            || member.pinned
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
            bounds.y + (bounds.height - style.font_size * (16.0 / 13.0)).max(0.0) * 0.5,
        ];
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
        let clip_rect = rect(clip);
        let square = |slot: LogicalRect| {
            let size = slot.width().min(slot.height());
            Rect::new(
                (slot.center().x() - size * 0.5) as f32,
                (slot.center().y() - size * 0.5) as f32,
                size as f32,
                size as f32,
            )
        };
        if let Some(slot) = slots.leading.filter(|s| s.is_visible()) {
            let custom_icon = member
                .item
                .and_then(|item| self.titles.visuals.tabs.get(&item))
                .and_then(DockTabDecoration::icon)
                .cloned();
            let icon = custom_icon.or_else(|| member.pinned.then(|| PIN.clone()));
            if let Some(icon) = icon {
                // The outer clip preserves SVG stroke outsets in both paint and CPU damage.
                self.list
                    .push(DrawCmd::PushClip(ClipShape::rect(clip_rect)));
                self.icon(&icon, square(slot.layout_bounds), ink, clip_rect);
                self.list.push(DrawCmd::PopClip);
            }
        }
        if let Some(slot) = slots.status.filter(|s| s.is_visible()) {
            let dot = square(slot.layout_bounds);
            self.list
                .push(DrawCmd::PushClip(ClipShape::rect(clip_rect)));
            if let Some(chrome) = &mut self.chrome {
                chrome.clip = Some(clip_rect);
            }
            self.quad(
                dot,
                self.palette.dirty_indicator_for(fill),
                BorderWidths::default(),
                QuadPaint::default().with(|paint| paint.corners = Corners::all(dot.width * 0.5)),
                None,
            );
            if let Some(chrome) = &mut self.chrome {
                chrome.clip = None;
            }
            self.list.push(DrawCmd::PopClip);
        }
        let badge = member
            .item
            .and_then(|item| self.titles.visuals.tabs.get(&item))
            .and_then(DockTabDecoration::badge)
            .map(str::to_owned);
        if let Some(visible) = slots.text.visible_bounds {
            if let Some(badge) = badge {
                self.paint_text_with_badge(
                    member,
                    slots.text.layout_bounds,
                    visible,
                    &badge,
                    ink,
                    menu_row,
                );
            } else {
                self.label_with_ink(member, slots.text.layout_bounds, visible, ink, menu_row);
            }
        }
    }

    fn paint_text_with_badge(
        &mut self,
        member: &TabMemberInfo,
        text_bounds: LogicalRect,
        text_clip: LogicalRect,
        badge: &str,
        ink: Color,
        menu_row: bool,
    ) {
        let mut badge_style = self.titles.metrics.style();
        badge_style.font_size = (badge_style.font_size * 0.82).clamp(9.0, 18.0);
        badge_style.wrap = false;
        let key = self.titles.nodes.tooltip_node();
        let (bw, bh) = self.text.measure_intrinsic(
            key,
            badge,
            badge_style,
            fret_core::layout::AvailableSpace::MaxContent,
            self.scale,
        );
        let pad_x = 5.0 * self.titles.metrics.factor();
        let pill_w = (bw.ceil() + pad_x * 2.0).max(16.0);
        let pill_h = (bh.ceil() + 2.0)
            .min(text_bounds.height() as f32 - 4.0)
            .max(14.0);
        let gap = 6.0_f64;
        if text_bounds.width() <= f64::from(pill_w) + gap + 12.0 {
            self.label_with_ink(member, text_bounds, text_clip, ink, menu_row);
            return;
        }
        let rtl = self.titles.metrics.direction == LayoutDirection::Rtl;
        let label_w = text_bounds.width() - f64::from(pill_w) - gap;
        let (label_x, pill_x) = if rtl {
            (
                text_bounds.x() + f64::from(pill_w) + gap,
                text_bounds.x() as f32,
            )
        } else {
            (
                text_bounds.x(),
                (text_bounds.max().x() - f64::from(pill_w)) as f32,
            )
        };
        if let Ok(shrunk) =
            LogicalRect::new(label_x, text_bounds.y(), label_w, text_bounds.height())
            && let Some(shrunk_clip) = shrunk.intersect(text_clip)
        {
            self.label_with_ink(member, shrunk, shrunk_clip, ink, menu_row);
        }
        let pill_rect = Rect::new(
            pill_x,
            text_bounds.y() as f32 + ((text_bounds.height() as f32 - pill_h) * 0.5).max(0.0),
            pill_w,
            pill_h,
        );
        let clip_rect = rect(text_clip);
        if pill_rect.intersection(clip_rect).is_none() {
            return;
        }
        self.list
            .push(DrawCmd::PushClip(ClipShape::rect(clip_rect)));
        self.quad(
            pill_rect,
            self.palette.hover,
            BorderWidths::all(1.0),
            QuadPaint::default().with(|paint| {
                paint.border_color = self.palette.resolved_splitter();
                paint.corners = Corners::all(pill_h * 0.5);
            }),
            None,
        );
        let glyphs = self
            .text
            .shape_glyph_runs(key, badge, badge_style, Some(pill_w), self.scale);
        let origin = [
            pill_rect.x + ((pill_w - bw) * 0.5).max(pad_x * 0.5),
            pill_rect.y + ((pill_h - bh) * 0.5).max(0.0),
        ];
        if let Some(chrome) = &mut self.chrome {
            chrome.label(clip_rect, origin, sanitize_color(ink), glyphs);
        }
        self.list
            .push_glyph_run_at(glyphs, sanitize_color(ink), (origin[0], origin[1]));
        self.list.push(DrawCmd::PopClip);
    }

    /// Paints the active hover tooltip (for header actions or tabs) if `titles.tooltip_visible` is set.
    pub fn paint_tooltip(&mut self, surface: &SolvedSurface) {
        let Some((node, hit)) = self.titles.hover else {
            return;
        };
        let visuals = self.titles.visuals.clone();
        let (anchor, label, trailing) = match hit {
            TabStripHit::Action(id) => {
                let Some(anchor) = surface.header_action_bounds(node, id) else {
                    return;
                };
                let Some(SurfaceHit::TabStrip {
                    tabs_node,
                    hit: hit_at,
                    ..
                }) = surface.hit_test(anchor.center())
                else {
                    return;
                };
                if self.titles.hover != Some((tabs_node, hit_at)) {
                    return;
                }
                let Some(label) = visuals
                    .action(node, id)
                    .and_then(DockHeaderActionVisual::tooltip)
                    .filter(|s| !s.is_empty())
                else {
                    return;
                };
                let trailing = surface.strip(node).is_some_and(|strip| {
                    strip.trailing_actions.iter().any(|action| action.id == id)
                });
                (anchor, label, trailing)
            }
            TabStripHit::TabBody(TabKey::Item(item)) => {
                let Some(anchor) = surface.strip(node).and_then(|strip| {
                    strip
                        .tabs
                        .iter()
                        .find(|tab| tab.key == TabKey::Item(item))
                        .map(|tab| tab.visible_bounds)
                }) else {
                    return;
                };
                let Some(label) = visuals
                    .tabs
                    .get(&item)
                    .and_then(DockTabDecoration::tooltip)
                    .filter(|s| !s.is_empty())
                else {
                    return;
                };
                (anchor, label, false)
            }
            _ => return,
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
        let w = (width.ceil() + 20.0).min(work.width);
        let h = (height.ceil() + 12.0).min(work.height);
        if w <= 20.0 || h <= 12.0 {
            return;
        }
        let x = if trailing != rtl {
            anchor.x + anchor.width - w
        } else {
            anchor.x
        };
        let below = anchor.y + anchor.height + 5.0;
        let y = if below + h <= work.y + work.height {
            below
        } else {
            anchor.y - h - 5.0
        };
        let bounds = Rect::new(
            work.x + (x - work.x).clamp(0.0, work.width - w),
            work.y + (y - work.y).clamp(0.0, work.height - h),
            w,
            h,
        );
        self.quad(
            bounds,
            self.palette.tooltip_fill.unwrap_or(self.palette.selected),
            BorderWidths::all(1.0),
            QuadPaint::default().with(|paint| {
                paint.border_color = self.palette.guide_border;
                paint.corners = Corners::all(5.0);
                paint.decoration = None;
            }),
            Some(BoxShadow::new(
                [0.0, 2.0],
                5.0,
                0.0,
                self.palette.guide_shadow,
                false,
            )),
        );
        let ink = sanitize_color(self.palette.ink);
        let origin = [bounds.x + 10.0, bounds.y + 6.0];
        let glyphs = self
            .text
            .shape_glyph_runs(key, label, style, Some(w - 20.0), self.scale);
        let clip = shrink_rect(bounds, 2.0);
        if let Some(chrome) = &mut self.chrome {
            chrome.label(clip, origin, ink, glyphs);
        }
        self.list.push(DrawCmd::PushClip(ClipShape::rect(clip)));
        self.list
            .push_glyph_run_at(glyphs, ink, (origin[0], origin[1]));
        self.list.push(DrawCmd::PopClip);
    }

    /// Paints the optional floating drag pill near the pointer, clamped to `work_bounds`.
    pub fn paint_drag_pill(&mut self, work_bounds: LogicalRect) {
        let Some(pill) = self.drag_pill else {
            return;
        };
        let hint_suffix = match pill.hint {
            Some(DragHintKind::ReleaseToFloat) => " · Float",
            Some(DragHintKind::ReleaseToPopOut) => " · Pop Out",
            Some(DragHintKind::HoldShiftToFloat) => " · Shift: Float",
            Some(DragHintKind::HoldShiftToDock) => " · Shift: Dock",
            Some(DragHintKind::ReleaseShiftToFloat) => " · Release Shift: Float",
            Some(DragHintKind::AltToRedock) => " · Alt: Redock",
            Some(DragHintKind::DropRejected) => " · Blocked",
            _ => "",
        };
        let text = if hint_suffix.is_empty() {
            pill.label.clone()
        } else {
            format!("{}{}", pill.label, hint_suffix)
        };
        if text.is_empty() {
            return;
        }
        let key = self.titles.nodes.tooltip_node();
        let mut style = self.titles.metrics.style();
        style.wrap = false;
        style.text_overflow = fret_core::text::TextOverflow::Ellipsis;
        let (tw, th) = self.text.measure_intrinsic(
            key,
            text.as_str(),
            style,
            fret_core::layout::AvailableSpace::MaxContent,
            self.scale,
        );
        let work = rect(work_bounds);
        let w = (tw.ceil() + 20.0).min(work.width.max(40.0));
        let h = (th.ceil() + 10.0).min(work.height.max(24.0));
        let px = pill.position.x() as f32 + 14.0;
        let py = pill.position.y() as f32 + 16.0;
        let bounds = Rect::new(
            work.x + (px - work.x).clamp(4.0, (work.width - w - 4.0).max(4.0)),
            work.y + (py - work.y).clamp(4.0, (work.height - h - 4.0).max(4.0)),
            w,
            h,
        );
        let border = if pill.rejected {
            self.palette.resolved_dirty_indicator()
        } else {
            self.palette.guide_active_border
        };
        let fill = self.palette.tooltip_fill.unwrap_or(self.palette.guide_fill);
        self.quad(
            bounds,
            fill,
            BorderWidths::all(1.5),
            QuadPaint::default().with(|paint| {
                paint.border_color = border;
                paint.corners = Corners::all(6.0);
            }),
            Some(BoxShadow::new(
                [0.0, 4.0],
                12.0,
                0.0,
                self.palette.guide_shadow,
                false,
            )),
        );
        let ink = sanitize_color(self.palette.ink);
        let origin = [bounds.x + 10.0, bounds.y + 5.0];
        let glyphs = self.text.shape_glyph_runs(
            key,
            text.as_str(),
            style,
            Some((w - 20.0).max(1.0)),
            self.scale,
        );
        let clip = shrink_rect(bounds, 2.0);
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
            .and_then(DockHeaderActionVisual::icon)
            .unwrap_or_else(|| default_action_icon(action.id))
            .clone();
        self.centered_icon(
            action.bounds,
            &icon,
            self.palette.ink,
            16.0 * self.titles.metrics.factor(),
        );
    }

    fn control(&mut self, bounds: LogicalRect, icon: &Icon) {
        self.control_with_ink(bounds, icon, self.palette.ink);
    }

    fn control_with_ink(&mut self, bounds: LogicalRect, icon: &Icon, ink: Color) {
        self.centered_icon(bounds, icon, ink, 12.0 * self.titles.metrics.factor());
    }

    fn centered_icon(&mut self, bounds: LogicalRect, icon: &Icon, ink: Color, extent: f32) {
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

    fn icon(&mut self, icon: &Icon, bounds: Rect, ink: Color, clip: Rect) {
        let ink = sanitize_color(ink);
        if icon.paint_bounds(bounds, None).intersection(clip).is_some() {
            if let Some(chrome) = &mut self.chrome {
                chrome.icon(icon, bounds, ink, clip);
            }
            self.list.push_icon(icon, bounds, ink);
        }
    }

    fn paint_active_tab_indicator(&mut self, bounds: LogicalRect, inset: f64) {
        let height = self.palette.active_tab_indicator_height;
        let color = sanitize_color(self.palette.resolved_active_tab_indicator());
        if !height.is_finite()
            || height <= 0.0
            || color.a <= 0.0
            || bounds.width() <= 0.0
            || bounds.height() <= 0.0
        {
            return;
        }
        let height = f64::from(height).min(bounds.height() - inset);
        let y = match self.palette.active_tab_indicator_placement {
            DockTabIndicatorPlacement::Top => bounds.y() + inset,
            DockTabIndicatorPlacement::Bottom => bounds.max().y() - height,
        };
        if let Ok(indicator) = LogicalRect::new(bounds.x(), y, bounds.width(), height) {
            self.fill(indicator, color);
        }
    }
}

impl<E, F> DrawListDockPainter<'_, E, F>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache) -> Result<(), E>,
{
    /// Advances chrome pane order and delegates pane rendering to the caller callback.
    pub fn paint_content(&mut self, placement: PanePlacement) -> Result<(), E> {
        if let Some(chrome) = &mut self.chrome {
            chrome.advance_pane();
        }
        (self.pane)(placement, self.list, self.text)
    }

    /// Paints backdrop, surface tree/chrome/panes, optional tooltip, and optional drag pill.
    pub fn paint_dock_surface(&mut self, surface: &SolvedSurface) -> Result<(), E> {
        self.titles.card_bounds.clear();
        if let Some(color) = self.palette.resolved_canvas_backdrop() {
            self.fill(surface.layout().bounds, color);
        }
        crate::paint::paint_surface(surface, self)?;
        if self.titles.tooltip_visible {
            self.paint_tooltip(surface);
        }
        self.paint_drag_pill(surface.layout().bounds);
        Ok(())
    }
}

impl<E, F> DockPainter for DrawListDockPainter<'_, E, F>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache) -> Result<(), E>,
{
    type Error = E;

    fn paint_edge_dock(&mut self, _surface: SurfaceId, dock: &SolvedEdgeDock) -> Result<(), E> {
        let bounds = if dock.open {
            dock.bounds
        } else {
            dock.collapsed_strip_bounds.unwrap_or(dock.bounds)
        };
        if dock.open && dock.mode == EdgeDockMode::Island {
            let card = Card::new(rect(bounds), self.palette);
            let backdrop = self
                .palette
                .resolved_canvas_backdrop()
                .unwrap_or(self.palette.chrome);
            self.quad(
                card.bounds,
                Color::from_linear(backdrop.r, backdrop.g, backdrop.b, 1.0),
                Default::default(),
                QuadPaint::default().with(|paint| paint.corners = card.corners),
                None,
            );
        } else if !dock.open || (!self.cards() && self.palette.canvas_backdrop.is_none()) {
            self.fill(bounds, self.palette.chrome);
        }
        Ok(())
    }

    fn paint_edge_strip(
        &mut self,
        dock: &SolvedEdgeDock,
        strip: &crate::SolvedEdgeStrip,
    ) -> Result<(), E> {
        static UP: LazyLock<Icon> = LazyLock::new(|| line_icon("M5 15L12 8L19 15"));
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
                default_action_icon(icon),
                self.palette.resolved_active_tab_ink(),
                16.0 * self.titles.metrics.factor(),
            );
        }
        Ok(())
    }

    fn paint_floating_header(
        &mut self,
        frame: &SolvedFloating,
        title: &FloatingHeader,
    ) -> Result<(), E> {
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
    ) -> Result<(), E> {
        self.fill_framed(
            floating.outer_bounds,
            self.palette.chrome,
            if floating.is_frontmost {
                self.palette.guide_active_border
            } else {
                self.palette.guide_border
            },
        );
        self.fill(
            floating.title_bounds,
            if floating.is_frontmost {
                self.palette.selected
            } else {
                self.palette.chrome
            },
        );
        Ok(())
    }

    fn paint_tabs_chrome(
        &mut self,
        _surface: SurfaceId,
        tabs: &SolvedTabs,
        strip: Option<&SolvedTabStrip>,
    ) -> Result<(), E> {
        let palette = self.palette;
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
                    card.map_or(0.0, |c| f64::from(c.border.0[2])),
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

    fn paint_splitter(&mut self, _surface: SurfaceId, splitter: &SolvedSplitter) -> Result<(), E> {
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
                    band.width = hit.width.min(3.0);
                    band.x += (hit.width - band.width) * 0.5;
                }
                dockspace::Axis::Vertical => {
                    band.height = hit.height.min(3.0);
                    band.y += (hit.height - band.height) * 0.5;
                }
            }
            self.fill(splitter.hit_bounds, self.palette.chrome);
            self.quad(band, color, Default::default(), QuadPaint::default(), None);
        } else {
            self.fill(splitter.draw_bounds, self.palette.resolved_splitter());
        }
        Ok(())
    }

    fn paint_junction(&mut self, _surface: SurfaceId, junction: &SolvedJunction) -> Result<(), E> {
        if !junction.operable {
            return Ok(());
        }
        let hit = rect(junction.hit_bounds);
        let extent = hit.width.min(hit.height).clamp(2.0, 6.0);
        let dot = Rect::new(
            hit.x + (hit.width - extent) * 0.5,
            hit.y + (hit.height - extent) * 0.5,
            extent,
            extent,
        );
        self.quad(
            dot,
            self.palette.resolved_splitter(),
            BorderWidths::default(),
            QuadPaint::default().with(|paint| paint.corners = Corners::all(extent * 0.5)),
            None,
        );
        Ok(())
    }

    fn paint_pane(&mut self, placement: PanePlacement) -> Result<(), E> {
        if !self.cards() {
            return self.paint_content(placement);
        }
        let card = if let Some(&bounds) = self.titles.card_bounds.get(&placement.item()) {
            self.card(rect(bounds), Some(placement.item()))
        } else {
            let card = self.card(placement.layout_bounds(), Some(placement.item()));
            self.paint_card(card);
            card
        };
        self.list.push(DrawCmd::PushClip(card.clip()));
        let result = self.paint_content(placement);
        self.list.push(DrawCmd::PopClip);
        result
    }

    fn paint_overlay(&mut self, _surface: SurfaceId, overlay: &SolvedOverlay) -> Result<(), E> {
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

    fn paint_popup(&mut self, _surface: SurfaceId, popup: &SolvedOpenPopup) -> Result<(), E> {
        let palette = self.palette;
        self.fill_framed(popup.menu().bounds, palette.chrome, palette.guide_border);
        for row in &popup.menu().rows {
            if let Some(clip) = row.visible_bounds {
                let highlight = self
                    .titles
                    .highlight
                    .map_or(row.selected, |key| key == row.key);
                if highlight {
                    self.fill(clip, palette.selected);
                }
                if let Some(member) = popup.members().get(row.member_ordinal) {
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

/// Applies letterbox translation and clipping for a surface mapping around `paint`.
pub fn compose_surface<E>(
    list: &mut DrawList,
    mapping: SurfaceMapping,
    paint: impl FnOnce(&mut DrawList) -> Result<(), E>,
) -> Result<(), E> {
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

/// Appends one pane-local `DrawList` into `destination` at `pane`'s pixel-snapped origin and clip.
pub fn compose_pane(
    destination: &mut DrawList,
    source: &DrawList,
    pane: PanePlacement,
    place_slot: impl FnMut(u32) -> u32,
) -> Result<(), DrawListComposeError> {
    destination.push(DrawCmd::PushClip(ClipShape::host_rect(pane.clip())));
    let transform =
        Affine2d::translation([pane.layout_bounds().x, pane.layout_bounds().y]).matrix();
    let result =
        destination.append_remapped(source, Some((transform, SnapMode::Pixel)), place_slot);
    destination.push(DrawCmd::PopClip);
    result.map_err(|_| DrawListComposeError)
}
