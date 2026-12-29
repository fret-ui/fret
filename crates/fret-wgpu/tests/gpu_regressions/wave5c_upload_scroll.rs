#![cfg(not(target_arch = "wasm32"))]

use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree,
    layout::{LayoutPass, Length, Overflow, Position, ViewportMetrics},
    paint::{
        PaintCache, ScrollDrawList, ScrollPaintUpdate, extract_draw_list_unobserved,
        extract_scroll_draw_list,
    },
    text::TextLayoutCache,
};
use fret_render::{
    Color, Corners, DrawCmd, DrawList, FontSource, GlyphKey, Icon, IconPath, IconStyle,
    PositionedGlyph, Rect, UiSurface, font_resolver,
};
use fret_wgpu::{
    PassTargetKey, RenderError, UiPassState, UiRenderPass, WgpuUiRenderer, renderer::InstanceUpload,
};
use skrifa::MetadataProvider;

use crate::gpu_harness::{
    OffscreenTarget, capture_artifact, channel_deltas, headless_gpu, read_pixels, record_offscreen,
};

const SIDE: u32 = 128;
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const TARGET: PassTargetKey = PassTargetKey::new(FORMAT);
const SURFACE: UiSurface = UiSurface::Offscreen {
    width: SIDE as f32,
    height: SIDE as f32,
    scale_factor: 1.0,
};
const RED: Color = Color::from_linear(1.0, 0.0, 0.0, 1.0);
const BLUE: Color = Color::from_linear(0.0, 0.0, 1.0, 1.0);

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: WgpuUiRenderer,
}

impl Gpu {
    fn new() -> Self {
        let (adapter, device, queue) = headless_gpu();
        let renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        Self {
            device,
            queue,
            renderer,
        }
    }

    fn pixels(&self, state: &UiPassState) -> Result<Vec<[u8; 4]>, RenderError> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let target = OffscreenTarget::new([SIDE; 2], TARGET);
        let copy = record_offscreen(&self.device, &mut encoder, target, |pass| {
            self.renderer
                .render_screen(state, &mut UiRenderPass::new(pass, [SIDE; 2]))
        })?;
        Ok(read_pixels(
            &self.device,
            self.queue.submit([encoder.finish()]),
            &copy,
        ))
    }
}

fn pixel(pixels: &[[u8; 4]], x: u32, y: u32) -> [u8; 4] {
    pixels[(x + y * SIDE) as usize]
}

