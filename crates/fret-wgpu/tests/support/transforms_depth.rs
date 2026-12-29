use super::gpu_harness::{isolated_gpu_with_features, read_pixels};
use super::put;
use super::{
    FORMAT, GREEN, IDENTITY, RED, SIDE, SURFACE, TARGET, WORLD_TARGET, add_shadow,
    assert_no_upload, at, external, headless_gpu, projection, quad, record_pixels,
    register_solid_material, render_pixels, solid_material, sprite, static_panel, texture,
    texture_desc,
};
use fret_render::{
    ClipShape, Color, Corners, DrawCmd, DrawList, FontSource, GlyphKey, NineSliceInsets,
    PositionedGlyph, Rect, TextureId, UiSurface, UvRect, font_resolver,
};
use fret_wgpu::{
    BatchBreakReason, GammaParams, RenderError, UiPassState, WgpuUiRenderer, ortho_projection,
};
use skrifa::MetadataProvider;

#[test]
fn reverse_z_world_panel_compares_against_scene_depth() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let reverse = WORLD_TARGET.with_depth_compare(wgpu::CompareFunction::GreaterEqual);
    let world = UiSurface::WorldSpace3D {
        width: 128.0,
        height: 128.0,
        pixels_per_unit: 64.0,
        raster_scale: 1.0,
        model_matrix: glam::Mat4::from_translation(glam::vec3(0.0, 0.0, 0.75)).to_cols_array_2d(),
    };
    let mut list = DrawList::new();
    list.push(quad(Rect::new(0.0, 0.0, 64.0, 128.0), GREEN));
    let mut farther = IDENTITY;
    farther[3][2] = -32.0;
    list.push_transform(farther);
    list.push(quad(Rect::new(64.0, 0.0, 64.0, 128.0), RED));
    list.push(DrawCmd::PopTransform);

    for (target, depth, left, right) in [
        (WORLD_TARGET, 0.5, [0; 4], [255, 0, 0, 255]),
        (reverse, 0.5, [0, 255, 0, 255], [0; 4]),
        (reverse, 0.75, [0, 255, 0, 255], [0; 4]),
    ] {
        renderer
            .prepare(&mut state, &queue, &list, target, world)
            .unwrap();
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [IDENTITY],
            (target, Some(depth)),
        );
        assert_eq!(at(&pixels, 32, 64), left);
        assert_eq!(at(&pixels, 96, 64), right);
    }
}

#[test]
fn reverse_z_screen_hud_stays_in_front_of_depth_and_cull_mode_is_part_of_the_key() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    list.push(quad(Rect::new(8.0, 8.0, 16.0, 16.0), GREEN));
    list.push_transform(
        glam::Mat4::from_translation(glam::vec3(24.0, 0.0, 100.0)).to_cols_array_2d(),
    );
    list.push(quad(Rect::new(8.0, 8.0, 16.0, 16.0), GREEN));
    list.push(DrawCmd::PopTransform);
    for (compare, depth) in [
        (wgpu::CompareFunction::Less, 0.1),
        (wgpu::CompareFunction::LessEqual, 0.1),
        (wgpu::CompareFunction::Greater, 0.9),
        (wgpu::CompareFunction::GreaterEqual, 0.9),
    ] {
        let target = WORLD_TARGET.with_depth_compare(compare);
        let mut draw = |target| {
            renderer
                .prepare(&mut state, &queue, &list, target, SURFACE)
                .unwrap();
            let mut encoder = device.create_command_encoder(&Default::default());
            let readback = record_pixels(&device, &mut encoder, target, Some(depth), |pass| {
                renderer
                    .render_screen(&state, &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]))
                    .unwrap();
            });
            let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
            [at(&pixels, 12, 12), at(&pixels, 36, 12)]
        };
        assert_eq!(draw(target), [[0, 255, 0, 255]; 2]);
        assert_eq!(
            draw(target.with_cull_mode(Some(wgpu::Face::Back))),
            [[0, 255, 0, 255]; 2]
        );
        assert_eq!(
            draw(target.with_cull_mode(Some(wgpu::Face::Front))),
            [[0; 4]; 2]
        );
    }
}

