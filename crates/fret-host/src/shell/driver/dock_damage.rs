use std::{collections::HashMap, ops::Range};

use dockspace::ItemId;
use fret_dockspace::PanePlacement;
use fret_render::{
    BorderWidths, BoxShadow, Color, DamageRegion, DrawCmd, DrawList, FontScope, IconId,
    PositionedGlyph, QuadPaint, Rect, SurfaceMapping,
};

use super::super::SurfacePaintIdentity;

#[derive(Default)]
pub(in crate::session) struct DockDamage {
    previous: DockFrame,
    current: DockFrame,
    valid: bool,
    damage: DamageRegion,
}

#[derive(Default)]
struct DockFrame {
    panes: HashMap<ItemId, PaneFrame>,
    chrome: ChromeFrame,
    fonts: Option<FontScope>,
}

struct PaneFrame {
    pane: PanePlacement,
    order: usize,
    identity: SurfacePaintIdentity,
    revision: u64,
    has_focus_ring: bool,
}

impl DockDamage {
    pub(super) fn begin(&mut self, same_mapping: bool, fonts: FontScope) {
        self.damage = if std::mem::take(&mut self.valid)
            && same_mapping
            && self.previous.fonts == Some(fonts)
        {
            DamageRegion::EMPTY
        } else {
            DamageRegion::FULL
        };
        self.current.panes.clear();
        self.current.chrome.clear();
        self.current.fonts = Some(fonts);
    }

    pub(super) fn chrome(&mut self) -> &mut ChromeFrame {
        &mut self.current.chrome
    }

    pub(super) fn finish_fonts(&mut self, fonts: FontScope) {
        if self.current.fonts.replace(fonts) != Some(fonts) {
            self.damage = DamageRegion::FULL;
        }
    }

    pub(super) fn pane(
        &mut self,
        pane: PanePlacement,
        identity: SurfacePaintIdentity,
        before: u64,
        list: &DrawList,
        local_damage: DamageRegion,
    ) {
        let order = self.current.panes.len();
        let revision = list.revision();
        let old = self.previous.panes.get(&pane.item);
        let has_focus_ring = old
            .filter(|old| old.identity == identity && old.revision == revision)
            .map_or_else(|| has_focus_ring(list), |old| old.has_focus_ring);
        let complete = old.is_none_or(|old| {
            old.pane != pane
                || old.order != order
                || old.identity != identity
                || old.revision != before
        });
        // Focus ring ink can escape the pane clip after snapping and transforms.
        if (has_focus_ring || old.is_some_and(|old| old.has_focus_ring))
            && (complete || revision != before || !local_damage.is_empty())
        {
            self.damage = DamageRegion::FULL;
        } else if complete || local_damage.is_full() {
            if complete && let Some(old) = old {
                self.damage.add(old.pane.clip);
            }
            self.damage.add(pane.clip);
        } else {
            for mut rect in local_damage.iter() {
                rect.x += pane.layout_bounds.x;
                rect.y += pane.layout_bounds.y;
                if let Some(rect) = rect.intersection(pane.clip) {
                    self.damage.add(rect);
                }
            }
        }
        self.current.panes.insert(
            pane.item,
            PaneFrame {
                pane,
                order,
                identity,
                revision,
                has_focus_ring,
            },
        );
    }

    pub(super) fn finish(&self, mapping: SurfaceMapping) -> DamageRegion {
        if self.damage.is_full() {
            return DamageRegion::FULL;
        }
        let mut damage = self.damage;
        for (item, old) in &self.previous.panes {
            if !self.current.panes.contains_key(item) {
                if old.has_focus_ring {
                    return DamageRegion::FULL;
                }
                damage.add(old.pane.clip);
            }
        }
        self.previous
            .chrome
            .accumulate(&self.current.chrome, &mut damage);

        let size = mapping.logical_size();
        let clip = mapping
            .letterbox_clip()
            .unwrap_or(Rect::new(0.0, 0.0, size[0], size[1]));
        let [x, y] = mapping
            .physical_point([0.0, 0.0])
            .map(|px| px / mapping.scale());
        // Extraction snaps in pane coordinates. Compositing can shift the snap grid.
        let pad = 1.0 / mapping.scale();
        let mut window = DamageRegion::EMPTY;
        for rect in damage.iter() {
            let padded = Rect::new(
                rect.x - pad,
                rect.y - pad,
                rect.width + 2.0 * pad,
                rect.height + 2.0 * pad,
            );
            if let Some(mut rect) = padded.intersection(clip) {
                rect.x += x;
                rect.y += y;
                window.add(rect);
            }
        }
        window
    }

