//! Headless draw-list, damped spring physics, gallery scrolling, sliding tab pill, and real
//! Metal/wgpu GPU render tests for the macOS 26 Tahoe Liquid Glass flagship example.

use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeKind, NodeStyle, PointerButton,
    PointerId, UiTree,
};
use fret_render::{
    ColorTransfer, DrawCmd, DrawList, Rect, UiSurface,
    liquid_glass::{
        LIQUID_GLASS_FLAG_CAUSTIC_SHADOW, LIQUID_GLASS_FLAG_DEPTH_EFFECT,
        LIQUID_GLASS_FLAG_INCREASE_CONTRAST, LIQUID_GLASS_FLAG_INNER_SHADOW,
        LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY, LiquidGlassParams,
    },
};
use fret_wgpu::{
    BackdropSource, GlyphAtlasPressure, PassTargetKey, PrepareConfig, Rgba8Readback, UiRenderPass,
    WgpuUiRenderer, register_liquid_glass_material_for_frame,
    register_liquid_glass_morph_material_for_frame,
};

use super::{
    app::{LiquidGlassApp, create_text_cache},
    scene::{LIQUID_GLASS_BACKDROP_PADDING, LIQUID_GLASS_BLUR_RADIUS, OpticalPreset, WINDOW_SIZE},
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

fn advance_until_settled(app: &mut LiquidGlassApp) -> usize {
    let mut frames = 0;
    while app.scene.has_active_springs() && frames < 240 {
        app.scene.step_springs(1.0 / 60.0);
        frames += 1;
    }
    frames
}

#[test]
fn draw_list_contains_full_bleed_gallery_and_liquid_glass_chrome() {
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
        "showcase draw list must emit shaped glyph runs for header, mode bar, 6 gallery cards, lens, and tab bar; got {glyph_runs}"
    );

    let materials = collect_liquid_glass_payloads(&list);
    assert_eq!(
        materials.len(),
        6,
        "expected brand pill, mode bar, a11y pill, tab bar, search droplet, and morphing lens+droplet"
    );

    let layout = app.scene.layout();
    assert!(
        layout.is_morph_fused(),
        "default layout must showcase the draggable lens mid-morph fused with the satellite droplet"
    );
    // Verify colorful photo cards directly overlap both top floating bars and bottom Tab Bar.
    assert!(
        layout.photo_cards[0].y < layout.brand_pill.y,
        "top row of photos must extend directly behind the top floating glass bars"
    );
    assert!(
        layout.photo_cards[4].y + layout.photo_cards[4].height
            > layout.tab_bar.y + layout.tab_bar.height,
        "bottom row of photos must extend directly behind the bottom floating Tab Bar"
    );
    assert_eq!(materials[0].0, layout.brand_pill);
    assert_eq!(materials[1].0, layout.mode_bar);
    assert_eq!(materials[2].0, layout.a11y_bar);
    assert_eq!(materials[3].0, layout.tab_bar);
    assert_eq!(materials[4].0, layout.search_button);
    let expected_morph_bounds = app.scene.active_morph_group().bounding_rect().unwrap();
    assert_eq!(materials[5].0, expected_morph_bounds);
    assert_eq!(materials[5].1, app.scene.active_lens_params().sanitized());
}