#[test]
fn right_handed_world_panels_have_positive_z_front_faces() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let mut list = DrawList::new();
    list.push(quad(Rect::new(0.0, 0.0, 128.0, 128.0), GREEN));
    let camera = glam::camera::rh::proj::directx::orthographic(-1.0, 1.0, -1.0, 1.0, 0.1, 10.0);
    for (orientation, front) in [(0.0, true), (std::f32::consts::PI, false)] {
        let model = glam::Mat4::from_translation(glam::vec3(0.0, 0.0, -2.0))
            * glam::Mat4::from_rotation_y(orientation);
        let world = UiSurface::WorldSpace3D {
            width: 128.0,
            height: 128.0,
            pixels_per_unit: 64.0,
            raster_scale: 1.0,
            model_matrix: model.to_cols_array_2d(),
        };
        for (face, culled) in [(wgpu::Face::Front, front), (wgpu::Face::Back, !front)] {
            let target = WORLD_TARGET.with_cull_mode(Some(face));
            renderer
                .prepare(&mut state, &queue, &list, target, world)
                .unwrap();
            let pixels = render_pixels(
                &device,
                &queue,
                &renderer,
                &state,
                [camera.to_cols_array_2d()],
                (target, Some(1.0)),
            );
            assert_eq!(
                at(&pixels, 64, 64),
                if culled { [0; 4] } else { [0, 255, 0, 255] }
            );
        }
    }
}

#[test]
fn depth_writes_and_stencil_reference_are_applied_by_builtin_pipelines() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut front = renderer.create_pass_state();
    let mut behind = renderer.create_pass_state();
    let reverse = WORLD_TARGET.with_depth_compare(wgpu::CompareFunction::Greater);
    let bounds = Rect::new(8.0, 8.0, 16.0, 16.0);
    let mut green = DrawList::new();
    green.push(quad(bounds, GREEN));
    let mut red = DrawList::new();
    red.push(quad(bounds, RED));
    renderer
        .prepare(&mut behind, &queue, &red, reverse, SURFACE)
        .unwrap();
    let projected = |z| {
        let mut matrix = projection();
        matrix[3][2] = z;
        matrix
    };
    for (write, expected) in [(false, [255, 0, 0, 255]), (true, [0, 255, 0, 255])] {
        renderer
            .prepare(
                &mut front,
                &queue,
                &green,
                reverse.with_depth_write(write),
                SURFACE,
            )
            .unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let readback = record_pixels(&device, &mut encoder, reverse, Some(0.25), |pass| {
            let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]);
            renderer
                .render_with_projection(&front, &mut ui, projected(0.75))
                .unwrap();
            renderer
                .render_with_projection(&behind, &mut ui, projected(0.5))
                .unwrap();
        });
        let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
        assert_eq!(at(&pixels, 12, 12), expected);
    }

    let face = wgpu::StencilFaceState {
        compare: wgpu::CompareFunction::Equal,
        ..wgpu::StencilFaceState::IGNORE
    };
    let stencil = wgpu::StencilState {
        front: face,
        back: wgpu::StencilFaceState {
            compare: wgpu::CompareFunction::NotEqual,
            ..face
        },
        read_mask: 0xff,
        write_mask: 0,
    };
    assert!(matches!(
        renderer.validate_target(reverse.with_stencil(stencil.clone())),
        Err(RenderError::InvalidDepthStencil)
    ));
    let target = TARGET
        .with_depth_format(wgpu::TextureFormat::Depth24PlusStencil8)
        .with_stencil(stencil);
    renderer
        .prepare(&mut front, &queue, &green, target, SURFACE)
        .unwrap();
    for (reference, expected) in [(0, [0, 255, 0, 255]), (1, [0; 4])] {
        let mut encoder = device.create_command_encoder(&Default::default());
        let pixels = record_pixels(&device, &mut encoder, target, Some(1.0), |pass| {
            pass.set_stencil_reference(reference);
            renderer
                .render_screen(&front, &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]))
                .unwrap();
        });
        let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &pixels);
        assert_eq!(at(&pixels, 12, 12), expected);
    }
}

