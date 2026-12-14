mod contrast;
mod inspector;
mod layout;
mod overlays;
gpu_only! { mod pixels; }
mod surface_updates;
mod text_inputs;

use std::time::Duration;

use fret_core::{InputEvent, KeyCode, KeyStroke, Modifiers, NodeId};
use fret_data::DataStore;
use fret_render::{
    Affine2d, BorderWidths, Color, DrawCmd, GlyphRunSource, PixelSnap, PositionedGlyph, QuadPaint,
    Rect,
};
use fret_test::{Finder, FretTester};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, NormalizedCoord, Size},
    outline::{DrawSettings, OutlinePen},
};
use zeno::{Angle, Fill, Point, Transform, Verb, bounds as path_bounds};

use crate::fixtures::{keyed, mount_registry_fixture, tags};

#[derive(Default)]
struct ScaleContext {
    points: Vec<Point>,
    verbs: Vec<Verb>,
}

impl ScaleContext {
    fn new() -> Self {
        Self::default()
    }
}

impl OutlinePen for ScaleContext {
    fn move_to(&mut self, x: f32, y: f32) {
        self.points.push(Point::new(x, y));
        self.verbs.push(Verb::MoveTo);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.points.push(Point::new(x, y));
        self.verbs.push(Verb::LineTo);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.points.push(Point::new(cx, cy));
        self.points.push(Point::new(x, y));
        self.verbs.push(Verb::QuadTo);
    }

    fn curve_to(&mut self, cx: f32, cy: f32, dx: f32, dy: f32, x: f32, y: f32) {
        self.points.push(Point::new(cx, cy));
        self.points.push(Point::new(dx, dy));
        self.points.push(Point::new(x, y));
        self.verbs.push(Verb::CurveTo);
    }

    fn close(&mut self) {
        self.verbs.push(Verb::Close);
    }
}

const SIZE: [u32; 2] = [512, 384];
const SCALE: f32 = 2.0;
const TICK: Duration = Duration::from_millis(16);

fn mount(
    registry: &'static str,
    theme: &str,
    modules: &[&str],
    body: &str,
    store: DataStore,
) -> FretTester {
    mount_with_declarations(registry, theme, modules, "", body, store)
}

fn mount_with_declarations(
    registry: &'static str,
    theme: &str,
    modules: &[&str],
    declarations: &str,
    body: &str,
    store: DataStore,
) -> FretTester {
    mount_with_materials(
        registry,
        theme,
        modules,
        declarations,
        body,
        store,
        Vec::new(),
    )
}

fn mount_with_materials(
    registry: &'static str,
    theme: &str,
    modules: &[&str],
    declarations: &str,
    body: &str,
    store: DataStore,
    materials: Vec<fret_data::runtime::BundleMaterialBinding>,
) -> FretTester {
    let [width, height] = SIZE;
    let theme = theme.replace('-', "_");
    let (theme_name, tokens) = match registry {
        "studio" => (
            match theme.as_str() {
                "light" => "studio_light",
                "dark" => "studio_dark",
                "high_contrast" => "studio_high_contrast",
                _ => &theme,
            },
            "StudioTokens",
        ),
        _ => (theme.as_str(), "AppTokens"),
    };
    let imports = modules
        .iter()
        .map(|name| format!("import \"@fret_ui/{registry}/components/{name}.fret\""))
        .collect::<Vec<_>>()
        .join("\n");
    let source = format!(
        r#"
        @fret(1)

        {imports}
        import {{ {theme_name} }} from "@fret_ui/{registry}/themes/{theme}.fret"
        import {{ {tokens} }} from "@fret_ui/{registry}/themes/{base_theme}.fret"
        {declarations}
        export component Fixture() {{
            col &canvas(key: "canvas", w: {width}px, h: {height}px, pad: 20px, gap: 12px, align_x: .start,
                bg: ${tokens}.surface.base) @theme(apply: {theme_name}) {{
                {body}
            }}
        }}
        "#,
        base_theme = if registry == "studio" {
            "dark"
        } else {
            "light"
        },
    );
    if materials.is_empty() {
        mount_fixture(registry, source, store)
    } else {
        let module = crate::package_fixtures::compile(&source, &tags());
        let mut admission = fret_data::patch::MountAdmissionOptions::default();
        admission.mount.track_changes = true;
        admission.materials = materials;
        let ui = FretTester::mount_compiled_with_admission(
            module,
            "Fixture",
            logical_size(),
            store,
            admission,
        )
        .unwrap();
        configure(ui)
    }
}

fn mount_fixture(registry: &'static str, source: String, store: DataStore) -> FretTester {
    configure(mount_registry_fixture(
        registry,
        "Fixture",
        source,
        logical_size(),
        store,
    ))
}

fn configure(mut ui: FretTester) -> FretTester {
    ui.set_scale_factor(SCALE).unwrap();
    ui.set_screen_overlay(true);
    ui
}