#[test]
fn staging_coalesces_dirty_words_across_one_and_a_half_kibibytes() {
    let mut gpu = Gpu::new();
    let mut state = gpu.renderer.create_pass_state();
    let mut list = DrawList::new();
    let bounds = |i: usize| Rect::new((i % 16 * 8) as f32, (i / 16 * 8) as f32, 6.0, 6.0);
    for i in 0..100 {
        list.push_quad(bounds(i), RED, Default::default(), 1.0, Default::default());
    }
    let initial = gpu
        .renderer
        .prepare(&mut state, &gpu.queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(initial.instance_upload_bytes, 100 * 64);
    assert_eq!(pixel(&gpu.pixels(&state).unwrap(), 1, 1), [255, 0, 0, 255]);

    for i in [0, 24, 49] {
        let DrawCmd::SdfQuad { fill, .. } = &mut list.commands_mut()[i] else {
            unreachable!()
        };
        *fill = BLUE;
    }
    let mut belt = wgpu::util::StagingBelt::new(gpu.device.clone(), 4096);
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let upload = gpu
        .renderer
        .prepare_staged(
            &mut state,
            &list,
            TARGET,
            SURFACE,
            InstanceUpload {
                queue: &gpu.queue,
                encoder: &mut encoder,
                belt: &mut belt,
            },
            fret_wgpu::PrepareConfig::new(),
        )
        .unwrap();
    // The first two color words have a 1520-byte gap. The third is 1584 bytes away.
    assert_eq!(upload.stats().instance_upload_bytes, 24 * 64 + 2 * 16);
    belt.finish();
    upload.submitted(&gpu.queue.submit([encoder.finish()]));
    belt.recall();
    let pixels = gpu.pixels(&state).unwrap();
    for i in 0..100 {
        let rect = bounds(i);
        let expected = if [0, 24, 49].contains(&i) {
            [0, 0, 255, 255]
        } else {
            [255, 0, 0, 255]
        };
        assert_eq!(
            pixel(&pixels, rect.x as u32 + 1, rect.y as u32 + 1),
            expected
        );
    }
}

#[test]
fn glyph_length_edits_keep_the_unchanged_suffix_and_following_quad() {
    let mut gpu = Gpu::new();
    let mut state = gpu.renderer.create_pass_state();
    let mut list = DrawList::new();
    let font = font_test_data::AHEM;
    let charmap = skrifa::FontRef::from_index(font, 0).unwrap().charmap();
    let fonts = font_resolver(|_| {
        Some(FontSource {
            data: font,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        })
    });
    let glyph = |ch, x, y| PositionedGlyph {
        key: GlyphKey {
            font_id: 0,
            glyph_id: charmap.map(ch).unwrap_or_default().to_u32() as u16,
            size_px_q4: 8 * 16,
        },
        x,
        y,
    };
    let suffix: Vec<_> = (0..110)
        .map(|i| glyph('A', (i % 11 * 10 + 4) as f32, (i / 11 * 9 + 26) as f32))
        .collect();
    let mut previous_pixels = None;
    for label in ["9.9s", "10.0s", "9.9s"] {
        list.clear();
        let label: Vec<_> = label
            .chars()
            .enumerate()
            .map(|(i, ch)| glyph(ch, 4.0 + i as f32 * 10.0, 14.0))
            .collect();
        list.push_glyph_run(&label, Color::WHITE);
        list.push_glyph_run(&suffix, Color::WHITE);
        list.push_quad(
            Rect::new(105.0, 102.0, 10.0, 10.0),
            BLUE,
            Default::default(),
            1.0,
            Default::default(),
        );
        let stats = gpu
            .renderer
            .prepare_with_resolver(&mut state, &gpu.queue, &list, TARGET, SURFACE, &fonts)
            .unwrap();
        assert_eq!(stats.glyph_instances, (label.len() + suffix.len()) as u32);
        let pixels = gpu.pixels(&state).unwrap();
        let mut fresh = gpu.renderer.create_pass_state();
        let full = gpu
            .renderer
            .prepare_with_resolver(&mut fresh, &gpu.queue, &list, TARGET, SURFACE, &fonts)
            .unwrap();
        assert_eq!(pixels, gpu.pixels(&fresh).unwrap());
        assert_eq!(pixel(&pixels, 109, 106), [0, 0, 255, 255]);
        if let Some(before) = previous_pixels.replace(pixels.clone()) {
            assert_ne!(pixels, before);
            assert!(
                (1..=36 * 48).contains(&stats.instance_upload_bytes)
                    && stats.instance_upload_bytes * 3 < full.instance_upload_bytes,
                "{stats:?} versus {full:?}"
            );
        } else {
            assert!(full.instance_upload_bytes > 5_000);
        }
    }
}

fn scroll_scene(scale: f32) -> (UiTree, NodeId, [(NodeId, NodeId); 2]) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let groups = [8.25, 51.25].map(|left| {
        let viewport = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.position = Position::Absolute;
                    style.inset.left = Some(Length::Px(left));
                    style.inset.top = Length::Px(12.0);
                    style.width = Length::Px(39.0);
                    style.height = Length::Px(66.0);
                    style.overflow_x = Overflow::Scroll;
                    style.overflow_y = Overflow::Scroll;
                    style.corners = Corners::all(7.0);
                }),
            )
            .unwrap();
        let content = tree
            .spawn_child(
                viewport,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(100.0);
                    style.height = Length::Px(960.0);
                    style.flex_shrink = 0.0;
                }),
            )
            .unwrap();
        for row in 0..28 {
            tree.spawn_child(
                content,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.position = Position::Absolute;
                    style.inset.left = Some(Length::Px(1.125 + (row % 3) as f32));
                    style.inset.top = Length::Px(3.5 + row as f32 * 33.0);
                    style.width = Length::Px(67.5);
                    style.height = Length::Px(if row % 5 == 2 { 0.5 } else { 21.25 });
                    style.background = if row % 2 == 0 { RED } else { BLUE };
                    if row % 2 == 1 {
                        style.corners = Corners::all(4.0);
                        style.border_width = 1.0;
                        style.border_color = Color::WHITE;
                    }
                }),
            )
            .unwrap();
        }
        (viewport, content)
    });
    // A fixed sibling overlaps both clips and must stay above both moving groups.
    tree.spawn_child(
        root,
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.position = Position::Absolute;
            style.inset.left = Some(Length::Px(11.0));
            style.inset.top = Length::Px(36.0);
            style.width = Length::Px(76.0);
            style.height = Length::Px(5.0);
            style.background = Color::from_linear(0.0, 1.0, 0.0, 0.6);
        }),
    )
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new(
        [SIDE as f32 / scale; 2],
    )));
    (tree, root, groups)
}