#[test]
fn transparent_builtin_fragments_leave_depth_and_stencil_unwritten() {
    use fret_render::{
        BgImageRomTemplate, Icon, IconPath, IconStyle, PaintInkRef, PaintTemplateId,
        PaintThemeContextId, QuadPaint,
    };
    use wgpu::{CompareFunction as Compare, StencilOperation as Op};

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut near = renderer.create_pass_state();
    let mut far = renderer.create_pass_state();
    let rounded = Rect::new(8.0, 8.0, 24.0, 24.0);
    let glyph = Rect::new(48.0, 8.0, 24.0, 24.0);
    let mut foreground = DrawList::new();
    foreground.push_quad(
        rounded,
        GREEN,
        Default::default(),
        1.0,
        QuadPaint::default().with(|paint| paint.corners = Corners::all(12.0)),
    );
    let icon = Icon::new([IconPath::new(
        "M0 0H24V24H0Z M6 6V18H18V6Z",
        IconStyle::Fill,
    )]);
    foreground.push_icon(&icon, glyph, GREEN);
    let id = TextureId(1);
    let image = texture(
        &device,
        2,
        1,
        FORMAT,
        wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    );
    put(&queue, &image, &[0, 255, 0, 0, 0, 255, 0, 255]);
    renderer
        .register_external_texture(id, texture_desc(&image))
        .unwrap();
    foreground.push(sprite(id.0, Rect::new(8.0, 48.0, 24.0, 24.0), Color::WHITE));
    foreground.push(external(
        id.0,
        Rect::new(48.0, 48.0, 24.0, 24.0),
        Color::WHITE,
    ));
    let bg = foreground
        .paint_payloads_mut()
        .resolve_bg_image(
            PaintTemplateId(0),
            PaintThemeContextId(0),
            &BgImageRomTemplate {
                asset_id: id.0,
                tint: PaintInkRef(0),
                fit: 0,
                repeat: 0,
                sampling: 0,
                flags: 0,
                slice_insets: [0.0; 4],
            },
            |_, _| [1.0; 4],
        )
        .unwrap();
    assert!(foreground.push_bg_image(
        Rect::new(88.0, 48.0, 24.0, 24.0),
        bg,
        Default::default(),
        1.0,
        false
    ));
    let mut background = DrawList::new();
    background.push(quad(Rect::new(0.0, 0.0, SIDE as f32, SIDE as f32), RED));
    let surface = UiSurface::WorldSpace3D {
        width: SIDE as f32,
        height: SIDE as f32,
        pixels_per_unit: 1.0,
        raster_scale: 1.0,
        model_matrix: IDENTITY,
    };
    let stencil = |compare, pass_op, write_mask| {
        let face = wgpu::StencilFaceState {
            compare,
            pass_op,
            ..wgpu::StencilFaceState::IGNORE
        };
        wgpu::StencilState {
            front: face,
            back: face,
            read_mask: 0xff,
            write_mask,
        }
    };
    let stencil_target = TARGET.with_depth_format(wgpu::TextureFormat::Depth24PlusStencil8);
    let [near_projection, far_projection] = [0.25, 0.75].map(|z| {
        let mut matrix = IDENTITY;
        matrix[0][0] = 2.0 / SIDE as f32;
        matrix[1][1] = 2.0 / SIDE as f32;
        matrix[3][2] = z;
        matrix
    });
    for (front, back) in [
        (WORLD_TARGET.with_depth_write(true), WORLD_TARGET),
        (
            stencil_target.with_stencil(stencil(Compare::Always, Op::Replace, 0xff)),
            stencil_target.with_stencil(stencil(Compare::NotEqual, Op::Keep, 0)),
        ),
    ] {
        renderer
            .prepare(&mut near, &queue, &foreground, front, surface)
            .unwrap();
        renderer
            .prepare(&mut far, &queue, &background, back, surface)
            .unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let readback = record_pixels(&device, &mut encoder, front, Some(1.0), |pass| {
            pass.set_stencil_reference(1);
            let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]).with_stencil_reference(1);
            renderer
                .render_with_projection(&near, &mut ui, near_projection)
                .unwrap();
            renderer
                .render_with_projection(&far, &mut ui, far_projection)
                .unwrap();
        });
        let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
        for (x, y) in [(8, 8), (60, 20), (10, 60), (50, 60), (90, 60)] {
            assert_eq!(
                at(&pixels, x, y),
                [255, 0, 0, 255],
                "transparent fragment at ({x}, {y}) on {front:?}"
            );
        }
        for (x, y) in [(20, 20), (51, 20), (30, 60), (70, 60), (110, 60)] {
            assert_eq!(
                at(&pixels, x, y),
                [0, 255, 0, 255],
                "covered fragment at ({x}, {y}) on {front:?}"
            );
        }
    }
}

