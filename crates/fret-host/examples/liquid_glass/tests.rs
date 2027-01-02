//! Headless draw-list, interaction, GPU, and CPU render tests for the Liquid Glass example.

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeKind, NodeStyle, PointerButton,
    PointerId, UiTree,
};
use fret_render::{
    DrawCmd, DrawList, Rect,
    liquid_glass::{
        LIQUID_GLASS_FLAG_INCREASE_CONTRAST, LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY,
        LiquidGlassParams,
    },
};

use super::{
    app::{LiquidGlassApp, create_text_cache},
    scene::{OpticalPreset, WINDOW_SIZE},
};

fn new_app() -> LiquidGlassApp {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    LiquidGlassApp::new(root)
}

fn collect_liquid_glass_payloads(list: &DrawList) -> Vec<(Rect, LiquidGlassParams)> {
    list.commands()
        .iter()
        .filter_map(|cmd| {
            let DrawCmd::CustomMaterial {
                bounds, payload, ..
            } = *cmd
            else {
                return None;
            };
            let bytes = list.material_payload(payload)?;
            assert_eq!(
                bytes.len(),
                64,
                "Liquid Glass CustomMaterial payload must be 64 bytes"
            );
            let params = LiquidGlassParams::from_payload_bytes(bytes)
                .expect("64-byte Liquid Glass payload must decode cleanly");
            Some((bounds, params))
        })
        .collect()
}

#[test]
fn draw_list_contains_liquid_glass_custom_material_payloads() {
    let mut app = new_app();
    let mut text = create_text_cache();
    let bounds = Rect::new(0.0, 0.0, WINDOW_SIZE[0] as f32, WINDOW_SIZE[1] as f32);
    let mut list = DrawList::new();

    app.build_draw_list(bounds, 2.0, &mut text, &mut list);

    let glyph_runs = list
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::GlyphRun { .. }))
        .count();
    assert!(
        glyph_runs >= 20,
        "showcase draw list must emit shaped glyph runs for hero, icons, lens, and Control Center; got {glyph_runs}"
    );

    let materials = collect_liquid_glass_payloads(&list);
    assert_eq!(
        materials.len(),
        3,
        "expected seam probe, Control Center card, and draggable glass lens"
    );

    let layout = app.scene.layout();
    assert_eq!(materials[0].0, layout.seam_pill);
    assert_eq!(
        materials[0].1,
        app.scene.active_seam_pill_params().sanitized()
    );
    assert_eq!(materials[1].0, layout.control_center);
    assert_eq!(
        materials[1].1,
        app.scene.active_control_center_params().sanitized()
    );
    assert_eq!(materials[2].0, layout.lens);
    assert_eq!(materials[2].1, app.scene.active_lens_params().sanitized());
}

#[test]
fn interaction_drag_presets_and_accessibility_update_payloads() {
    let mut app = new_app();
    let mut text = create_text_cache();
    let bounds = Rect::new(0.0, 0.0, WINDOW_SIZE[0] as f32, WINDOW_SIZE[1] as f32);
    app.scene.set_viewport(bounds);

    // 1. Click and drag the floating glass lens to a new position.
    let initial_lens = app.scene.layout().lens;
    let grab_point = [initial_lens.x + 60.0, initial_lens.y + 40.0];
    assert!(app.scene.handle_input(&InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: grab_point,
        button: PointerButton::Primary,
    }));
    assert!(app.scene.handle_input(&InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: [grab_point[0] + 120.0, grab_point[1] + 85.0],
        delta: [120.0, 85.0],
    }));
    assert!(app.scene.handle_input(&InputEvent::PointerUp {
        id: PointerId::Mouse,
        point: [grab_point[0] + 120.0, grab_point[1] + 85.0],
        button: PointerButton::Primary,
    }));
    let moved_lens = app.scene.layout().lens;
    assert!((moved_lens.x - (initial_lens.x + 120.0)).abs() < 1e-3);
    assert!((moved_lens.y - (initial_lens.y + 85.0)).abs() < 1e-3);

    // 2. Switch optical preset via keyboard (`3` -> Crystal Lens) and accessibility (`T`, `C`).
    let key_down = |key: KeyCode| InputEvent::KeyDown {
        stroke: KeyStroke {
            key,
            modifiers: Modifiers::default(),
            physical_key: None,
        },
        repeat: false,
    };
    assert!(
        app.scene
            .handle_input(&key_down(KeyCode::Character("3".into())))
    );
    assert_eq!(app.scene.preset, OpticalPreset::CrystalLens);
    assert!(
        app.scene
            .handle_input(&key_down(KeyCode::Character("t".into())))
    );
    assert!(
        app.scene
            .handle_input(&key_down(KeyCode::Character("c".into())))
    );
    assert!(
        app.scene
            .handle_input(&key_down(KeyCode::Arrow(NavDirection::Right)))
    );

    let mut list = DrawList::new();
    app.build_draw_list(bounds, 2.0, &mut text, &mut list);
    let glyph_runs = list
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::GlyphRun { .. }))
        .count();
    assert!(
        glyph_runs >= 20,
        "showcase draw list must emit shaped glyph runs for hero, icons, lens, and Control Center; got {glyph_runs}"
    );

    let materials = collect_liquid_glass_payloads(&list);
    let lens_params = materials[2].1;
    assert_eq!(
        lens_params.flags,
        LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY | LIQUID_GLASS_FLAG_INCREASE_CONTRAST
    );
    assert!((lens_params.ior - LiquidGlassParams::crystal_lens().ior).abs() < 1e-5);

    // 3. Click Control Center preset button (`Dark Obsidian`) and verify update.
    let dark_rect = app.scene.layout().preset_rects[OpticalPreset::DarkObsidian.index()];
    assert!(app.scene.handle_input(&InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: [dark_rect.x + 20.0, dark_rect.y + 20.0],
        button: PointerButton::Primary,
    }));
    assert_eq!(app.scene.preset, OpticalPreset::DarkObsidian);

    // 4. Press `R` to reset back to Clear Apple at the default position.
    assert!(
        app.scene
            .handle_input(&key_down(KeyCode::Character("r".into())))
    );
    assert_eq!(app.scene.preset, OpticalPreset::ClearApple);
    assert!(!app.scene.reduce_transparency);
    assert!(!app.scene.increase_contrast);
    assert_eq!(app.scene.layout().lens, initial_lens);
}