fn assert_scroll_pixels(actual: &[[u8; 4]], expected: &[[u8; 4]]) {
    assert_eq!(actual.len(), expected.len());
    for (i, (&actual, &expected)) in actual.iter().zip(expected).enumerate() {
        assert!(
            channel_deltas(actual, expected)
                .into_iter()
                .all(|delta| delta <= 1),
            "pixel ({}, {}): {actual:?} versus {expected:?}",
            i % SIDE as usize,
            i / SIDE as usize
        );
    }
}

fn capture_scroll_pixels(frame: usize, pixels: &[(&str, &[[u8; 4]])]) {
    for (kind, pixels) in pixels {
        capture_artifact(&format!("scroll-{frame}-{kind}.png"), [SIDE; 2], pixels);
    }
}

#[test]
fn scrolling_reuses_extraction_at_fractional_offsets_and_reanchors_in_both_directions() {
    let mut gpu = Gpu::new();
    for scale in [1.0, 1.25] {
        let extent = SIDE as f32 / scale;
        let surface = if scale == 1.0 {
            SURFACE
        } else {
            UiSurface::ScreenOverlay {
                width: extent,
                height: extent,
                scale_factor: scale,
            }
        };
        let (mut tree, root, [(left, _), (right, _)]) = scroll_scene(scale);
        let mut state = gpu.renderer.create_pass_state();
        let mut reference = gpu.renderer.create_pass_state();
        let (mut cached_paint, mut visible_paint) = (PaintCache::new(), PaintCache::new());
        let mut text = TextLayoutCache::new();
        let (mut cached, mut visible) = (DrawList::new(), DrawList::new());
        let mut revision = None;
        let mut initial = None;
        for (frame, (left_y, right_y, upload)) in [
            (0.0, 0.0, None),
            (16.125, 0.0, Some(16)),
            (256.0, 12.5, Some(32)),
            (256.5, 12.5, None),
            (620.0, 12.5, None),
            (500.0, 12.5, Some(16)),
            (255.5, 12.5, None),
            (16.125, 0.0, Some(32)),
            (0.0, 0.0, Some(16)),
            (0.0, 0.0, Some(0)),
        ]
        .into_iter()
        .enumerate()
        {
            let _ = tree.set_scroll_offset(
                left,
                [if left_y == 0.0 { 0.0 } else { 2.375 }, left_y / scale],
            );
            let _ = tree.set_scroll_offset(right, [0.0, right_y / scale]);
            let update = if frame == 0 {
                ScrollPaintUpdate::Rebuild
            } else {
                ScrollPaintUpdate::OffsetsOnly
            };
            let ScrollDrawList::Scroll { list, offsets } = extract_scroll_draw_list(
                &tree,
                root,
                &mut text,
                &mut cached_paint,
                surface,
                &mut cached,
                update,
            ) else {
                panic!("unexpected fallback at DPR {scale}, frame {frame}")
            };
            assert_eq!(offsets.len(), 2);
            let stats = gpu
                .renderer
                .prepare_with(
                    &mut state,
                    &gpu.queue,
                    list,
                    TARGET,
                    surface,
                    fret_wgpu::PrepareConfig::new().with_scroll_offsets(offsets),
                )
                .unwrap();
            assert_eq!(stats.atlas_rasterizations, 0);
            let old_revision = revision.replace(list.revision());
            if let Some(bytes) = upload {
                assert_eq!(old_revision, revision, "DPR {scale}, frame {frame}");
                assert_eq!(
                    stats.instance_upload_bytes, bytes,
                    "DPR {scale}, frame {frame}"
                );
            } else {
                assert_ne!(old_revision, revision);
                assert!(stats.instance_upload_bytes > 32);
            }
            extract_draw_list_unobserved(
                &tree,
                root,
                &mut text,
                &mut visible_paint,
                scale,
                &mut visible,
            );
            let ordinary = gpu
                .renderer
                .prepare(&mut reference, &gpu.queue, &visible, TARGET, surface)
                .unwrap();
            assert!(stats.quad_instances > ordinary.quad_instances);
            let pixels = gpu.pixels(&state).unwrap();
            let expected = gpu.pixels(&reference).unwrap();
            if scale == 1.25 && matches!(frame, 1 | 3) {
                capture_scroll_pixels(frame, &[("cached", &pixels), ("visible", &expected)]);
            }
            assert_scroll_pixels(&pixels, &expected);
            assert_eq!(pixel(&pixels, 3, 25), [0; 4]);
            assert!(pixels.iter().any(|p| p[3] == 255));
            if let Some(initial) = &initial {
                if left_y == 0.0 {
                    assert_eq!(&pixels, initial);
                } else {
                    assert_ne!(&pixels, initial);
                }
            } else {
                initial = Some(pixels);
            }
        }
    }
}