#[test]
fn two_pass_blends_apply_depth_and_stencil_writes_on_the_source_draw() {
    use fret_render::BlendMode;
    use wgpu::{CompareFunction as Compare, StencilOperation as Op};

    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut base = renderer.create_pass_state();
    let mut isolated = renderer.create_pass_state();
    let mut counter = renderer.create_pass_state();
    let bounds = Rect::new(8.0, 8.0, 24.0, 24.0);
    let target = TARGET.with_depth_format(wgpu::TextureFormat::Depth24PlusStencil8);
    let stencil = |pass_op| {
        let face = wgpu::StencilFaceState {
            compare: Compare::Equal,
            pass_op,
            ..wgpu::StencilFaceState::IGNORE
        };
        wgpu::StencilState {
            front: face,
            back: face,
            read_mask: 0xff,
            write_mask: 0xff,
        }
    };
    let projected = |z| {
        let mut matrix = projection();
        matrix[3][2] = z;
        matrix
    };
    let mut list = DrawList::new();
    list.push(quad(bounds, Color::from_linear(0.25, 0.25, 0.25, 1.0)));
    renderer
        .prepare(&mut base, &queue, &list, target, SURFACE)
        .unwrap();
    list.clear();
    list.push(quad(Rect::new(16.0, 8.0, 16.0, 24.0), GREEN));
    renderer
        .prepare(
            &mut counter,
            &queue,
            &list,
            target
                .with_depth_compare(Compare::Always)
                .with_stencil(stencil(Op::Keep)),
            SURFACE,
        )
        .unwrap();

    for (compare, clear_depth) in [(Compare::Less, 1.0), (Compare::Greater, 0.0)] {
        for (mode, value) in [(BlendMode::Screen, 159_u8), (BlendMode::Multiply, 32)] {
            let blend_target = target
                .with_depth_compare(compare)
                .with_depth_write(true)
                .with_stencil(stencil(Op::IncrementClamp));
            list.clear();
            list.push(DrawCmd::PushLayer {
                opacity: 1.0,
                blend_mode: mode,
                bounds,
                effect: None,
            });
            list.push(quad(bounds, Color::from_linear(0.5, 0.5, 0.5, 1.0)));
            list.push(DrawCmd::PopLayer);
            renderer
                .prepare(&mut isolated, &queue, &list, blend_target, SURFACE)
                .unwrap();
            let mut encoder = device.create_command_encoder(&Default::default());
            renderer
                .prepare_layers(
                    &mut isolated,
                    &mut encoder,
                    [SIDE; 2],
                    fret_wgpu::BackdropSource::Clear(wgpu::Color::TRANSPARENT),
                )
                .unwrap();
            let readback =
                record_pixels(&device, &mut encoder, target, Some(clear_depth), |pass| {
                    pass.set_stencil_reference(0);
                    {
                        let mut ui = fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]);
                        renderer
                            .render_with_projection(&base, &mut ui, projected(0.0))
                            .unwrap();
                        renderer
                            .render_with_projection(&isolated, &mut ui, projected(0.5))
                            .unwrap();
                    }
                    pass.set_stencil_reference(1);
                    renderer
                        .render_screen(&counter, &mut fret_wgpu::UiRenderPass::new(pass, [SIDE; 2]))
                        .unwrap();
                });
            let pixels = read_pixels(&device, queue.submit([encoder.finish()]), &readback);
            let pixel = at(&pixels, 12, 12);
            assert!(
                pixel[..3].iter().all(|v| v.abs_diff(value) <= 1),
                "{compare:?} {mode:?}: {pixel:?}"
            );
            assert_eq!(pixel[3], 255);
            assert_eq!(
                at(&pixels, 20, 12),
                [0, 255, 0, 255],
                "stencil must advance once"
            );
        }
    }
}