    pub(super) fn commit(&mut self) {
        std::mem::swap(&mut self.previous, &mut self.current);
        self.valid = true;
    }
}

fn has_focus_ring(list: &DrawList) -> bool {
    list.commands().iter().any(|command| match *command {
        DrawCmd::SdfQuad {
            paint: Some(paint),
            opacity,
            ..
        } if opacity > 0.0 => list
            .quad_paint(paint)
            .and_then(|paint| paint.decoration)
            .and_then(|id| list.decoration(id))
            .is_some_and(|decoration| decoration.ring_width > 0.0 && decoration.ring_color.a > 0.0),
        _ => false,
    })
}

#[derive(Default)]
pub(super) struct ChromeFrame {
    draws: Vec<ChromeDraw>,
    glyphs: Vec<PositionedGlyph>,
    pane_count: usize,
    pub(super) clip: Option<Rect>,
}

#[derive(PartialEq)]
struct ChromeDraw {
    bounds: Rect,
    clip: Option<Rect>,
    pane_count: usize,
    paint: ChromePaint,
}

#[derive(PartialEq)]
pub(super) enum ChromePaint {
    Quad(Rect, Color, BorderWidths, QuadPaint, Option<BoxShadow>),
    Label([f32; 2], Color, Range<usize>),
    Icon(IconId, Color, Rect),
}

impl ChromeFrame {
    fn clear(&mut self) {
        self.draws.clear();
        self.glyphs.clear();
        self.pane_count = 0;
        self.clip = None;
    }

    pub(super) fn advance_pane(&mut self) {
        self.pane_count += 1;
    }

    pub(super) fn draw(&mut self, bounds: Rect, paint: ChromePaint) {
        self.draws.push(ChromeDraw {
            bounds,
            clip: self.clip,
            pane_count: self.pane_count,
            paint,
        });
    }

    pub(super) fn icon(&mut self, icon: &fret_render::Icon, bounds: Rect, ink: Color, clip: Rect) {
        if let Some(visible) = icon.paint_bounds(bounds, None).intersection(clip) {
            self.draw(visible, ChromePaint::Icon(icon.id(), ink, bounds));
        }
    }

    pub(super) fn label(
        &mut self,
        bounds: Rect,
        origin: [f32; 2],
        color: Color,
        glyphs: &[PositionedGlyph],
    ) {
        let start = self.glyphs.len();
        self.glyphs.extend_from_slice(glyphs);
        self.draw(
            bounds,
            ChromePaint::Label(origin, color, start..self.glyphs.len()),
        );
    }