#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
fn dump_png_path(filename: &str) -> Option<std::path::PathBuf> {
    let raw = std::env::var("FRET_DUMP_EXAMPLE_PNG").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = std::path::PathBuf::from(trimmed);
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        Some(path)
    } else {
        Some(path.join(filename))
    }
}

#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
fn write_rgba_png(path: &std::path::Path, size: [u32; 2], pixels: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create PNG output directory");
    }
    let file = std::fs::File::create(path).expect("create PNG output file");
    let writer = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, size[0], size[1]);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .expect("write PNG header")
        .write_image_data(pixels)
        .expect("write PNG pixel data");
}

#[cfg(feature = "backend-wgpu")]
#[test]
fn renders_liquid_glass_showcase_on_gpu() {
    use fret_render::{ColorTransfer, UiSurface};
    use fret_wgpu::{
        BackdropSource, GlyphAtlasPressure, PassTargetKey, PrepareConfig, Rgba8Readback,
        UiRenderPass, WgpuUiRenderer, register_liquid_glass_material_for_frame,
    };

    use super::scene::{LIQUID_GLASS_BACKDROP_PADDING, LIQUID_GLASS_BLUR_RADIUS};

    let instance = wgpu::Instance::default();
    let Some(adapter) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()
    else {
        return;
    };
    let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("liquid_glass.example.test.device"),
        ..Default::default()
    })) else {
        return;
    };
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).expect("create WgpuUiRenderer");
    if !renderer.capabilities().backdrop {
        return;
    }

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let target = PassTargetKey::new(format);
    let material_id = register_liquid_glass_material_for_frame(
        &device,
        &mut renderer,
        target,
        LIQUID_GLASS_BLUR_RADIUS,
        1.0,
        LIQUID_GLASS_BACKDROP_PADDING,
    );
    assert_ne!(material_id, fret_render::MaterialId(0));

    let logical_w = WINDOW_SIZE[0] as f32;
    let logical_h = WINDOW_SIZE[1] as f32;
    let scale = 2.0_f32;
    let phys_size = [(logical_w * scale) as u32, (logical_h * scale) as u32];
    let surface = UiSurface::Offscreen {
        width: logical_w,
        height: logical_h,
        scale_factor: scale,
    };

    let mut app = new_app();
    app.scene.set_material_id(material_id);
    let mut text = create_text_cache();
    let mut list = DrawList::new();
    app.build_draw_list(
        Rect::new(0.0, 0.0, logical_w, logical_h),
        scale,
        &mut text,
        &mut list,
    );

    let mut state = renderer.create_pass_state();
    state.set_glyph_display_transfer(ColorTransfer::Srgb);
    let mut stats = renderer
        .prepare_with(
            &mut state,
            &queue,
            &list,
            target,
            surface,
            PrepareConfig::new().with_fonts(&text),
        )
        .expect("prepare GPU Liquid Glass frame");
    // Drain the cold-atlas per-frame rasterization quota so every glyph is resident.
    for _ in 0..8 {
        if state.glyph_atlas_pressure() != GlyphAtlasPressure::WorkQuota {
            break;
        }
        stats = renderer
            .prepare_with(
                &mut state,
                &queue,
                &list,
                target,
                surface,
                PrepareConfig::new().with_fonts(&text),
            )
            .expect("warm GPU glyph atlas");
    }
    assert_eq!(
        state.glyph_atlas_pressure(),
        GlyphAtlasPressure::None,
        "all showcase glyphs must be resident in the GPU atlas"
    );
    assert_eq!(stats.custom_materials, 3);
    assert_eq!(state.backdrop_count(), 3);

    let color_texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("liquid_glass.example.test.color"),
        size: wgpu::Extent3d {
            width: phys_size[0],
            height: phys_size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let color_view = color_texture.create_view(&wgpu::TextureViewDescriptor::default());

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("liquid_glass.example.test.encoder"),
    });
    renderer
        .prepare_layers(
            &mut state,
            &mut encoder,
            phys_size,
            BackdropSource::Clear(wgpu::Color::BLACK),
        )
        .expect("prepare GPU backdrop layers");
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("liquid_glass.example.test.pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer
            .render_screen(&state, &mut UiRenderPass::new(&mut pass, phys_size))
            .expect("record GPU render pass");
    }

    let readback =
        Rgba8Readback::new(phys_size, &device.limits()).expect("create GPU RGBA readback");
    let pixels = readback
        .read(&device, &queue, encoder, &color_texture)
        .expect("read back GPU pixels");
    assert_eq!(pixels.len(), (phys_size[0] * phys_size[1] * 4) as usize);

    // Verify opaque coverage inside the draggable lens, Control Center, and seam pill.
    let layout = app.scene.layout();
    for rect in [layout.lens, layout.control_center, layout.seam_pill] {
        let px = ((rect.x + rect.width * 0.5) * scale) as usize;
        let py = ((rect.y + rect.height * 0.5) * scale) as usize;
        let idx = (py * phys_size[0] as usize + px) * 4;
        assert_eq!(pixels[idx + 3], 255, "glass surface center must be opaque");
    }

    if let Some(out_path) = dump_png_path("example_gpu.png") {
        write_rgba_png(&out_path, phys_size, &pixels);
    }
}