#[test]
fn world_panel_reuses_geometry_when_its_model_matrix_moves() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut panel = renderer.create_pass_state();
    let list = static_panel(GREEN);
    let surface = |matrix: glam::Mat4| UiSurface::WorldSpace3D {
        width: SIDE as f32,
        height: SIDE as f32,
        pixels_per_unit: SIDE as f32 / 2.0,
        raster_scale: 1.0,
        model_matrix: matrix.to_cols_array_2d(),
    };
    let first = renderer
        .prepare(
            &mut panel,
            &queue,
            &list,
            WORLD_TARGET,
            surface(glam::Mat4::IDENTITY),
        )
        .unwrap();
    assert_eq!(first.quad_instances, 1_000);
    assert!(first.instance_upload_bytes > 0);
    let pixels = |renderer: &WgpuUiRenderer, state: &UiPassState| {
        render_pixels(
            &device,
            &queue,
            renderer,
            state,
            [IDENTITY],
            (WORLD_TARGET, None),
        )
    };
    let initial = pixels(&renderer, &panel);
    assert_eq!(at(&initial, 8, 8), [0, 255, 0, 255]);
    assert_eq!(at(&initial, 101, 101), [0; 4]);
    let transform = glam::Mat4::from_translation(glam::vec3(0.1, -0.1, 0.0))
        * glam::Mat4::from_rotation_z(std::f32::consts::PI);
    assert_no_upload(
        renderer
            .prepare(&mut panel, &queue, &list, WORLD_TARGET, surface(transform))
            .unwrap(),
    );
    let moved = pixels(&renderer, &panel);
    assert_eq!(at(&moved, 8, 8), [0; 4]);
    assert_eq!(at(&moved, 101, 101), [0, 255, 0, 255]);
}

#[test]
fn fractional_dpi_scissor_stays_within_the_attachment_and_skips_empty_draws() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let material =
        register_solid_material(&device, &mut renderer, "@test/scissor", TARGET, false, true);
    let logical = 103.0;
    let surface = UiSurface::Offscreen {
        width: logical,
        height: logical,
        scale_factor: 1.25,
    };
    let full = Rect::new(0.0, 0.0, logical, logical);
    let mut list = DrawList::new();
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        84.0, 84.0, 19.0, 19.0,
    ))));
    solid_material(&mut list, material, full, GREEN, 1.0);
    list.push(DrawCmd::PopClip);
    list.push(quad(Rect::new(8.0, 8.0, 16.0, 16.0), Color::WHITE));
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        102.5, 0.0, 0.5, logical,
    ))));
    solid_material(&mut list, material, full, Color::WHITE, 1.0);
    list.push(DrawCmd::PopClip);

    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, surface)
        .unwrap();
    // Under the actual 1.25x attachment projection (102.4 logical units across 128px),
    // [102.5..103.0] lies outside the attachment and is skipped cleanly without validation errors.
    let attachment_logical = SIDE as f32 / 1.25;
    let matrices = [ortho_projection(attachment_logical, attachment_logical)];
    let pixels = render_pixels(&device, &queue, &renderer, &state, matrices, (TARGET, None));
    assert_eq!(at(&pixels, SIDE - 1, SIDE - 1), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, SIDE - 1, 16), [0; 4]);
    assert_eq!(at(&pixels, 16, 16), [255; 4]);

    // When projected with ortho_projection(103.0, 103.0) onto 128px, [102.5..103.0] genuinely
    // maps to [127.38..128.0) covering pixel 127, matching regular quads and shader-clipped draws.
    let stretched = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [ortho_projection(logical, logical)],
        (TARGET, None),
    );
    assert_eq!(at(&stretched, SIDE - 2, SIDE - 1), [0, 255, 0, 255]);
    assert_eq!(at(&stretched, SIDE - 1, SIDE - 1), [255; 4]);
    assert_eq!(at(&stretched, SIDE - 1, 16), [255; 4]);
    assert_eq!(at(&stretched, 16, 16), [255; 4]);
    // The last material fits the estimated extent, but recording clamps it away when the
    // actual attachment projection falls past x = 128. Prepared statistics count candidate batches.
    assert_eq!(stats.custom_materials, 2);
    assert_eq!(stats.draw_calls, 3);
    assert_eq!(
        stats.batch_breaks.count(BatchBreakReason::HardwareScissor),
        2
    );
}

