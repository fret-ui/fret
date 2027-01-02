#![allow(unused_imports)]
use std::collections::BTreeMap;

use dockspace::{
    DropZone, LayoutDirection, LogicalRect, NodeId, SolvedEdgeDock, SolvedFloating, SolvedOverlay,
    SolvedSplitter, SolvedTabs, SurfaceId, TabGapIndicator, TabMemberInfo,
};
use fret_core::text::TextLayoutCache;
use fret_dockspace::dockspace_chrome::{
    HeaderActionId, SolvedContentSlots, SolvedHeaderAction, SolvedTabStrip, TabStripHit,
};
use fret_dockspace::{DockPainter, PanePlacement, SolvedOpenPopup, TabLabelMeasurer};
use fret_render::{
    Affine2d, BorderWidths, BoxShadow, ClipShape, Color, Corners, DrawCmd, DrawList,
    QuadDecorationView, QuadPaint, Rect, SnapMode, SurfaceMapping,
};

use super::super::super::docking::DockTitles;
use super::super::super::{DockTabIndicatorPlacement, HostError};
#[cfg(feature = "backend-cpu")]
use super::super::dock_damage::{ChromeFrame, ChromePaint};
use super::{DockPalette, compose_pane, compose_surface, paint_window};
use fret_dockspace::sanitize_color;

fn rect(bounds: LogicalRect) -> Rect {
    Rect::new(
        bounds.x() as f32,
        bounds.y() as f32,
        bounds.width() as f32,
        bounds.height() as f32,
    )
}

fn line_icon(path: &'static str) -> fret_render::Icon {
    fret_render::Icon::new([fret_render::IconPath::new(
        path,
        fret_render::IconStyle::Stroke { width: 2.0 },
    )])
}

struct Painter<'a, F> {
    list: &'a mut DrawList,
    text: &'a mut TextLayoutCache,
    titles: &'a mut DockTitles,
    strips: &'a BTreeMap<NodeId, SolvedTabStrip>,
    layout: Option<&'a dockspace::SurfaceLayout>,
    scale: f32,
    palette: DockPalette,
    pane: F,
    #[cfg(feature = "backend-cpu")]
    chrome: Option<&'a mut ChromeFrame>,
}

impl<'a, F> Painter<'a, F>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache) -> Result<(), HostError>,
{
    fn inner(&mut self) -> fret_dockspace::DrawListDockPainter<'_, HostError, &mut F> {
        let p = fret_dockspace::DrawListDockPainter::new(
            self.list,
            self.text,
            self.titles,
            self.strips,
            self.layout,
            self.scale,
            self.palette,
            &mut self.pane,
        );
        #[cfg(feature = "backend-cpu")]
        let p = p.with_chrome_damage(self.chrome.as_deref_mut());
        p
    }

    fn paint_group_card(&mut self, bounds: Rect, item: Option<dockspace::ItemId>) {
        self.inner().paint_group_card(bounds, item);
    }

    fn paint_drop_guide_button(
        &mut self,
        zone: DropZone,
        draw_bounds: LogicalRect,
        active: bool,
        eligible: bool,
    ) {
        self.inner()
            .paint_drop_guide_button(zone, draw_bounds, active, eligible);
    }
}

impl<F> DockPainter for Painter<'_, F>
where
    F: FnMut(PanePlacement, &mut DrawList, &mut TextLayoutCache) -> Result<(), HostError>,
{
    type Error = HostError;
    fn paint_edge_dock(&mut self, s: SurfaceId, d: &SolvedEdgeDock) -> Result<(), HostError> {
        self.inner().paint_edge_dock(s, d)
    }
    fn paint_edge_strip(
        &mut self,
        d: &SolvedEdgeDock,
        s: &fret_dockspace::SolvedEdgeStrip,
    ) -> Result<(), HostError> {
        self.inner().paint_edge_strip(d, s)
    }
    fn paint_floating_header(
        &mut self,
        f: &SolvedFloating,
        t: &fret_dockspace::surface::FloatingHeader,
    ) -> Result<(), HostError> {
        self.inner().paint_floating_header(f, t)
    }
    fn paint_floating_frame(&mut self, s: SurfaceId, f: &SolvedFloating) -> Result<(), HostError> {
        self.inner().paint_floating_frame(s, f)
    }
    fn paint_tabs_chrome(
        &mut self,
        s: SurfaceId,
        t: &SolvedTabs,
        st: Option<&SolvedTabStrip>,
    ) -> Result<(), HostError> {
        self.inner().paint_tabs_chrome(s, t, st)
    }
    fn paint_splitter(&mut self, s: SurfaceId, sp: &SolvedSplitter) -> Result<(), HostError> {
        self.inner().paint_splitter(s, sp)
    }
    fn paint_junction(
        &mut self,
        s: SurfaceId,
        j: &dockspace::SolvedJunction,
    ) -> Result<(), HostError> {
        self.inner().paint_junction(s, j)
    }
    fn paint_pane(&mut self, p: PanePlacement) -> Result<(), HostError> {
        self.inner().paint_pane(p)
    }
    fn paint_overlay(&mut self, s: SurfaceId, o: &SolvedOverlay) -> Result<(), HostError> {
        self.inner().paint_overlay(s, o)
    }
    fn paint_popup(&mut self, s: SurfaceId, p: &SolvedOpenPopup) -> Result<(), HostError> {
        self.inner().paint_popup(s, p)
    }
}