#[cfg(feature = "backend-cpu")]
#[test]
fn renders_liquid_glass_showcase_on_cpu() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer, LiquidGlassCpuMaterial};
    use fret_render::{Color, DamageRegion};

    use super::scene::LIQUID_GLASS_BLUR_RADIUS;

    let logical_w = WINDOW_SIZE[0] as f32;
    let logical_h = WINDOW_SIZE[1] as f32;
    let scale = 2.0_f32;
    let phys_w = (logical_w * scale) as u32;
    let phys_h = (logical_h * scale) as u32;

    let mut app = new_app();
    let mut text = create_text_cache();
    let mut list = DrawList::new();
    app.build_draw_list(
        Rect::new(0.0, 0.0, logical_w, logical_h),
        scale,
        &mut text,
        &mut list,
    );

    let mut renderer = CpuUiRenderer::new();
    renderer.set_clear_color(Color::BLACK);
    renderer.set_material_hook(Some(Box::new(LiquidGlassCpuMaterial::new(
        app.scene.material_id(),
        LIQUID_GLASS_BLUR_RADIUS,
    ))));

    let mut pixels = vec![0u8; phys_w as usize * phys_h as usize * 4];
    let stats = renderer
        .render(
            &list,
            CpuTarget::new(
                &mut pixels,
                phys_w,
                phys_h,
                phys_w as usize * 4,
                CpuPixelFormat::Rgba8Srgb,
                scale,
            ),
            DamageRegion::FULL,
            &text,
        )
        .expect("render CPU Liquid Glass showcase");
    assert_eq!(stats.unsupported_materials, 0);

    let layout = app.scene.layout();
    for rect in [layout.lens, layout.control_center, layout.seam_pill] {
        let px = ((rect.x + rect.width * 0.5) * scale) as usize;
        let py = ((rect.y + rect.height * 0.5) * scale) as usize;
        let idx = (py * phys_w as usize + px) * 4;
        assert_eq!(
            pixels[idx + 3],
            255,
            "CPU glass surface center must be opaque"
        );
    }

    if let Some(out_path) = dump_png_path("example_cpu.png") {
        write_rgba_png(&out_path, [phys_w, phys_h], &pixels);
    }
}