#[test]
fn retained_frame_keeps_each_projection_in_one_submit() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    let side = SIDE as f32;
    let surface = UiSurface::Offscreen {
        width: side,
        height: side,
        scale_factor: 1.0,
    };
    let mut list = DrawList::new();
    list.push(quad(Rect::new(8.0, 8.0, 8.0, 8.0), Color::WHITE));
    renderer
        .prepare(&mut state, &queue, &list, TARGET, surface)
        .unwrap();
    let translated = |x: u32| {
        let mut matrix = ortho_projection(side, side);
        matrix[3][0] += 2.0 * x as f32 / side;
        matrix
    };

    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [translated(0), translated(32)],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 12, 12), [255; 4]);
    assert_eq!(at(&pixels, 44, 12), [255; 4]);
    for offset in [0, 4, 8, 12] {
        let pixels = render_pixels(
            &device,
            &queue,
            &renderer,
            &state,
            [translated(offset)],
            (TARGET, None),
        );
        assert_eq!(at(&pixels, 12 + offset, 12), [255; 4]);
        assert_eq!(at(&pixels, 44, 12), [0; 4]);
    }

    let offsets = [0, 16, 32, 48, 64, 80];
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        offsets.map(translated),
        (TARGET, None),
    );
    for offset in offsets {
        assert_eq!(at(&pixels, 12 + offset, 12), [255; 4]);
    }
}