    fn accumulate(&self, next: &Self, damage: &mut DamageRegion) {
        let same = |old: &ChromeDraw, new: &ChromeDraw| {
            old.bounds == new.bounds
                && old.clip == new.clip
                && old.pane_count == new.pane_count
                && match (&old.paint, &new.paint) {
                    (ChromePaint::Label(a, ac, ar), ChromePaint::Label(b, bc, br)) => {
                        a == b && ac == bc && self.glyphs[ar.clone()] == next.glyphs[br.clone()]
                    }
                    (a, b) => a == b,
                }
        };
        // Inserting a dot or removing an icon shifts later draw indices. Keep the
        // unchanged suffix (including other cards) out of the damage region.
        let suffix = if self.draws.len() != next.draws.len() {
            self.draws
                .iter()
                .rev()
                .zip(next.draws.iter().rev())
                .take_while(|(a, b)| same(a, b))
                .count()
        } else {
            0
        };
        let old_draws = &self.draws[..self.draws.len() - suffix];
        let new_draws = &next.draws[..next.draws.len() - suffix];
        for index in 0..old_draws.len().max(new_draws.len()) {
            let old = old_draws.get(index);
            let new = new_draws.get(index);
            if old.zip(new).is_some_and(|(a, b)| same(a, b)) {
                continue;
            }
            for draw in old.into_iter().chain(new) {
                if let Some(bounds) = draw.bounds.intersection(draw.clip.unwrap_or(draw.bounds)) {
                    damage.add(bounds);
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn partial_dock_frames_match_full_replay_after_pane_and_chrome_changes() {
    use fret_core::{NodeKind, NodeStyle, UiScalePolicy, UiScaleSnap, UiTree};
    use fret_cpu::{CpuTarget, CpuUiRenderer};
    use fret_render::{QuadDecoration, font_resolver};

    use super::dock_paint::{compose_pane, compose_surface};
    use crate::SurfaceId;

    let [width, height] = [160, 128];
    let mapping = UiScalePolicy::ContainAspect {
        reference: [128.0, 72.0],
    }
    .resolve(
        [width as f32, height as f32],
        1.0,
        1.0,
        UiScaleSnap::Continuous,
        Default::default(),
    );
    assert_eq!(mapping.scale(), 1.25);
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let identity = (SurfaceId::ROOT, tree.id(), root);
    let mut pane = PanePlacement {
        surface: dockspace::SurfaceId::const_new::<1>(),
        item: ItemId::try_new(1).unwrap(),
        layout_bounds: Rect::new(13.2, 15.7, 36.0, 24.0),
        clip: Rect::new(16.0, 16.0, 32.0, 21.0),
    };
    let base = Rect::new(0.0, 0.0, 36.0, 24.0);
    let highlight = Rect::new(1.0, 4.0, 9.0, 4.0);
    let chrome_quad = Rect::new(10.0, 5.0, 40.0, 8.0);
    let mut source = DrawList::new();
    let mut composed = DrawList::new();
    let mut damage = DockDamage::default();
    let mut renderer = CpuUiRenderer::new();
    let mut actual = vec![0; (width * height * 4) as usize];
    let mut full = actual.clone();
    let fonts = font_resolver(|_| None);
    let mut render = |list: &DrawList, pixels: &mut [u8], region| {
        renderer
            .render(
                list,
                CpuTarget {
                    pixels,
                    width,
                    height,
                    stride: (width * 4) as usize,
                    format: Default::default(),
                    scale_factor: mapping.scale(),
                },
                region,
                &fonts,
            )
            .unwrap()
            .pixels_touched
    };
    let ink = Color::from_srgb8(46, 110, 143, 255);
    let accent = Color::from_srgb8(230, 143, 34, 255);
    let border = BorderWidths::default();
    let paint = QuadPaint::default();
    let edge = ["M0 0V24", "M24 0V24"].map(|path| {
        fret_render::Icon::new([fret_render::IconPath::new(
            path,
            fret_render::IconStyle::Stroke { width: 8. },
        )])
    });
    for frame in 0usize..12 {
        let prior = source.revision();
        let mut local = DamageRegion::EMPTY;
        if matches!(frame, 0 | 1 | 4 | 5 | 6) {
            source.clear();
            source.push_quad(base, ink, border, 1.0, paint);
            source.push_quad(
                highlight,
                if frame == 0 { Color::WHITE } else { accent },
                border,
                1.0,
                paint,
            );
            local.add(highlight);
            if matches!(frame, 4 | 6) {
                let decoration =
                    source.push_decoration(&QuadDecoration::default().with(|decoration| {
                        decoration.ring_width = 4.0;
                        decoration.ring_offset = 2.0;
                        decoration.ring_color = Color::WHITE;
                    }));
                for target in [base, highlight] {
                    source.push_quad(
                        target,
                        Color::TRANSPARENT,
                        border,
                        1.0,
                        QuadPaint {
                            decoration: Some(decoration),
                            ..Default::default()
                        },
                    );
                }
            }
        }
        if frame == 2 {
            pane.layout_bounds.x += 49.0;
            pane.clip.x += 49.0;
        }
        if frame == 7 {
            pane.layout_bounds.y += 20.0;
            pane.clip.y += 20.0;
        }
        let chrome_ink = if frame < 2 { ink } else { accent };
        composed.clear();
        damage.begin(true, composed.font_scope());
        compose_surface(&mut composed, mapping, |list| {
            list.push_quad(chrome_quad, chrome_ink, border, 1.0, paint);
            damage.chrome().draw(
                chrome_quad,
                ChromePaint::Quad(chrome_quad, chrome_ink, border, paint, None),
            );
            if let Some(icon) = frame.checked_sub(9usize).and_then(|i| edge.get(i)) {
                let bounds = Rect::new(56., 9., 24., 24.);
                let clip = Rect::new(48., 6., 40., 30.);
                list.push(DrawCmd::PushClip(fret_render::ClipShape::rect(clip)));
                list.push_icon(icon, bounds, Color::WHITE);
                list.push(DrawCmd::PopClip);
                damage.chrome().icon(icon, bounds, Color::WHITE, clip);
            }
            compose_pane(list, &source, pane, |id| id)
        })
        .unwrap();
        damage.pane(pane, identity, prior, &source, local);
        let region = damage.finish(mapping);
        let touched = render(&composed, &mut actual, region);
        render(&composed, &mut full, DamageRegion::FULL);
        assert_eq!(actual, full, "frame {frame}");
        match frame {
            0 | 4..=7 => assert!(region.is_full()),
            1 => assert!(
                (1..=100).contains(&touched),
                "local paint touched {touched} pixels"
            ),
            2 => assert!(
                (101..(width * height / 4) as usize).contains(&touched),
                "pane and chrome touched {touched} pixels"
            ),
            9..=11 => assert!(!region.is_full() && !region.is_empty()),
            _ => assert!(region.is_empty()),
        }
        if matches!(frame, 4..=8) {
            let [out_x, out_y] =
                mapping.physical_point([pane.layout_bounds.x - 4.0, pane.layout_bounds.y + 6.0]);
            let out_start = 4 * (out_y as usize * width as usize + out_x as usize);
            assert_eq!(
                actual[out_start + 3],
                0,
                "host pane clip must keep focus rings from bleeding outside pane.clip"
            );
            let [in_x, in_y] =
                mapping.physical_point([pane.layout_bounds.x + 13.0, pane.layout_bounds.y + 6.0]);
            let in_start = 4 * (in_y as usize * width as usize + in_x as usize);
            let expected_in = if matches!(frame, 4 | 6..=8) {
                [255, 255, 255, 255]
            } else {
                [46, 110, 143, 255]
            };
            assert_eq!(
                &actual[in_start..in_start + 4],
                &expected_in,
                "in-pane ring frame {frame}"
            );
            let [old_x, old_y] = mapping.physical_point([pane.layout_bounds.x + 13.0, 21.7]);
            let old_start = 4 * (old_y as usize * width as usize + old_x as usize);
            let expected_old = match frame {
                4 | 6 => [255, 255, 255, 255],
                5 => [46, 110, 143, 255],
                _ => [0, 0, 0, 0],
            };
            assert_eq!(
                &actual[old_start..old_start + 4],
                &expected_old,
                "stationary ring sample frame {frame}"
            );
        }
        damage.commit();
    }
    if let Some(directory) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") {
        let directory = std::path::PathBuf::from(directory);
        std::fs::create_dir_all(&directory).unwrap();
        let file = std::fs::File::create(directory.join("dock-cpu.png")).unwrap();
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&actual)
            .unwrap();
    }
}
