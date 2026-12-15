use std::collections::BTreeMap;

use dockspace::{
    DropZone, LayoutDirection, LogicalRect, NodeId, SolvedEdgeDock, SolvedFloating, SolvedOverlay,
    SolvedSplitter, SolvedTabs, SurfaceId, TabGapIndicator, TabMemberInfo,
};
use fret_core::text::TextLayoutCache;
use fret_dockspace::dockspace_chrome::SolvedTabStrip;
use fret_dockspace::{DockPainter, PanePlacement, SolvedOpenPopup, TabLabelMeasurer, TabTextNodes};
use fret_render::{
    Affine2d, BorderWidths, BoxShadow, ClipShape, Color, Corners, DrawCmd, DrawList,
    QuadDecoration, QuadDecorationView, QuadPaint, Rect, SnapMode, SurfaceMapping,
};
use winit::window::Theme;

use super::super::{HostError, docking::chrome_text_style};
#[cfg(feature = "backend-cpu")]
use super::dock_damage::{ChromeFrame, ChromePaint};

#[derive(Clone, Copy, Debug)]
pub(super) struct DockPalette {
    pub(super) chrome: Color,
    pub(super) selected: Color,
    pub(super) ink: Color,
    pub(super) preview: Color,
    pub(super) preview_border: Color,
    pub(super) guide_fill: Color,
    pub(super) guide_border: Color,
    pub(super) guide_active_fill: Color,
    pub(super) guide_active_border: Color,
    pub(super) guide_cue: Color,
    pub(super) guide_active_cue: Color,
    pub(super) guide_shadow: Color,
}

impl DockPalette {
    pub(super) fn from_environment(theme: Option<Theme>, high_contrast: bool) -> Self {
        match (theme, high_contrast) {
            (Some(Theme::Light), false) => Self::light(),
            (Some(Theme::Light), true) => Self::high_contrast_light(),
            (_, true) => Self::high_contrast_dark(),
            (_, false) => Self::dark(),
        }
    }

    fn dark() -> Self {
        Self {
            chrome: Color::from_linear(0.035, 0.043, 0.053, 1.0),
            selected: Color::from_linear(0.069, 0.091, 0.116, 1.0),
            ink: Color::from_linear(0.88, 0.91, 0.94, 1.0),
            preview: Color::from_linear(0.065, 0.28, 0.66, 0.35),
            preview_border: Color::from_srgb8(96, 165, 250, 220),
            guide_fill: Color::from_srgb8(34, 38, 46, 236),
            guide_border: Color::from_srgb8(130, 146, 170, 225),
            guide_active_fill: Color::from_srgb8(44, 114, 214, 245),
            guide_active_border: Color::from_srgb8(191, 219, 254, 255),
            guide_cue: Color::from_srgb8(216, 226, 240, 240),
            guide_active_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_shadow: Color::from_srgb8(0, 0, 0, 72),
        }
    }

    fn light() -> Self {
        Self {
            chrome: Color::from_srgb8(223, 223, 227, 255),
            selected: Color::from_srgb8(244, 244, 246, 255),
            ink: Color::from_srgb8(27, 27, 30, 255),
            preview: Color::from_srgb8(37, 99, 209, 64),
            preview_border: Color::from_srgb8(37, 99, 209, 220),
            guide_fill: Color::from_srgb8(248, 249, 252, 242),
            guide_border: Color::from_srgb8(120, 128, 142, 230),
            guide_active_fill: Color::from_srgb8(37, 99, 209, 242),
            guide_active_border: Color::from_srgb8(25, 74, 167, 255),
            guide_cue: Color::from_srgb8(54, 62, 74, 240),
            guide_active_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_shadow: Color::from_srgb8(9, 9, 11, 56),
        }
    }