#[test]
fn offscreen_primitives_sample_clip_and_blend_with_perspective_depth() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    renderer.set_gamma(GammaParams::from_gamma_and_contrast(1.8, 0.1));
    let surface = UiSurface::Offscreen {
        width: SIDE as f32,
        height: SIDE as f32,
        scale_factor: 1.0,
    };
    let projection = ortho_projection(SIDE as f32, SIDE as f32);
    let red = Color::from_linear(1.0, 0.0, 0.0, 1.0);
    let green = Color::from_linear(0.0, 1.0, 0.0, 1.0);
    let blue = Color::from_linear(0.0, 0.0, 1.0, 1.0);
    let usage = wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING;
    let sprite = texture(&device, 6, 6, FORMAT, usage);
    let sprite_bytes: [[u8; 4]; 36] = std::array::from_fn(|i| match (i % 6, i / 6) {
        (0..=1, _) => [255, 0, 0, 255],
        (4..=5, _) => [0, 0, 255, 255],
        (_, 0..=1) => [255, 255, 0, 255],
        (_, 4..=5) => [0, 255, 255, 255],
        _ => [0, 255, 0, 255],
    });
    put(&queue, &sprite, bytemuck::cast_slice(&sprite_bytes));
    renderer
        .register_external_texture(TextureId(1), texture_desc(&sprite))
        .unwrap();
    let external = texture(&device, 1, 1, FORMAT, usage);
    put(&queue, &external, &[255, 0, 255, 255]);
    renderer
        .register_external_texture(TextureId(2), texture_desc(&external))
        .unwrap();
    let material =
        register_solid_material(&device, &mut renderer, "@test/solid", TARGET, true, true);

    let mut list = DrawList::default();
    let drop_decoration = add_shadow(&mut list, 3.0, false);
    let inset_decoration = add_shadow(&mut list, 3.0, true);
    list.push_quad(
        Rect::new(8.0, 8.0, 24.0, 24.0),
        red,
        fret_render::BorderWidths([3.0, 1.0, 2.0, 4.0]),
        1.0,
        fret_render::QuadPaint::default().with(|paint| {
            paint.border_color = green;
            paint.corners = Corners::all(6.0);
            paint.decoration = Some(drop_decoration);
        }),
    );
    list.push_quad(
        Rect::new(44.0, 8.0, 24.0, 24.0),
        Color::WHITE,
        fret_render::BorderWidths::default(),
        1.0,
        fret_render::QuadPaint::default().with(|paint| {
            paint.border_color = Color::TRANSPARENT;
            paint.corners = Corners::all(4.0);
            paint.decoration = Some(inset_decoration);
        }),
    );
    let drop_shadow = |list: &mut DrawList, x, opacity| {
        list.push_quad(
            Rect::new(x, 8.0, 24.0, 24.0),
            Color::TRANSPARENT,
            fret_render::BorderWidths::default(),
            opacity,
            fret_render::QuadPaint::default().with(|paint| {
                paint.border_color = Color::TRANSPARENT;
                paint.corners = Corners::all(4.0);
                paint.decoration = Some(drop_decoration);
            }),
        )
    };
    drop_shadow(&mut list, 84.0, 1.0);
    drop_shadow(&mut list, 84.0, 0.5);
    list.push_sprite(
        Rect::new(8.0, 44.0, 32.0, 24.0),
        TextureId(1),
        UvRect::FULL,
        Color::WHITE,
        fret_render::TexturePaint::default()
            .with(|paint| paint.nine_slice = Some(NineSliceInsets::all(2.0))),
    );
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        52.0, 46.0, 18.0, 18.0,
    ))));
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        55.0, 50.0, 20.0, 10.0,
    ))));
    list.push_external_texture(
        Rect::new(48.0, 44.0, 26.0, 24.0),
        TextureId(2),
        UvRect::FULL,
        Color::WHITE,
        Corners::default(),
    );
    list.push(DrawCmd::PopClip);
    list.push(DrawCmd::PopClip);
    list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        87.0, 44.0, 8.0, 10.0,
    ))));
    solid_material(
        &mut list,
        material,
        Rect::new(82.0, 44.0, 20.0, 24.0),
        green,
        1.0,
    );
    list.push(DrawCmd::PopClip);
    let ahem = skrifa::FontRef::from_index(font_test_data::AHEM, 0).unwrap();
    list.push_glyph_run(
        &[PositionedGlyph {
            key: GlyphKey {
                font_id: 0,
                glyph_id: ahem.charmap().map('A').unwrap_or_default().to_u32() as u16,
                size_px_q4: 256,
            },
            x: 8.0,
            y: 100.0,
        }],
        blue,
    );
    list.push_glyph_run(
        &[PositionedGlyph {
            key: GlyphKey {
                font_id: 1,
                glyph_id: 2,
                size_px_q4: 256,
            },
            x: 40.0,
            y: 100.0,
        }],
        Color::WHITE,
    );
    let noto = skrifa::FontRef::from_index(ttf_noto_sans::REGULAR, 0).unwrap();
    list.push_glyph_run(
        &[PositionedGlyph {
            key: GlyphKey {
                font_id: 2,
                glyph_id: noto.charmap().map('O').unwrap_or_default().to_u32() as u16,
                size_px_q4: 384,
            },
            x: 68.0,
            y: 100.0,
        }],
        Color::WHITE,
    );
    let mut shift = IDENTITY;
    shift[3][0] = -10.0;
    list.push_transform(shift);
    list.push(quad(Rect::new(110.0, 82.0, 12.0, 12.0), red));
    list.push(DrawCmd::PopTransform);
    let stats = renderer
        .prepare_with_resolver(
            &mut state,
            &queue,
            &list,
            TARGET,
            surface,
            &font_resolver(|id| {
                [
                    font_test_data::AHEM,
                    font_test_data::CBDT,
                    ttf_noto_sans::REGULAR,
                ]
                .get(id as usize)
                .map(|&data| FontSource {
                    data,
                    index: 0,
                    normalized_coords: &[],
                    embolden: false,
                    skew_degrees: None,
                })
            }),
        )
        .unwrap();
    assert_eq!(stats.glyph_instances, 3);
    assert_eq!(stats.sprite_instances, 1);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 20, 20), [255, 0, 0, 255]);
    assert_eq!(at(&pixels, 9, 20), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, 30, 20), [255, 0, 0, 255]);
    assert!(at(&pixels, 8, 8)[1] < 20, "rounded corner");
    assert!(
        (1..100).contains(&at(&pixels, 6, 20)[3]),
        "drop shadow outside rect"
    );
    assert!(
        at(&pixels, 44, 20)[0] < at(&pixels, 56, 20)[0],
        "inset edge is darker"
    );
    assert!(
        (152..=161).contains(&at(&pixels, 96, 20)[3]),
        "full and half-opacity shadows composite under transparent fills"
    );
    assert_eq!(at(&pixels, 8, 53), [255, 0, 0, 255]);
    assert_eq!(at(&pixels, 20, 53), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, 39, 53), [0, 0, 255, 255]);
    assert_eq!(at(&pixels, 20, 44), [255, 255, 0, 255]);
    assert_eq!(at(&pixels, 56, 53), [255, 0, 255, 255]);
    assert_eq!(at(&pixels, 71, 53), [0; 4]);
    assert_eq!(at(&pixels, 54, 53), [0; 4]);
    assert_eq!(at(&pixels, 88, 48), [0, 255, 0, 255]);
    assert_eq!(at(&pixels, 86, 48), [0; 4]);
    assert_eq!(at(&pixels, 15, 94), [0, 0, 255, 255]);
    assert!(
        (85..102).any(|y| (40..60).any(|x| {
            let [red, green, blue, alpha] = at(&pixels, x, y);
            alpha > 0 && (red != green || green != blue)
        })),
        "RGBA glyph retains its color"
    );
    assert!((82..101).any(|y| (68..88).any(|x| at(&pixels, x, y)[3] > 200)));
    assert_eq!(
        at(&pixels, 78, 91),
        [0; 4],
        "zero mask coverage in the glyph interior"
    );
    assert_eq!(at(&pixels, 104, 87), [255, 0, 0, 255]);
    assert_eq!(at(&pixels, 114, 87), [0; 4]);

    put(&queue, &external, &[0, 255, 255, 255]);
    renderer
        .prepare(&mut state, &queue, &list, TARGET, surface)
        .unwrap();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [projection],
        (TARGET, None),
    );
    assert_eq!(at(&pixels, 56, 53), [0, 255, 255, 255]);

    list.clear();
    list.push(quad(Rect::new(0.0, 0.0, 64.0, 64.0), red));
    let mut away = IDENTITY;
    away[3][2] = -16.0;
    list.push_transform(away);
    list.push(quad(Rect::new(0.0, 0.0, 64.0, 64.0), blue));
    list.push(DrawCmd::PopTransform);
    let world = UiSurface::WorldSpace3D {
        width: 64.0,
        height: 64.0,
        pixels_per_unit: 32.0,
        raster_scale: 1.0,
        model_matrix: glam::Mat4::from_translation(glam::vec3(0.0, 0.0, -3.0)).to_cols_array_2d(),
    };
    renderer
        .prepare(&mut state, &queue, &list, WORLD_TARGET, world)
        .unwrap();
    let perspective =
        glam::camera::rh::proj::directx::perspective(60_f32.to_radians(), 1.0, 0.1, 10.0)
            .to_cols_array_2d();
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [perspective],
        (WORLD_TARGET, Some(1.0)),
    );
    assert_eq!(
        at(&pixels, 64, 64),
        [0, 0, 255, 255],
        "near UI never writes depth"
    );
    assert_eq!(
        at(&pixels, 28, 64),
        [255, 0, 0, 255],
        "near quad is wider in perspective"
    );
    assert_eq!(at(&pixels, 5, 64), [0; 4]);
    let pixels = render_pixels(
        &device,
        &queue,
        &renderer,
        &state,
        [perspective],
        (WORLD_TARGET, Some(0.5)),
    );
    assert_eq!(
        at(&pixels, 64, 64),
        [0; 4],
        "existing scene depth occludes the world panel"
    );
}