fn logical_size() -> (f32, f32) {
    (SIZE[0] as f32, SIZE[1] as f32)
}

fn settle(ui: &mut FretTester) {
    ui.settle(TICK, 120).unwrap();
}

#[track_caller]
fn part_in(ui: &FretTester, root: NodeId, name: &str) -> NodeId {
    let mount = ui.mounted().unwrap();
    let mut pending = vec![root];
    let mut found = Vec::new();
    while let Some(node) = pending.pop() {
        if mount.part(node) == Some(name) {
            found.push(node);
        }
        pending.extend(ui.tree.children(node));
    }
    let [part] = found.as_slice() else {
        panic!("expected one {name} part under {root:?}, found {found:?}");
    };
    *part
}

fn visual(ui: &FretTester, node: NodeId) -> Rect {
    ui.tree.visual_bounds(node).expect("visible fixture node")
}

fn content(ui: &FretTester, node: NodeId) -> Rect {
    let outer = ui.tree.bounds(node).unwrap();
    let content = ui.tree.content_bounds(node).unwrap();
    ui.tree
        .world_affine(node)
        .unwrap()
        .bounds(content.translated([-outer.x, -outer.y]))
}

fn bounds(ui: &FretTester, key: &str) -> Rect {
    visual(ui, keyed(ui, key))
}

fn center(rect: Rect) -> [f32; 2] {
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn key(ui: &mut FretTester, code: KeyCode, modifiers: Modifiers) {
    let stroke = KeyStroke::logical(code.clone(), modifiers);
    assert!(
        ui.dispatch(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false
        })
        .consumed,
        "{code:?}"
    );
    let _ = ui.dispatch(InputEvent::KeyUp { stroke });
}

fn click(ui: &mut FretTester, key: &str) {
    ui.click(&Finder::Key(key), true).unwrap();
}

fn paint_commands(ui: &FretTester) -> impl Iterator<Item = (&DrawCmd, Affine2d)> {
    let list = ui.draw_list();
    let mut transforms = vec![Affine2d::IDENTITY];
    list.commands().iter().filter_map(move |cmd| {
        match cmd {
            DrawCmd::PushTransform(id) => {
                let [x, y, _, offset] = *list.transform(*id).unwrap();
                let affine =
                    Affine2d::from_cols([x[0], x[1]], [y[0], y[1]], [offset[0], offset[1]]);
                transforms.push(transforms.last().unwrap().compose(affine));
            }
            DrawCmd::PopTransform => {
                transforms.pop().unwrap();
            }
            _ => return Some((cmd, *transforms.last().unwrap())),
        }
        None
    })
}

pub(super) fn text_glyphs(ui: &FretTester) -> impl Iterator<Item = (Color, PositionedGlyph)> {
    text_glyphs_with_clip(ui).map(|(color, glyph, _)| (color, glyph))
}

fn text_glyphs_with_clip(
    ui: &FretTester,
) -> impl Iterator<Item = (Color, PositionedGlyph, Option<Rect>)> {
    let list = ui.draw_list();
    let mut clips = Vec::<Rect>::new();
    paint_commands(ui)
        .filter_map(move |(cmd, world)| {
            let (start, count, color) = match cmd {
                DrawCmd::PushClip(shape) => {
                    let bounds = list
                        .resolve_clip(*shape, PixelSnap::new(ui.scale_factor(), world))
                        .unwrap()
                        .coarse_bounds(world);
                    clips.push(clips.last().map_or(bounds, |parent| {
                        parent.intersection(bounds).unwrap_or_default()
                    }));
                    return None;
                }
                DrawCmd::PopClip => {
                    clips.pop().unwrap();
                    return None;
                }
                DrawCmd::GlyphRun {
                    source:
                        GlyphRunSource::Text { start, count }
                        | GlyphRunSource::PrivateText { start, count },
                    color,
                    ..
                } => (*start as usize, *count as usize, *color),
                _ => return None,
            };
            let clip = clips.last().copied();
            Some(
                list.glyphs()[start..start + count]
                    .iter()
                    .copied()
                    .map(move |mut glyph| {
                        [glyph.x, glyph.y] = world.point([glyph.x, glyph.y]);
                        (color, glyph, clip)
                    }),
            )
        })
        .flatten()
}

fn glyphs_in(ui: &FretTester, rect: Rect) -> impl Iterator<Item = PositionedGlyph> {
    text_glyphs(ui).filter_map(move |(_, glyph)| rect.contains(glyph.x, glyph.y).then_some(glyph))
}