    fn high_contrast_dark() -> Self {
        Self {
            chrome: Color::from_srgb8(0, 0, 0, 255),
            selected: Color::from_srgb8(24, 24, 30, 255),
            ink: Color::from_srgb8(255, 255, 255, 255),
            preview: Color::from_srgb8(56, 189, 248, 96),
            preview_border: Color::from_srgb8(255, 255, 255, 255),
            guide_fill: Color::from_srgb8(12, 12, 16, 250),
            guide_border: Color::from_srgb8(255, 255, 255, 255),
            guide_active_fill: Color::from_srgb8(0, 122, 255, 255),
            guide_active_border: Color::from_srgb8(255, 255, 255, 255),
            guide_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_active_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_shadow: Color::from_srgb8(0, 0, 0, 120),
        }
    }

    fn high_contrast_light() -> Self {
        Self {
            chrome: Color::from_srgb8(255, 255, 255, 255),
            selected: Color::from_srgb8(232, 236, 242, 255),
            ink: Color::from_srgb8(0, 0, 0, 255),
            preview: Color::from_srgb8(0, 59, 153, 72),
            preview_border: Color::from_srgb8(0, 0, 0, 255),
            guide_fill: Color::from_srgb8(255, 255, 255, 250),
            guide_border: Color::from_srgb8(0, 0, 0, 255),
            guide_active_fill: Color::from_srgb8(0, 59, 153, 255),
            guide_active_border: Color::from_srgb8(0, 0, 0, 255),
            guide_cue: Color::from_srgb8(0, 0, 0, 255),
            guide_active_cue: Color::from_srgb8(255, 255, 255, 255),
            guide_shadow: Color::from_srgb8(0, 0, 0, 72),
        }
    }
}

pub(super) struct Painter<'a, F> {
    pub(super) list: &'a mut DrawList,
    pub(super) text: &'a mut TextLayoutCache,
    pub(super) titles: &'a mut TabTextNodes,
    pub(super) strips: &'a BTreeMap<NodeId, SolvedTabStrip>,
    pub(super) floating: &'a [SolvedFloating],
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
    Color::from_linear(
        color.r,
        color.g,
        color.b,
        (color.a * factor).clamp(0.0, 1.0),
    )
}