#[test]
fn sample_count_builder_uses_enabled_device_and_formats() {
    use wgpu::{DownlevelFlags, Features, TextureFormatFeatureFlags as Flags};

    let extension = Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
    for required_features in [Features::empty(), extension] {
        let Some((adapter, device, _)) = isolated_gpu_with_features(required_features) else {
            continue;
        };
        let renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let native = device.features().contains(extension)
            || !adapter
                .get_downlevel_capabilities()
                .flags
                .contains(DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT);
        let supported = |format: wgpu::TextureFormat| {
            let actual = adapter.get_texture_format_features(format).flags;
            if native {
                actual
            } else {
                actual & format.guaranteed_format_features(device.features()).flags
            }
        };
        for count in [1, 2, 4, 8] {
            let works = |flags: Flags| flags.sample_count_supported(count);
            assert_eq!(
                TARGET.with_sample_count(count, &renderer).is_ok(),
                works(supported(FORMAT))
            );
            assert_eq!(
                WORLD_TARGET.with_sample_count(count, &renderer).is_ok(),
                works(supported(FORMAT)) && works(supported(wgpu::TextureFormat::Depth32Float))
            );
        }
    }
}

#[test]
fn depth_stencil_format_requires_the_enabled_device_feature() {
    let (adapter, device, queue) = headless_gpu();
    let format = wgpu::TextureFormat::Depth32FloatStencil8;
    let target = TARGET.with_depth_format(format);
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut state = renderer.create_pass_state();
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &static_panel(GREEN), target, SURFACE),
        Err(RenderError::InvalidDepthStencil)
    ));

    if let Some((adapter, device, queue)) = isolated_gpu_with_features(format.required_features()) {
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        renderer
            .prepare(&mut state, &queue, &static_panel(GREEN), target, SURFACE)
            .unwrap();
    }
}