#[test]
fn interaction_springs_scroll_tabs_squish_morph_and_accessibility() {
    let mut app = new_app();
    let mut text = create_text_cache();
    let bounds = Rect::new(0.0, 0.0, WINDOW_SIZE[0] as f32, WINDOW_SIZE[1] as f32);
    app.scene.set_viewport(bounds);
    assert!(
        !app.scene.has_active_springs(),
        "idle startup state must have zero active springs"
    );

    // 1. Mouse-wheel scroll slides the 6-card photography gallery behind the floating glass bars.
    let initial_card_y = app.scene.layout().photo_cards[0].y;
    assert!(app.scene.handle_input(&InputEvent::Wheel {
        id: PointerId::Mouse,
        point: [580.0, 350.0],
        delta: [0.0, -90.0],
        modifiers: Modifiers::default(),
    }));
    assert!(app.scene.has_active_springs());
    advance_until_settled(&mut app);
    assert!(
        app.scene.layout().photo_cards[0].y < initial_card_y - 40.0,
        "scrolling down must move photo cards upward behind floating bars"
    );

    // 2. Clicking Tab 2 (`Favorites`) spring-slides the active tab highlight pill.
    let tab2 = app.scene.layout().tab_rects[2];
    assert!(app.scene.handle_input(&InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: [tab2.x + 20.0, tab2.y + 20.0],
        button: PointerButton::Primary,
    }));
    assert_eq!(app.scene.active_tab, 2);
    assert!(app.scene.has_active_springs());
    advance_until_settled(&mut app);
    assert!(!app.scene.has_active_springs());

    // 3. Press down on the floating glass lens -> press-to-squish compresses bezel height & boosts IOR/scale.
    let initial_lens = app.scene.layout().lens;
    let initial_params = app.scene.active_lens_params();
    let grab_point = [initial_lens.x + 60.0, initial_lens.y + 40.0];
    assert!(app.scene.handle_input(&InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: grab_point,
        button: PointerButton::Primary,
    }));
    assert!(app.scene.has_active_springs());
    let squish_frames = advance_until_settled(&mut app);
    assert!(squish_frames > 0 && squish_frames < 240);
    assert!(!app.scene.has_active_springs());
    let squished_lens = app.scene.layout().lens;
    let squished_params = app.scene.active_lens_params();
    assert!(squished_lens.width > initial_lens.width * 1.03);
    assert!(squished_params.bezel_height < initial_params.bezel_height - 1.5);
    assert!(squished_params.ior > initial_params.ior + 0.04);

    // 4. Drag the lens away from the satellite droplet -> splits the smin bridge and settles cleanly.
    assert!(app.scene.handle_input(&InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: [grab_point[0] - 90.0, grab_point[1] + 150.0],
        delta: [-90.0, 150.0],
    }));
    assert!(app.scene.handle_input(&InputEvent::PointerUp {
        id: PointerId::Mouse,
        point: [grab_point[0] - 90.0, grab_point[1] + 150.0],
        button: PointerButton::Primary,
    }));
    let drag_frames = advance_until_settled(&mut app);
    assert!(drag_frames > 0 && drag_frames < 240);
    assert!(!app.scene.has_active_springs());
    assert!(!app.scene.layout().is_morph_fused());

    // 5. Switch preset (`3` -> Crystal Lens) and accessibility (`T`, `C`).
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
    advance_until_settled(&mut app);

    let mut list = DrawList::new();
    app.build_draw_list(bounds, 2.0, &mut text, &mut list);
    let materials = collect_liquid_glass_payloads(&list);
    let lens_params = materials[5].1;
    assert_eq!(
        lens_params.flags,
        LIQUID_GLASS_FLAG_CAUSTIC_SHADOW
            | LIQUID_GLASS_FLAG_DEPTH_EFFECT
            | LIQUID_GLASS_FLAG_INNER_SHADOW
            | LIQUID_GLASS_FLAG_REDUCE_TRANSPARENCY
            | LIQUID_GLASS_FLAG_INCREASE_CONTRAST
    );

    // 6. Click `Dark` preset pill and press `R` to spring-reset everything back to startup.
    let dark_rect = app.scene.layout().preset_rects[OpticalPreset::DarkObsidian.index()];
    assert!(app.scene.handle_input(&InputEvent::PointerDown {
        id: PointerId::Mouse,
        point: [dark_rect.x + 20.0, dark_rect.y + 20.0],
        button: PointerButton::Primary,
    }));
    assert_eq!(app.scene.preset, OpticalPreset::DarkObsidian);

    assert!(
        app.scene
            .handle_input(&key_down(KeyCode::Character("r".into())))
    );
    advance_until_settled(&mut app);
    assert_eq!(app.scene.preset, OpticalPreset::ClearApple);
    assert_eq!(app.scene.active_tab, 0);
    assert!(!app.scene.reduce_transparency);
    assert!(!app.scene.increase_contrast);
    assert!(app.scene.layout().is_morph_fused());
    assert!((app.scene.layout().photo_cards[0].y - initial_card_y).abs() < 0.2);
}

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

#[test]
fn renders_liquid_glass_showcase_on_gpu() {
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

    let (morph_id, morph_binding) = register_liquid_glass_morph_material_for_frame(
        &device,
        &mut renderer,
        target,
        LIQUID_GLASS_BLUR_RADIUS,
        1.0,
        LIQUID_GLASS_BACKDROP_PADDING,
    )
    .expect("morph material must register cleanly on GPU");
    assert_ne!(morph_id, fret_render::MaterialId(0));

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
    app.scene.set_morph_material_id(morph_id);
    let mut text = create_text_cache();
    let mut list = DrawList::new();
    app.build_draw_list(
        Rect::new(0.0, 0.0, logical_w, logical_h),
        scale,
        &mut text,
        &mut list,
    );
    morph_binding.update(&queue, &app.scene.active_morph_group());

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
    assert_eq!(state.glyph_atlas_pressure(), GlyphAtlasPressure::None);
    assert_eq!(stats.custom_materials, 6);
    assert_eq!(state.backdrop_count(), 6);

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
        texture_binding_view_dimension: None,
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

    let layout = app.scene.layout();
    let bridge_mid = [
        (layout.lens.x + layout.lens.width + layout.satellite.x) * 0.5,
        layout.satellite.y + layout.satellite.height * 0.5,
    ];
    for [lx, ly] in [
        [
            layout.lens.x + layout.lens.width * 0.5,
            layout.lens.y + layout.lens.height * 0.5,
        ],
        [
            layout.satellite.x + layout.satellite.width * 0.5,
            layout.satellite.y + layout.satellite.height * 0.5,
        ],
        bridge_mid,
        [
            layout.mode_bar.x + layout.mode_bar.width * 0.5,
            layout.mode_bar.y + layout.mode_bar.height * 0.5,
        ],
        [
            layout.tab_bar.x + layout.tab_bar.width * 0.5,
            layout.tab_bar.y + layout.tab_bar.height * 0.5,
        ],
        [
            layout.search_button.x + layout.search_button.width * 0.5,
            layout.search_button.y + layout.search_button.height * 0.5,
        ],
    ] {
        let px = (lx * scale) as usize;
        let py = (ly * scale) as usize;
        let idx = (py * phys_size[0] as usize + px) * 4;
        assert_eq!(pixels[idx + 3], 255, "glass surface sample must be opaque");
    }

    if let Some(out_path) = dump_png_path("example_gpu.png") {
        write_rgba_png(&out_path, phys_size, &pixels);
    }
}