#[test]
fn ring_combines_scroll_offsets_and_exact_extent_inside_a_prepare_span() {
    use fret_render::{
        ProfileEvent::{Enter, Exit},
        ProfileSpan::Prepare,
        RecordingProfiler,
    };
    use fret_wgpu::{FrameRingUpload, PrepareConfig, StagingRing};

    let mut gpu = Gpu::new();
    let mut state = gpu.renderer.create_pass_state();
    let mut list = DrawList::new();
    list.push_transform(glam::Mat4::IDENTITY.to_cols_array_2d());
    list.push_quad(
        Rect::new(8.0, 32.0, 16.0, 16.0),
        RED,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::PopTransform);
    let mut ring = StagingRing::new(&gpu.device);
    let mut log = RecordingProfiler::default();
    for extent in [[0, SIDE], [SIDE; 2]] {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        ring.begin_frame().unwrap();
        let result = gpu.renderer.prepare_ring(
            &mut state,
            &list,
            TARGET,
            SURFACE,
            FrameRingUpload {
                encoder: &mut encoder,
                ring: &mut ring,
            },
            PrepareConfig::default()
                .with_scroll_offsets(&[(0, [0.0, -16.0])])
                .with_attachment_extent(extent)
                .with_profiler(&mut log),
        );
        assert_eq!(log.events(), [Enter(Prepare), Exit(Prepare)]);
        log.clear();
        if extent[0] == 0 {
            assert!(matches!(result, Err(RenderError::InvalidAttachmentExtent)));
            drop(encoder);
            ring.abort_unsubmitted();
            continue;
        }
        let token = result.unwrap();
        ring.finish(&mut encoder).unwrap();
        token.submitted(&gpu.queue.submit([encoder.finish()]));
        ring.recall().unwrap();
    }
    let pixels = gpu.pixels(&state).unwrap();
    assert_eq!(pixel(&pixels, 16, 24), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 16, 40), [0; 4]);
}