fn assert_glyph_text(ui: &FretTester, glyphs: &[PositionedGlyph], text: &str) {
    assert_eq!(
        glyphs.len(),
        text.chars().count(),
        "glyph count for {text:?}"
    );
    for (glyph, ch) in glyphs.iter().zip(text.chars()) {
        let font = ui.glyph_font(glyph.key.font_id).unwrap();
        let face = FontRef::from_index(font.face.data.as_ref(), font.face.index).unwrap();
        let expected = face
            .charmap()
            .map(ch)
            .unwrap_or_else(|| panic!("missing fixture glyph for {ch:?}"));
        assert_eq!(
            u32::from(glyph.key.glyph_id),
            expected.to_u32(),
            "{ch:?} in {text:?}"
        );
    }
}

fn set_text_ink(ui: &mut FretTester, node: NodeId, color: Color) {
    ui.tree
        .node_mut(node)
        .unwrap()
        .set_text_color(color)
        .unwrap();
}

#[track_caller]
pub(super) fn quad(ui: &FretTester, rect: Rect) -> (Color, BorderWidths, Option<&QuadPaint>) {
    let list = ui.draw_list();
    let quad = paint_commands(ui).find_map(|(cmd, world)| match cmd {
        DrawCmd::SdfQuad {
            bounds,
            fill,
            border_width,
            paint,
            ..
        } if world.bounds(*bounds) == rect => Some((
            *fill,
            *border_width,
            paint.and_then(|id| list.quad_paint(id)),
        )),
        _ => None,
    });
    let Some(quad) = quad else {
        panic!("missing DrawList quad at {rect:?}");
    };
    quad
}

fn glyph_outline(ui: &FretTester, context: &mut ScaleContext, glyph: PositionedGlyph) -> Rect {
    let font = ui.glyph_font(glyph.key.font_id).unwrap();
    let face = FontRef::from_index(font.face.data.as_ref(), font.face.index).unwrap();
    let size = f32::from(glyph.key.size_px_q4) / 16.0;
    let coords: Vec<_> = font
        .normalized_coords
        .iter()
        .copied()
        .map(NormalizedCoord::from_bits)
        .collect();
    context.points.clear();
    context.verbs.clear();
    face.outline_glyphs()
        .get(GlyphId::from(glyph.key.glyph_id))
        .expect("outline for fixture text")
        .draw(
            DrawSettings::unhinted(Size::new(size), LocationRef::new(&coords)),
            context,
        )
        .expect("draw outline for fixture text");
    let transform = font
        .synthesis
        .skew()
        .map(|skew| Transform::skew(Angle::from_degrees(skew), Angle::ZERO));
    let mut bounds = path_bounds(
        (context.points.as_slice(), context.verbs.as_slice()),
        Fill::NonZero,
        transform,
    );
    if font.synthesis.embolden() {
        let pad = size / 32.0;
        bounds.min.x -= pad;
        bounds.min.y -= pad;
        bounds.max.x += pad;
        bounds.max.y += pad;
    }
    let scale = ui.scale_factor();
    Rect::new(
        glyph.x + bounds.min.x / scale,
        glyph.y - bounds.max.y / scale,
        bounds.width() / scale,
        bounds.height() / scale,
    )
}

fn corners(rect: Rect, radius: f32) -> [Rect; 4] {
    std::array::from_fn(|index| {
        let x = if index % 2 == 0 {
            rect.x
        } else {
            rect.x + rect.width - radius
        };
        let y = if index / 2 == 0 {
            rect.y
        } else {
            rect.y + rect.height - radius
        };
        Rect::new(x, y, radius, radius)
    })
}

fn strictly_contains(outer: Rect, inner: Rect) -> bool {
    inner.x > outer.x
        && inner.y > outer.y
        && inner.x + inner.width < outer.x + outer.width
        && inner.y + inner.height < outer.y + outer.height
}

fn contains_ink(cell: Rect, ink: Rect) -> bool {
    cell.contains(ink.x, ink.y) && cell.contains(ink.x + ink.width, ink.y + ink.height)
}

fn changed_pixels<'a>(
    frame: &'a fret_test::golden::RgbaImage,
    blank: &'a fret_test::golden::RgbaImage,
) -> impl Iterator<Item = (usize, &'a [u8; 4], &'a [u8; 4])> {
    assert_eq!(frame.size(), blank.size());
    let (pixels, _) = frame.bytes().as_chunks::<4>();
    let (background, _) = blank.bytes().as_chunks::<4>();
    pixels
        .iter()
        .zip(background)
        .enumerate()
        .filter_map(|(index, (pixel, background))| {
            (pixel != background).then_some((index, pixel, background))
        })
}

fn changed_points<'a>(
    frame: &'a fret_test::golden::RgbaImage,
    blank: &'a fret_test::golden::RgbaImage,
) -> impl Iterator<Item = ([f32; 2], [u8; 4], [u8; 4])> + 'a {
    let width = frame.size()[0] as usize;
    changed_pixels(frame, blank).map(move |(index, pixel, background)| {
        let point = [(index % width) as f32, (index / width) as f32];
        (
            point.map(|coord| (coord + 0.5) / SCALE),
            *pixel,
            *background,
        )
    })
}
