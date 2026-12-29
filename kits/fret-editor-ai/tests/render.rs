#![cfg(feature = "editor-view")]
#![forbid(unsafe_code)]
mod common;
use common::*;
use fret_core::InputEvent;
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_editor::*;
use fret_editor_ai::*;
use fret_render::{DamageRegion, DrawList};

struct Scene {
    name: String,
    list: DrawList,
    cache: TextLayoutCache,
    probes: Vec<u32>,
}
impl Scene {
    fn new(light: bool, prompt: bool) -> Self {
        let mut s = Surface::new(light);
        let mut probes = vec![];
        let kind = if prompt {
            let draft = s.open(light);
            let request = "Skip zero-length segments and use linear interpolation for each sample.";
            s.dispatch(InputEvent::TextCommit(request.into()));
            assert_eq!(s.tree.text_edit(draft).unwrap().draft(), request);
            probes.extend(if light {
                [0xb3d4f5, 0xe5f3e8, 0xf8e8ea]
            } else {
                [0x385570, 0x283a30, 0x3b292b]
            });
            "inline_prompt"
        } else {
            s.stream(
                1,
                "        let length = edge.length();",
                "        let length = edge.length();\n        if length < f32::EPSILON { continue; }",
                false,
            );
            s.stream(
                2,
                "            trail.push(pair[0] + edge * t);",
                "            trail.push(pair[0].lerp(pair[1], t));",
                true,
            );
            s.stream(
                3,
                "        cursor -= length;",
                "        cursor = cursor.rem_euclid(length);",
                true,
            );
            let at = CODE.find("cursor -=").unwrap();
            let changes =
                ChangeSet::from_edits(s.view.rope().len_bytes(), [TextEdit::insert(at, " ")])
                    .unwrap();
            s.store
                .borrow_mut()
                .dispatch_transaction(
                    s.view.document_key(),
                    Some(s.view.view_key()),
                    Transaction::new(changes, EditOrigin::UserInput, 1),
                )
                .unwrap();
            s.sync();
            assert!(matches!(
                s.ai.hunk(AiHunkId(3)).unwrap().state(),
                HunkState::Conflicted { .. }
            ));
            assert_eq!(s.view.snapshot().bands().len(), 3);
            assert_eq!(
                s.view
                    .snapshot()
                    .overlay_hits()
                    .iter()
                    .filter(|h| s.ghost.resolve_hit(h).is_some())
                    .count(),
                2
            );
            s.stream(4, "< length", "<= length", true);
            s.sync();
            assert_eq!(s.view.snapshot().bands().len(), 3);
            assert!(
                s.view
                    .snapshot()
                    .display_map()
                    .paragraphs()
                    .any(|(_, map, _, _)| map
                        .text()
                        .unwrap()
                        .contains("< length\u{fffc}<= length\u{fffc}"))
            );
            assert_eq!(
                s.view
                    .snapshot()
                    .overlay_hits()
                    .iter()
                    .filter_map(|h| s.ghost.resolve_hit(h))
                    .count(),
                4
            );
            probes.extend(if light {
                [
                    0xd6635e, 0xe2f4e3, 0xf5e1e2, 0xe8b8bc, 0xb0dfb4, 0xf4c9a9, 0xe5f3e8, 0xf8e8ea,
                ]
            } else {
                [
                    0xcf5b56, 0x253b2e, 0x3d292c, 0x63383e, 0x355e44, 0x674733, 0x283a30, 0x3b292b,
                ]
            });
            "ghost_diff"
        };
        let list = s.draw();
        if !prompt {
            verify_review_geometry(&s, &list);
        }
        assert!(s.view.snapshot().top_occlusion_px() > 0.);
        let name = format!("{kind}_{}.png", if light { "light" } else { "dark" });
        Self {
            name,
            list,
            cache: s.cache,
            probes,
        }
    }
    fn verify(&self, pixels: &[u8]) {
        for color in &self.probes {
            let [_, r, g, b] = color.to_be_bytes();
            let count = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| {
                    p.iter()
                        .zip([r, g, b, 255])
                        .all(|(&a, b)| a.abs_diff(b) <= 2)
                })
                .count();
            assert!(count >= 10, "{} missing #{color:06x}", self.name)
        }
    }
    fn cpu(&self) -> (Vec<u8>, fret_cpu::CpuFrameStats) {
        let [width, height] = SIZE;
        let stride = width as usize * 4;
        let mut pixels = vec![0; stride * height as usize];
        let stats = CpuUiRenderer::default()
            .render(
                &self.list,
                CpuTarget {
                    pixels: &mut pixels,
                    width,
                    height,
                    stride,
                    format: CpuPixelFormat::Rgba8Srgb,
                    scale_factor: 1.,
                },
                DamageRegion::FULL,
                &self.cache,
            )
            .unwrap();
        if let Some(dir) = std::env::var_os("FRET_DUMP_AI_PNGS") {
            std::fs::create_dir_all(&dir).unwrap();
            let file =
                std::fs::File::create(std::path::PathBuf::from(dir).join(&self.name)).unwrap();
            let mut png = png::Encoder::new(file, width, height);
            png.set_color(png::ColorType::Rgba);
            png.set_depth(png::BitDepth::Eight);
            png.write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap()
        }
        self.verify(&pixels);
        (pixels, stats)
    }
}
fn scenes() -> impl Iterator<Item = Scene> {
    [false, true]
        .into_iter()
        .flat_map(|light| [false, true].map(|prompt| Scene::new(light, prompt)))
}
#[test]
fn cpu_ghost_and_prompt() {
    for scene in scenes() {
        scene.cpu();
    }
}
#[cfg(feature = "gpu-tests")]
#[test]
fn gpu_ai_ghost_diff_parity() {
    use fret_test::golden::{CpuCapture, GoldenRenderer, GoldenTolerance, RgbaImage};
    let mut renderer = GoldenRenderer::new().unwrap();
    for scene in scenes() {
        let (pixels, stats) = scene.cpu();
        let cpu = CpuCapture {
            image: RgbaImage::from_rgba8(SIZE, pixels).unwrap(),
            stats,
        };
        let gpu = renderer
            .capture_draw_list_with_resolver(&scene.list, SIZE, 1., &scene.cache)
            .unwrap();
        if let Some(dir) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") {
            gpu.image
                .save_png(&std::path::PathBuf::from(dir).join(format!("gpu-{}", scene.name)))
                .unwrap();
        }
        scene.verify(gpu.image.bytes());
        gpu.assert_cpu_parity(
            &scene.name,
            &cpu,
            GoldenTolerance {
                max_channel_delta: 24,
                max_differing_pixels: SIZE[0] as usize * SIZE[1] as usize / 100,
            },
        )
        .unwrap();
    }
}