#[test]
fn dropped_scroll_staging_upload_is_retried_before_drawing() {
    let mut gpu = Gpu::new();
    let mut state = gpu.renderer.create_pass_state();
    let (mut tree, root, [(scroll, _), _]) = scroll_scene(1.0);
    let (mut text, mut paint, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    let ScrollDrawList::Scroll {
        list: drawn,
        offsets,
    } = extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut paint,
        SURFACE,
        &mut list,
        ScrollPaintUpdate::Rebuild,
    )
    else {
        panic!("expected scroll groups")
    };
    let full = gpu
        .renderer
        .prepare_with(
            &mut state,
            &gpu.queue,
            drawn,
            TARGET,
            SURFACE,
            fret_wgpu::PrepareConfig::new().with_scroll_offsets(offsets),
        )
        .unwrap();
    let initial = gpu.pixels(&state).unwrap();
    assert!(tree.set_scroll_offset(scroll, [0.0, 24.25]));
    let ScrollDrawList::Scroll { list, offsets } = extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut paint,
        SURFACE,
        &mut list,
        ScrollPaintUpdate::OffsetsOnly,
    ) else {
        panic!("expected scroll groups")
    };
    for submit in [false, true] {
        {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let mut belt = wgpu::util::StagingBelt::new(gpu.device.clone(), 4096);
            let frame = gpu
                .renderer
                .prepare_staged(
                    &mut state,
                    list,
                    TARGET,
                    SURFACE,
                    InstanceUpload {
                        queue: &gpu.queue,
                        encoder: &mut encoder,
                        belt: &mut belt,
                    },
                    fret_wgpu::PrepareConfig::new().with_scroll_offsets(offsets),
                )
                .unwrap();
            assert_eq!(
                frame.stats().instance_upload_bytes,
                if submit {
                    full.instance_upload_bytes
                } else {
                    16
                }
            );
            belt.finish();
            if submit {
                frame.submitted(&gpu.queue.submit([encoder.finish()]));
                belt.recall();
            }
        }
        if !submit {
            assert!(matches!(
                gpu.pixels(&state),
                Err(RenderError::StagingUploadNotSubmitted)
            ));
        }
    }
    let mut reference = gpu.renderer.create_pass_state();
    let mut visible = DrawList::new();
    extract_draw_list_unobserved(
        &tree,
        root,
        &mut text,
        &mut PaintCache::new(),
        1.0,
        &mut visible,
    );
    gpu.renderer
        .prepare(&mut reference, &gpu.queue, &visible, TARGET, SURFACE)
        .unwrap();
    let pixels = gpu.pixels(&state).unwrap();
    assert_ne!(pixels, initial);
    assert_scroll_pixels(&pixels, &gpu.pixels(&reference).unwrap());
}