fn tab_gap_marker(strip: &SolvedTabStrip, index: usize) -> Option<LogicalRect> {
    let viewport = strip.viewport;
    let leading = |bounds: LogicalRect| match strip.direction {
        LayoutDirection::Ltr => bounds.x(),
        LayoutDirection::Rtl => bounds.max().x(),
    };
    let trailing = |bounds: LogicalRect| match strip.direction {
        LayoutDirection::Ltr => bounds.max().x(),
        LayoutDirection::Rtl => bounds.x(),
    };
    let edge = strip
        .tabs
        .iter()
        .find(|tab| tab.ordinal >= index)
        .map(|tab| leading(tab.visible_bounds))
        .or_else(|| strip.tabs.last().map(|tab| trailing(tab.visible_bounds)))
        .unwrap_or_else(|| leading(viewport));
    let width = 2.0_f64.min(viewport.width());
    let height = viewport.height() - 4.0;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let end = (viewport.max().x() - width).max(viewport.x());
    let x = (edge - width * 0.5).clamp(viewport.x(), end);
    LogicalRect::new(x, viewport.y() + 2.0, width, height).ok()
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

impl<F> Painter<'_, F> {
    fn quad(
        &mut self,
        bounds: Rect,
        color: Color,
        border: BorderWidths,
        mut paint: QuadPaint,
        shadow: Option<BoxShadow>,
    ) {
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
            paint.decoration = Some(self.list.push_decoration_view(QuadDecorationView {
                shadows: std::slice::from_ref(&shadow),
                ..QuadDecoration::default().as_view()
            }));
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
            QuadPaint {
                border_color: border,
                corners: Corners::all(4.0),
                decoration: None,
            },
            None,
        );
    }

    fn fill_preview(&mut self, bounds: LogicalRect) {
        self.quad(
            rect(bounds),
            self.palette.preview,
            BorderWidths::all(1.5),
            QuadPaint {
                border_color: self.palette.preview_border,
                corners: Corners::all(4.0),
                decoration: None,
            },
            None,
        );
    }

    fn paint_drop_target(&mut self, overlay: &SolvedOverlay) {
        let clip = overlay.target_floating.and_then(|target| {
            self.floating
                .iter()
                .find(|frame| frame.id == target)
                .map(|frame| frame.clip_bounds)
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
            && let Some(marker) = tab_gap_marker(strip, index)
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
            QuadPaint {
                border_color,
                corners: Corners::all(6.0),
                decoration: None,
            },
            Some(BoxShadow {
                offset: [0.0, 1.0],
                blur: 4.0,
                spread: 0.0,
                color: self.palette.guide_shadow,
                inset: false,
            }),
        );

        let (cue_rect, emphasis_rect) = describe_guide_cue(zone, button);
        self.quad(
            cue_rect,
            Color::TRANSPARENT,
            BorderWidths::all(1.0),
            QuadPaint {
                border_color: cue_color,
                corners: Corners::all(2.0),
                decoration: None,
            },
            None,
        );
        self.quad(
            emphasis_rect,
            cue_color,
            BorderWidths::default(),
            QuadPaint {
                border_color: Color::TRANSPARENT,
                corners: Corners::all(1.0),
                decoration: None,
            },
            None,
        );
    }

    fn label(&mut self, member: &TabMemberInfo, bounds: LogicalRect, clip: LogicalRect) {
        let mut measurer =
            TabLabelMeasurer::new(self.text, self.titles, chrome_text_style(), self.scale);
        let bounds = rect(bounds);
        let glyphs = measurer.glyphs_with_width(member, Some(bounds.width));
        let origin = [bounds.x, bounds.y + (bounds.height - 16.0).max(0.0) * 0.5];
        #[cfg(feature = "backend-cpu")]
        if let Some(chrome) = &mut self.chrome {
            chrome.label(rect(clip), origin, self.palette.ink, glyphs);
        }
        self.list
            .push(DrawCmd::PushClip(ClipShape::rect(rect(clip))));
        self.list
            .push_glyph_run_at(glyphs, self.palette.ink, (origin[0], origin[1]));
        self.list.push(DrawCmd::PopClip);
    }

    fn control(&mut self, bounds: LogicalRect, icon: &fret_render::Icon) {
        let bounds = rect(bounds);
        let size = bounds.width.min(bounds.height).min(12.0);
        let bounds = Rect::new(
            bounds.x + (bounds.width - size) * 0.5,
            bounds.y + (bounds.height - size) * 0.5,
            size,
            size,
        );
        #[cfg(feature = "backend-cpu")]
        if let Some(chrome) = &mut self.chrome {
            chrome.draw(bounds, ChromePaint::Icon(icon.id(), self.palette.ink));
        }
        self.list.push_icon(icon, bounds, self.palette.ink);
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
        self.fill(bounds, self.palette.chrome);
        Ok(())
    }

    fn paint_floating_frame(
        &mut self,
        _surface: SurfaceId,
        floating: &SolvedFloating,
    ) -> Result<(), HostError> {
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
    ) -> Result<(), HostError> {
        let palette = self.palette;
        self.fill(tabs.bounds, palette.chrome);
        let Some(strip) = strip else {
            return Ok(());
        };
        self.fill(strip.header_bounds, palette.chrome);
        for tab in &strip.tabs {
            if tab.selected {
                self.fill(tab.visible_bounds, palette.selected);
            }
            if tab.text_bounds.width() > 0.0
                && let Some(member) = tabs.members.iter().find(|m| m.key == tab.key)
            {
                self.label(member, tab.text_layout_bounds, tab.text_bounds);
            }
            if let Some(close) = tab.close_bounds {
                self.control(close, &CLOSE);
            }
        }
        if let Some(bounds) = strip.scroll_backward {
            self.fill(bounds, palette.chrome);
            self.control(bounds, &LEFT);
        }
        if let Some(bounds) = strip.scroll_forward {
            self.fill(bounds, palette.chrome);
            self.control(bounds, &RIGHT);
        }
        if let Some(bounds) = strip.overflow_menu {
            self.fill(bounds, palette.chrome);
            self.control(bounds, &MENU);
        }
        Ok(())
    }

    fn paint_splitter(
        &mut self,
        _surface: SurfaceId,
        splitter: &SolvedSplitter,
    ) -> Result<(), HostError> {
        self.fill(splitter.draw_bounds, self.palette.chrome);
        Ok(())
    }

    fn paint_pane(&mut self, placement: PanePlacement) -> Result<(), HostError> {
        #[cfg(feature = "backend-cpu")]
        if let Some(chrome) = &mut self.chrome {
            chrome.advance_pane();
        }
        (self.pane)(placement, self.list, self.text)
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
        let palette = self.palette;
        self.fill_framed(popup.menu.bounds, palette.chrome, palette.guide_border);
        for row in &popup.menu.rows {
            if let Some(clip) = row.visible_bounds {
                if row.selected {
                    self.fill(clip, palette.selected);
                }
                if let Some(member) = popup.members.iter().find(|m| m.key == row.key) {
                    self.label(member, row.bounds, clip);
                }
            }
        }
        Ok(())
    }
}