// Inspect the very same geometry submitted to both backends. Color counts alone
// cannot distinguish a padded chip from a fill extending under the controls.
fn verify_review_geometry(s: &Surface, list: &DrawList) {
    use fret_render::DrawCmd;
    let f = s.view.snapshot();
    let theme = GhostDiffTheme::for_background(f.theme().background);
    let accept = f
        .overlay_hits()
        .iter()
        .find(|hit| s.ghost.resolve_hit(hit) == Some(GhostDiffAction::Accept(AiHunkId(4))))
        .unwrap()
        .bounds();
    let mid = accept.y + accept.height / 2.;
    let mut rails = 0;
    let mut muted = 0;
    let mut red = None;
    let mut green = None;
    for cmd in list.commands() {
        match *cmd {
            DrawCmd::SdfQuad {
                bounds,
                fill,
                paint,
                ..
            } => {
                assert!(
                    !(fill == theme.reject.text && bounds.height == 1. && bounds.width > 5.),
                    "deleted code must have no strike"
                );
                if fill == theme.deleted.gutter && bounds.x == f.interactive_code_rect().x {
                    assert_eq!(bounds.width, 2.);
                    assert!(bounds.height >= 20.);
                    rails += 1;
                }
                if bounds.y < mid
                    && mid < bounds.y + bounds.height
                    && (fill == theme.deleted.word || fill == theme.inserted.word)
                {
                    assert!(list.quad_paint(paint.unwrap()).unwrap().corners.top_left > 0.);
                    if fill == theme.deleted.word {
                        red = Some(bounds);
                    } else {
                        green = Some(bounds);
                    }
                }
            }
            DrawCmd::GlyphRun { color, .. } if (color.a - 0.75).abs() < 0.005 => muted += 1,
            _ => (),
        }
    }
    assert_eq!(rails, 2);
    assert!(muted >= 3);
    let (red, green) = (red.unwrap(), green.unwrap());
    assert!((4.0..=6.).contains(&(green.x - red.x - red.width)));
    assert!((accept.x - green.x - green.width - 6.).abs() < 1e-3);
}