#[test]
fn dock_overflow_renders_decorations_and_close_on_both_edges() {
    use super::super::super::DockTabDecoration;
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
        let row = &popup.menu().rows[0];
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
                CpuTarget::new(
                    &mut pixels,
                    width,
                    height,
                    width as usize * 4,
                    CpuPixelFormat::Rgba8Srgb,
                    scale,
                ),
                fret_render::DamageRegion::FULL,
                &text,
            )
            .unwrap();
        let px = |v: f64| (v * f64::from(scale)) as usize;
        let pixel = |x: usize, y: usize| &pixels[(y * width as usize + x) * 4..][..4];
        let close = row.close_bounds().unwrap();
        let edge = pixel(px(close.x() + 1.), px(close.y() + 1.));
        assert_ne!(edge, pixel(px(row.bounds.x() + 1.), px(close.y() + 1.)));
        let plain = popup.menu().rows[1].slots.text.layout_bounds;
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
    use super::super::super::DockTabDecoration;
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
        let mut palette = DockPalette::dark();
        palette.ink = Color::WHITE;
        palette.hover = Color::from_srgb8(40, 60, 80, 255);
        palette.pressed = Color::from_srgb8(10, 30, 50, 255);
        palette.focus = Color::from_srgb8(0, 255, 0, 255);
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
                    CpuTarget::new(
                        &mut pixels,
                        SIZE[0],
                        SIZE[1],
                        SIZE[0] as usize * 4,
                        CpuPixelFormat::Rgba8Srgb,
                        1.,
                    ),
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
        let press =
            DockPointerButton::new(Default::default(), PointerId::Mouse, PointerButton::Primary);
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
    let pane = PanePlacement::new(
        SurfaceId::const_new::<1>(),
        dockspace::ItemId::const_new::<1>(),
        pane_bounds,
        pane_bounds,
    );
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
        let placement = PanePlacement::new(pane.surface(), pane.item(), bounds, bounds);
        let card = Rect::new(x, 6., 24., 30.);
        if tabbed {
            titles.card_bounds.insert(
                pane.item(),
                LogicalRect::new(x.into(), 6., 24., 30.).unwrap(),
            );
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
            painter.paint_group_card(card, None);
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
            CpuTarget::new(
                &mut cpu,
                SIZE[0],
                SIZE[1],
                SIZE[0] as usize * 4,
                CpuPixelFormat::Rgba8Srgb,
                1.0,
            ),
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
            texture_binding_view_dimension: None,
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
                super::super::super::DockMetrics::default().style(),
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
            super::super::super::DockMetrics::default().style(),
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
                    let [red, green, blue] = pane_ink(pane.item());
                    let mut source = DrawList::new();
                    source.push_quad(
                        Rect::new(
                            0.0,
                            0.0,
                            pane.layout_bounds().width,
                            pane.layout_bounds().height,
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
            CpuTarget::new(
                &mut pixels,
                width,
                height,
                stride,
                Default::default(),
                mapping.scale(),
            ),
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
        let point = [pane.layout_bounds().x + 20.0, pane.layout_bounds().y + 20.0];
        let [x, y] = mapping.physical_point(point);
        let [red, green, blue] = pane_ink(pane.item());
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
            CpuTarget::new(
                &mut pixels,
                size[0],
                size[1],
                stride,
                Default::default(),
                1.0,
            ),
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
    let mut palette = DockPalette::dark();
    palette.chrome = Color::from_srgb8(34, 38, 46, 255);
    palette.splitter = Some(Color::from_srgb8(50, 56, 68, 255));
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
                CpuTarget::new(
                    &mut pixels,
                    WIDTH,
                    HEIGHT,
                    WIDTH as usize * 4,
                    CpuPixelFormat::Rgba8Srgb,
                    1.,
                ),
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

    use super::super::{super::SurfaceCoordinates, dock_damage::DockDamage};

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
            super::super::super::DockMetrics::default().style(),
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
            CpuTarget::new(
                &mut pixels,
                SIZE[0],
                SIZE[1],
                SIZE[0] as usize * 4,
                CpuPixelFormat::Rgba8Srgb,
                1.0,
            ),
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
    let mut palette = DockPalette::dark();
    palette.tab_font_family = Some("Noto Sans");
    palette.tab_font_weight = Some(700);
    palette.tab_font_size = Some(16.);
    palette.active_tab_indicator = Some(teal);
    palette.active_tab_indicator_height = 3.;
    palette.active_tab_indicator_placement = DockTabIndicatorPlacement::Bottom;
    palette.dirty_indicator_size = 10.;
    palette.dirty_indicator = Some(Color::from_srgb8(255, 184, 76, 255));
    palette.active_group_border = Some(Color::from_srgb8(55, 186, 171, 255));
    palette.group_border = Some(Color::from_srgb8(91, 104, 121, 255));
    palette.group_corner_radius = 9.;
    palette.group_border_width = 2.;
    palette.group_shadow = Some(Color::from_srgb8(0, 0, 0, 180));
    palette.canvas_backdrop = Some(Color::from_srgb8(35, 43, 55, 255));
    palette.splitter_hover = Some(Color::from_srgb8(115, 177, 255, 255));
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
        &mut super::Painter::new(
            &mut list,
            &mut host.text,
            titles,
            frame.strips(),
            Some(frame.layout()),
            1.,
            palette,
            |placement: PanePlacement, list: &mut DrawList, _: &mut TextLayoutCache| {
                list.push_quad(
                    placement.layout_bounds(),
                    Color::from_srgb8(28, 34, 44, 255),
                    Default::default(),
                    1.,
                    Default::default(),
                );
                Ok(())
            },
        ),
    )
    .unwrap();
    let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
    CpuUiRenderer::new()
        .render(
            &list,
            CpuTarget::new(
                &mut pixels,
                WIDTH,
                HEIGHT,
                WIDTH as usize * 4,
                CpuPixelFormat::Rgba8Srgb,
                1.,
            ),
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
    use super::super::{super::SurfaceCoordinates, dock_damage::DockDamage};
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