#[test]
fn world_damage_and_glyph_content_use_the_visible_stream() {
    let mut gpu = Gpu::new();
    let mut state = gpu.renderer.create_pass_state();
    let (mut tree, root, [(scroll, content), _]) = scroll_scene(1.0);
    let (mut text, mut paint, mut list) =
        (TextLayoutCache::new(), PaintCache::new(), DrawList::new());
    let world = UiSurface::WorldSpace3D {
        width: SIDE as f32,
        height: SIDE as f32,
        pixels_per_unit: 32.0,
        raster_scale: 1.0,
        model_matrix: glam::Mat4::IDENTITY.to_cols_array_2d(),
    };
    assert!(matches!(
        extract_scroll_draw_list(
            &tree,
            root,
            &mut text,
            &mut paint,
            world,
            &mut list,
            ScrollPaintUpdate::Rebuild
        ),
        ScrollDrawList::Visible(_)
    ));
    assert!(matches!(
        extract_scroll_draw_list(
            &tree,
            root,
            &mut text,
            &mut paint,
            SURFACE,
            &mut list,
            ScrollPaintUpdate::Rebuild
        ),
        ScrollDrawList::Scroll { .. }
    ));
    paint.enable_damage_tracking();
    assert!(tree.set_scroll_offset(scroll, [0.0, 12.5]));
    assert!(matches!(
        extract_scroll_draw_list(
            &tree,
            root,
            &mut text,
            &mut paint,
            SURFACE,
            &mut list,
            ScrollPaintUpdate::OffsetsOnly
        ),
        ScrollDrawList::Visible(_)
    ));

    tree.spawn_child(
        content,
        NodeKind::Icon(Icon::new([IconPath::new("M2 2H22V22H2Z", IconStyle::Fill)])),
        NodeStyle::default().with(|style| {
            style.position = Position::Absolute;
            style.inset.left = Some(Length::Px(8.0));
            style.inset.top = Length::Px(24.0);
            style.width = Length::Px(18.0);
            style.height = Length::Px(18.0);
            style.text_color = Color::WHITE;
        }),
    )
    .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([SIDE as f32; 2])));
    let mut visible_paint = PaintCache::new();
    let ScrollDrawList::Visible(list) = extract_scroll_draw_list(
        &tree,
        root,
        &mut text,
        &mut visible_paint,
        SURFACE,
        &mut list,
        ScrollPaintUpdate::Rebuild,
    ) else {
        panic!("glyph content needs visible extraction")
    };
    let stats = gpu
        .renderer
        .prepare(&mut state, &gpu.queue, list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.glyph_instances, 1);
    assert_eq!(pixel(&gpu.pixels(&state).unwrap(), 26, 31), [255; 4]);
}

#[test]
fn scroll_fast_path_declines_nonzero_pixel_origin_and_standard_prepare_matches() {
    let mut gpu = Gpu::new();
    let mut state = gpu.renderer.create_pass_state();
    let mut list = DrawList::new();
    list.set_pixel_origin([0.5, 0.25]);
    list.push_quad(
        Rect::new(8.25, 12.25, 24.0, 24.0),
        RED,
        Default::default(),
        1.0,
        Default::default(),
    );
    let mut tx = glam::Mat4::IDENTITY.to_cols_array_2d();
    tx[3][0] = 40.0;
    tx[3][1] = 0.0;
    list.push_transform(tx);
    list.push_quad(
        Rect::new(8.25, 12.25, 24.0, 24.0),
        BLUE,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::PopTransform);

    let err = gpu
        .renderer
        .prepare_with(
            &mut state,
            &gpu.queue,
            &list,
            TARGET,
            SURFACE,
            fret_wgpu::PrepareConfig::new().with_scroll_offsets(&[(1, [0.0, 0.0])]),
        )
        .unwrap_err();
    assert!(matches!(err, RenderError::UnsupportedDrawCommand));

    // Standard prepare honors pixel_origin identically across static and pure-translated quads.
    let stats = gpu
        .renderer
        .prepare(&mut state, &gpu.queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.quad_instances, 2);
    assert_eq!(stats.draw_calls, 1);
    let pixels = gpu.pixels(&state).unwrap();
    // Both quads have identical fractional x/y (shifted by exact integer +40 on X),
    // so both snap to the exact same row and relative column edges under pixel_origin [0.5, 0.25].
    for dy in 0..40 {
        for dx in 0..32 {
            let left = pixel(&pixels, 4 + dx, 8 + dy);
            let right = pixel(&pixels, 44 + dx, 8 + dy);
            assert_eq!(
                left[3], right[3],
                "pixel_origin snapping mismatch at offset ({dx}, {dy}): left={left:?} right={right:?}"
            );
        }
    }
    assert_eq!(pixel(&pixels, 20, 20), [255, 0, 0, 255]);
    assert_eq!(pixel(&pixels, 60, 20), [0, 0, 255, 255]);
}