fn line_icon(path: &'static str) -> fret_render::Icon {
    fret_render::Icon::new([fret_render::IconPath::new(
        path,
        fret_render::IconStyle::Stroke { width: 2.0 },
    )])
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

#[cfg(test)]
#[test]
fn dock_focus_rings_stay_out_of_the_neighbor_and_tab_header() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::{DamageRegion, font_resolver};

    const SIZE: [u32; 2] = [64, 64];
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
    let mut ring = QuadDecoration::default();
    ring.ring_color = Color::WHITE;
    ring.ring_width = 3.0;
    ring.ring_offset = 1.0;
    let decoration = focus.push_decoration(&ring);
    focus.push_quad(
        control,
        Color::BLACK,
        Default::default(),
        1.0,
        QuadPaint {
            decoration: Some(decoration),
            ..Default::default()
        },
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

    let check = |pixels: &[u8]| {
        let at = |x: usize, y: usize| -> &[u8] { &pixels[(y * 64 + x) * 4..][..4] };
        for y in 6..12 {
            for x in 8..32 {
                assert_eq!(at(x, y), [36, 54, 95, 255], "header at {x},{y}");
            }
        }
        for y in 12..36 {
            for x in 32..56 {
                assert_eq!(at(x, y), [48, 85, 61, 255], "neighbor at {x},{y}");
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
    let mut cpu = vec![0; 64 * 64 * 4];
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
    check(&cpu);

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
        check(&gpu);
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
    let mut titles = TabTextNodes::new();
    let solved = DockChromeState::new()
        .solve_frame(
            &mut dock,
            surface,
            LogicalRect::new(0.0, 0.0, 280.0, 180.0).unwrap(),
            LayoutDirection::Rtl,
            &StaticMetrics::default(),
            &mut TabLabelMeasurer::new(&mut text, &mut titles, chrome_text_style(), 1.0),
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
        target_floating: Some(floating),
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
        floating: &solved.layout().contained,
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
    let mut titles = TabTextNodes::new();
    for (item, title) in [(scene, "Scene"), (console, "Console"), (preview, "Preview")] {
        titles.set_title(item, title);
    }
    let mut chrome = DockChromeState::new();
    let metrics = StaticMetrics::default();
    let solved = {
        let mut measurer =
            TabLabelMeasurer::new(&mut text, &mut titles, chrome_text_style(), mapping.scale());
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
                floating: &solved.layout().contained,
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
    let mut titles = TabTextNodes::new();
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
            floating: &[],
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
