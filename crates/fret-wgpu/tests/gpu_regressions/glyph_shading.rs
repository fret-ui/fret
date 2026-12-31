//! GPU readback oracles for the managed glyph pipeline and compact intermediates.
use fret_render::{
    Affine2d, BlendMode, Color, ColorTransfer, DamageRegion, DrawCmd, DrawList, FontInstanceKey,
    FontSource, GlyphKey, GlyphRunSource, LayerEffect, MaterialAdmissionPolicy, PositionedGlyph,
    Rect, TextRenderMode, UiSurface, font_resolver,
};
use fret_wgpu::{
    BackdropSource, GammaParams, GlyphMaterialDesc, GlyphRunPaint, PassTargetKey, PrepareConfig,
    RenderBudgetPreset, RenderError, UiPassState, UiRenderPass, WgpuUiRenderer,
    test_support::{
        GpuContext, OffscreenTarget, headless_gpu, isolated_gpu_with_limits, read_pixels,
        record_offscreen, write_rgba_png,
    },
};
use skrifa::{FontRef, MetadataProvider};
use wgpu::TextureFormat::{Rgba8Unorm, Rgba16Float};
const FONT: &[u8] = include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf");
const SIZE: [u32; 2] = [448, 160];
const TARGET: PassTargetKey = PassTargetKey::new(Rgba8Unorm);
const SCREEN: UiSurface = UiSurface::Offscreen {
    width: 448.,
    height: 160.,
    scale_factor: 1.,
};
type Pixel = [u8; 4];
fn face() -> FontSource<'static> {
    FontSource {
        data: FONT,
        index: 0,
        normalized_coords: &[],
        embolden: false,
        skew_degrees: None,
    }
}
struct TestFont;
impl fret_render::FontResolver for TestFont {
    fn resolve_font(&self, _: u32) -> Option<FontSource<'_>> {
        Some(face())
    }
    fn resolve_font_key(&self, _: u32) -> Option<FontInstanceKey> {
        Some(FontInstanceKey::from_font_source(&face()))
    }
}
fn glyphs() -> Vec<PositionedGlyph> {
    let font = FontRef::from_index(FONT, 0).unwrap();
    "FRET"
        .chars()
        .enumerate()
        .map(|(i, ch)| PositionedGlyph {
            key: GlyphKey {
                font_id: 0,
                glyph_id: font.charmap().map(ch).unwrap().to_u32() as u16,
                size_px_q4: 128 * 16,
            },
            x: 34. + i as f32 * 98.,
            y: 126.,
        })
        .collect()
}
fn text(color: Color) -> DrawList {
    let mut list = DrawList::new();
    list.push_glyph_run(&glyphs(), color);
    list
}
struct Scene {
    gpu: GpuContext,
    renderer: WgpuUiRenderer,
    state: UiPassState,
}
impl Scene {
    fn new(gpu: GpuContext) -> Self {
        let renderer = WgpuUiRenderer::new(&gpu.1, &gpu.0).unwrap();
        let state = renderer.create_pass_state();
        Self {
            gpu,
            renderer,
            state,
        }
    }
    fn draw<T: bytemuck::Pod>(
        &mut self,
        list: &DrawList,
        config: PrepareConfig<'_>,
        target: PassTargetKey,
        projection: Option<[f32; 2]>,
    ) -> Vec<T> {
        self.draw_resolved(list, config.with_fonts(&TestFont), target, projection)
    }
    fn draw_resolved<T: bytemuck::Pod>(
        &mut self,
        list: &DrawList,
        config: PrepareConfig<'_>,
        target: PassTargetKey,
        projection: Option<[f32; 2]>,
    ) -> Vec<T> {
        let (_, device, queue) = &self.gpu;
        let surface = if projection.is_some() {
            UiSurface::WorldSpace3D {
                width: 448.,
                height: 160.,
                pixels_per_unit: 512.,
                raster_scale: 1.,
                model_matrix: Affine2d::IDENTITY.matrix(),
            }
        } else {
            SCREEN
        };
        self.renderer
            .prepare_with(&mut self.state, queue, list, target, surface, config)
            .unwrap();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("fret.test.glyph_shading"),
        });
        if self.state.layer_count() > 0 || self.state.backdrop_count() > 0 {
            self.renderer
                .prepare_layers(
                    &mut self.state,
                    &mut encoder,
                    SIZE,
                    BackdropSource::Clear(wgpu::Color::TRANSPARENT),
                )
                .unwrap();
        }
        let readback = record_offscreen(
            device,
            &mut encoder,
            OffscreenTarget::new(SIZE, target),
            |raw| {
                let mut pass = UiRenderPass::new(raw, SIZE);
                if let Some([x, y]) = projection {
                    self.renderer.render_with_projection(
                        &self.state,
                        &mut pass,
                        [
                            [1024. * x / 448., 0., 0., 0.35],
                            [0., 1024. * y / 160., 0., 0.],
                            [0., 0., 1., 0.],
                            [0., 0., 0.5, 1.],
                        ],
                    )
                } else {
                    self.renderer.render_screen(&self.state, &mut pass)
                }
            },
        )
        .unwrap();
        read_pixels(device, queue.submit([encoder.finish()]), &readback)
    }
    fn screen(&mut self, list: &DrawList, config: PrepareConfig<'_>) -> Vec<Pixel> {
        self.draw(list, config, TARGET, None)
    }
}
fn save(name: &str, frames: &[&[Pixel]]) {
    let Some(path) = std::env::var_os("FRET_GLYPH_DUMP_DIR") else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    std::fs::create_dir_all(&path).unwrap();
    let pixels: Vec<_> = frames
        .iter()
        .flat_map(|frame| frame.iter())
        .map(|&[r, g, b, a]| {
            let encode = |channel: u8, bg: f32| {
                ((channel as f32 / 255. + bg * (1. - a as f32 / 255.)).powf(1. / 2.2) * 255.)
                    .round() as u8
            };
            [encode(r, 0.006), encode(g, 0.012), encode(b, 0.033), 255]
        })
        .collect();
    write_rgba_png(
        std::fs::File::create(path.join(name)).unwrap(),
        [SIZE[0], SIZE[1] * frames.len() as u32],
        &pixels,
        true,
    )
    .unwrap();
}
#[test]
fn pixel_crisp_exact_2d_cpu_and_perspective_boundary_aa() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    let mut scene = Scene::new(headless_gpu());
    let list = text(Color::from_linear(0.15, 0.88, 1., 1.));
    let mode = TextRenderMode::PixelCrisp {
        base_ppem: 16,
        world_aa: true,
    };
    let config = || {
        PrepareConfig::new()
            .with_text_render_mode(mode)
            .with_gamma(GammaParams::webgpu_default())
    };
    let screen = scene.screen(&list, config());
    let mut cpu = CpuUiRenderer::new();
    cpu.glyph_cache_mut().set_text_render_mode(mode);
    let mut bytes = vec![0; screen.len() * 4];
    cpu.render(
        &list,
        CpuTarget {
            pixels: &mut bytes,
            width: 448,
            height: 160,
            stride: 448 * 4,
            format: CpuPixelFormat::Rgba8Srgb,
            scale_factor: 1.,
        },
        DamageRegion::FULL,
        &font_resolver(|_| Some(face())),
    )
    .unwrap();
    let wrong = screen
        .iter()
        .zip(bytes.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a[3].abs_diff(b[3]) > 1)
        .count();
    assert_eq!(wrong, 0);
    // Every design texel spans eight physical columns and rows, including
    // partially covered edge texels. Optical transfer would break CPU parity.
    let mut solid = 0;
    for glyph in glyphs() {
        for row in 0..14 {
            for col in 0..11 {
                let first = (14 + row * 8) * 448 + glyph.x as usize + col * 8;
                let alpha = screen[first][3];
                solid += usize::from(alpha == 255);
                for y in 0..8 {
                    assert!(
                        screen[first + y * 448..first + y * 448 + 8]
                            .iter()
                            .all(|p| p[3] == alpha)
                    );
                }
            }
        }
    }
    assert!(solid > 0);
    assert_eq!(
        solid * 64,
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] == 255)
            .count()
    );
    let projected: Vec<Pixel> = scene.draw(&list, config(), TARGET, Some([0.85, 0.88]));
    let nearest: Vec<Pixel> = scene.draw(
        &list,
        PrepareConfig::new().with_text_render_mode(TextRenderMode::PixelCrisp {
            base_ppem: 16,
            world_aa: false,
        }),
        TARGET,
        Some([0.85, 0.88]),
    );
    let changed = projected
        .iter()
        .zip(&nearest)
        .filter(|(a, b)| a[3].abs_diff(b[3]) > 2)
        .count();
    assert!((200..6000).contains(&changed), "{changed} boundary pixels");
    save("pixel_crisp_2d_3d.png", &[&screen, &projected]);
}
#[test]
fn distance_shadow_round_ring_glow_fill_and_far_lod() {
    let mut scene = Scene::new(headless_gpu());
    let mut list = DrawList::new();
    let run = list.append_glyphs_at(&glyphs(), [0.; 2]);
    list.push_glyph_shadow_pass(run, Color::from_linear(0.6, 0.035, 0.65, 0.85), [5., 8.]);
    list.push_glyph_pass(run, Color::from_linear(0.04, 0.55, 1., 1.), [0.; 2], 10.);
    list.push_glyph_pass(run, Color::from_linear(1., 0.87, 0.52, 1.), [0.; 2], 0.);
    let runs = [0, 1, 2].map(|command| {
        let mut r = GlyphRunPaint::default();
        r.command = command;
        r.paint.distance_spread_texels = 12;
        if command == 0 {
            r.paint.shadow_blur_px = 10.;
        }
        if command == 1 {
            r.paint.glow_px = 12.;
        }
        r
    });
    let config = || {
        PrepareConfig::new()
            .with_text_render_mode(TextRenderMode::Mtsdf)
            .with_glyph_runs(runs)
    };
    let frame = scene.screen(&list, config());
    let count = |test: fn(Pixel) -> bool| frame.iter().filter(|&&p| test(p)).count();
    assert!(count(|[r, g, b, _]| r > 245 && g > 200 && b < 160) > 5000);
    assert!(count(|[r, g, b, _]| b > 230 && g > 100 && r < 40) > 500);
    assert!(count(|[r, g, b, a]| a > 5 && a < 200 && r > g && b > g) > 100);
    assert!(count(|[r, g, b, a]| a > 10 && a < 180 && b > r && g > r) > 100);
    // Compose the independently rendered passes with premultiplied source-over.
    // This also detects a batch reorder when the three passes share one tile.
    let mut reference = vec![[0u8; 4]; frame.len()];
    for mut entry in runs {
        let mut single = DrawList::new();
        single.append_glyphs_at(&glyphs(), [0.; 2]);
        single.push(list.commands()[entry.command].clone());
        entry.command = 0;
        let pixels = scene.screen(
            &single,
            PrepareConfig::new()
                .with_text_render_mode(TextRenderMode::Mtsdf)
                .with_glyph_runs([entry]),
        );
        for (dst, src) in reference.iter_mut().zip(pixels) {
            for c in 0..4 {
                dst[c] = src[c].saturating_add(
                    ((u16::from(dst[c]) * u16::from(255 - src[3]) + 127) / 255) as u8,
                );
            }
        }
    }
    let delta = frame
        .as_flattened()
        .iter()
        .zip(reference.as_flattened())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(
        delta <= 2,
        "shadow → stroke → fill max channel error {delta}"
    );
    save("distance_stroke_shadow_glow.png", &[&frame]);
    let plain = text(Color::WHITE);
    let energy = |scene: &mut Scene, scale: f32| {
        let pixels: Vec<Pixel> = scene.draw(
            &plain,
            PrepareConfig::new().with_text_render_mode(TextRenderMode::Mtsdf),
            TARGET,
            Some([scale, scale]),
        );
        pixels.iter().map(|p| u64::from(p[3])).sum::<u64>() as f32
    };
    let a = energy(&mut scene, 0.07);
    let b = energy(&mut scene, 0.071);
    assert!(a > 500. && (b / a - 1.).abs() < 0.25, "{a} {b}");
}

const CUSTOM: &str = r"
fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f {
    let t = 0.5 + 0.5 * sin(input.time + 6.0 * input.run_uv.x + input.glyph_uv.y);
    let tint = mix(vec3f(0.08,0.85,1.0), fret_glyph_payload_vec4(0u).rgb, t);
    return vec4f(tint,1.0) * input.coverage;
}";
#[test]
fn managed_animation_payload_and_restricted_runs() {
    let mut scene = Scene::new(headless_gpu());
    let desc =
        GlyphMaterialDesc::new(TARGET, CUSTOM).with_policy(MaterialAdmissionPolicy::native());
    let id = scene
        .renderer
        .register_glyph_material("animated", desc)
        .unwrap();
    let mut list = text(Color::WHITE);
    let mut run = GlyphRunPaint::default();
    run.paint.material_id = Some(id);
    run.paint.material_payload = Some(
        list.try_store_glyph_material_payload(bytemuck::bytes_of(&[1.0f32, 0.08, 0.32, 1.]))
            .unwrap(),
    );
    let config = |time| {
        PrepareConfig::new()
            .with_time_seconds(time)
            .with_glyph_runs([run])
    };
    let first = scene.screen(&list, config(0.));
    let second = scene.screen(&list, config(std::f32::consts::PI));
    assert_eq!(scene.state.last_stats().instance_upload_bytes, 0);
    assert!(
        first
            .iter()
            .zip(&second)
            .filter(|(a, b)| a[0].abs_diff(b[0]) > 100 && a[3] == b[3])
            .count()
            > 3000
    );
    let distance = scene.screen(
        &list,
        config(1.).with_text_render_mode(TextRenderMode::Mtsdf),
    );
    assert!(distance.iter().any(|p| p[0] > 200 && p[1] < 100));
    save("custom_glyph_material.png", &[&first, &second]);
    let mut sandbox = scene.renderer.create_sandbox_pass_state(Default::default());
    let result = scene.renderer.prepare_with(
        &mut sandbox,
        &scene.gpu.2,
        &list,
        TARGET,
        SCREEN,
        config(0.),
    );
    assert!(matches!(result, Err(RenderError::RestrictedGlyphMaterial)));
    let mut private = DrawList::new();
    private.append_glyphs_at(&glyphs(), [0.; 2]);
    private.push_glyph_pass(
        GlyphRunSource::PrivateText { start: 0, count: 4 },
        Color::WHITE,
        [0.; 2],
        0.,
    );
    let result = scene.renderer.prepare_with(
        &mut scene.state,
        &scene.gpu.2,
        &private,
        TARGET,
        SCREEN,
        config(0.),
    );
    assert!(matches!(result, Err(RenderError::RestrictedGlyphMaterial)));
    assert!(scene.renderer.unregister_glyph_material(id));
    assert!(matches!(
        scene.renderer.prepare_with(
            &mut scene.state,
            &scene.gpu.2,
            &list,
            TARGET,
            SCREEN,
            config(0.).with_fonts(&font_resolver(|_| Some(face())))
        ),
        Err(RenderError::MissingMaterial(_))
    ));
}
#[test]
fn portable_native_material_limits_and_reserved_bindings() {
    let available = headless_gpu().0.limits().max_bind_groups.min(8);
    eprintln!("Testing {available} bind groups including reserved bindings");
    let gpu = isolated_gpu_with_limits(wgpu::Limits {
        max_bind_groups: available,
        ..Default::default()
    });
    let (_, device, _) = &gpu;
    let mut renderer = WgpuUiRenderer::new(device, &gpu.0).unwrap();
    const QUAD: &str = r"
    @vertex fn vs_main(@builtin(vertex_index) v:u32,@builtin(instance_index) i:u32)->FretVertex{return fret_quad_vertex(v,i,0.0);}
    @fragment fn fs_main(input:FretVertex)->@location(0) vec4f{return vec4f(fret_globals.time_seconds);}";
    let portable = MaterialAdmissionPolicy::portable();
    let native = MaterialAdmissionPolicy::native();
    for declaration in [
        "@group(4) @binding(0) var a:sampler;",
        "enable f16;",
        "@group(2) @binding(0) var a: binding_array<texture_2d<f32>, 2>;",
    ] {
        assert!(
            renderer
                .register_glyph_material(
                    "invalid",
                    GlyphMaterialDesc::new(TARGET, &format!("{declaration} {CUSTOM}"))
                )
                .is_err()
        );
        assert!(
            renderer
                .admit_custom_material_wgsl(
                    "invalid",
                    TARGET,
                    &format!("{declaration} {QUAD}"),
                    &[],
                    &portable
                )
                .is_err()
        );
    }
    for bad in [
        "@group(1) @binding(0) var tex:texture_2d<f32>;",
        "fn leak()->vec4f{return glyph_distance_texel(vec2f(1.),vec2f(2.),0);}",
    ] {
        assert!(
            renderer
                .register_glyph_material(
                    "invalid",
                    GlyphMaterialDesc::new(TARGET, &format!("{bad} {CUSTOM}")).with_policy(native)
                )
                .is_err()
        );
    }
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("fret.test.glyph_group"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        }],
    });
    let layouts = vec![&layout; available as usize];
    // The baseline device reserves one uniform and two storage buffers for the
    // frame, and one sampler and one sampled texture for the atlas. The policy
    // itself permits each of these declarations.
    for (count, kind, ty) in [
        (7, "<storage,read>", "vec4f"),
        (12, "<uniform>", "vec4f"),
        (16, "", "texture_2d<f32>"),
        (16, "", "sampler"),
    ] {
        let declarations = (0..count)
            .map(|i| format!("@group(2) @binding({i}) var{kind} resource{i}: {ty}; "))
            .collect::<String>();
        let source = format!("{declarations}{CUSTOM}");
        let err = renderer
            .register_glyph_material(
                "overflow",
                GlyphMaterialDesc::new(TARGET, &source)
                    .with_policy(native)
                    .with_bind_group_layouts(&layouts[..1]),
            )
            .unwrap_err();
        assert!(err.to_string().contains("device budget"), "{err}");
    }
    for optional in [
        "enable f16;",
        "@group(2) @binding(0) var tex:binding_array<texture_2d<f32>,2>;",
    ] {
        let source = format!("{optional} {CUSTOM}");
        assert!(
            renderer
                .register_glyph_material(
                    "optional",
                    GlyphMaterialDesc::new(TARGET, &source)
                        .with_policy(native)
                        .with_bind_group_layouts(&layouts[..1])
                )
                .is_err()
        );
    }
    assert!(
        renderer
            .register_glyph_material(
                "portable",
                GlyphMaterialDesc::new(TARGET, CUSTOM).with_bind_group_layouts(&layouts[..3])
            )
            .is_err()
    );
    let decl = format!("@group({}) @binding(0) var samp: sampler;", available - 1);
    let source = format!("{decl} {CUSTOM}");
    let desc = |n| {
        GlyphMaterialDesc::new(TARGET, &source)
            .with_policy(native)
            .with_bind_group_layouts(&layouts[..n])
    };
    let n = available as usize;
    assert!(
        renderer
            .register_glyph_material("overflow", desc(n - 1))
            .is_err()
    );
    assert!(
        renderer
            .register_glyph_material("missing", desc(n - 3))
            .is_err()
    );
    let id = renderer
        .register_glyph_material("native", desc(n - 2))
        .unwrap();
    let sampler = device.create_sampler(&Default::default());
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("fret.test.glyph_group"),
        layout: &layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Sampler(&sampler),
        }],
    });
    assert!(!renderer.set_material_bind_group(id, TARGET, 1, group.clone()));
    for i in 2..available {
        assert!(renderer.set_material_bind_group(id, TARGET, i, group.clone()));
    }
    assert!(!renderer.set_material_bind_group(id, TARGET, available, group));
    let quad = format!("{decl} {QUAD}");
    renderer
        .admit_custom_material_wgsl("quad", TARGET, &quad, &layouts[..n - 1], &native)
        .unwrap();
    assert!(
        renderer
            .admit_custom_material_wgsl("quad", TARGET, &quad, &layouts, &native)
            .is_err()
    );
    let mut run = GlyphRunPaint::default();
    run.paint.material_id = Some(id);
    let state = renderer.create_pass_state();
    let mut scene = Scene {
        gpu,
        renderer,
        state,
    };
    let pixels = scene.screen(
        &text(Color::WHITE),
        PrepareConfig::new().with_glyph_runs([run]),
    );
    assert!(pixels.iter().any(|p| p[3] == 255));
}
#[test]
fn browser_gamma_and_linear_half_float_emission() {
    let mut scene = Scene::new(headless_gpu());
    let mut small = glyphs();
    for g in &mut small {
        g.key.size_px_q4 = 16 * 16;
    }
    let mut list = DrawList::new();
    list.push_glyph_run(&small, Color::WHITE);
    let gamma = scene.screen(
        &list,
        PrepareConfig::new().with_gamma(GammaParams::webgpu_default()),
    );
    let neutral = scene.screen(&list, PrepareConfig::new().with_gamma(GammaParams::NEUTRAL));
    assert!(
        gamma
            .iter()
            .zip(neutral)
            .any(|(a, b)| a[3].abs_diff(b[3]) > 3)
    );
    let hdr: Vec<[u16; 4]> = scene.draw(
        &text(Color::from_linear(4., 1.5, 0.25, 1.)),
        PrepareConfig::new()
            .with_glyph_display_transfer(ColorTransfer::Linear)
            .with_gamma(GammaParams::NEUTRAL),
        PassTargetKey::new(Rgba16Float),
        None,
    );
    // Binary16 encodings for 4, 1.5, 0.25 and 1.0. Test the raw attachment first.
    assert!(
        hdr.iter()
            .filter(|&&p| p == [0x4400, 0x3e00, 0x3400, 0x3c00])
            .count()
            > 4000
    );
    let preview: Vec<Pixel> = hdr
        .iter()
        .map(|p| {
            p.map(|v| {
                let e = i32::from(v >> 10);
                let x = f32::from((v & 1023) + if e == 0 { 0 } else { 1024 })
                    * 2f32.powi(e.max(1) - 25);
                (255. * x / (1. + x)).round() as u8
            })
        })
        .collect();
    save("hdr_emissive_text.png", &[&preview]);
}

#[test]
fn grazing_taps_never_cross_a_cooked_tile_and_stroke_uses_true_distance() {
    use fret_render::raster::{
        BakedGlyphRepresentation, BakedPixelEncoding, GLYPH_BAKE_RECIPE_VERSION, GlyphBakeRecipe,
    };
    use fret_wgpu::{StaticGlyphEntry, StaticGlyphPageDesc, StaticPageSource};
    let mut scene = Scene::new(headless_gpu());
    let mut glyph = glyphs()[0];
    glyph.key.size_px_q4 = 48 * 16;
    glyph.x = 192.;
    glyph.y = 112.;
    let recipe =
        GlyphBakeRecipe::new(BakedGlyphRepresentation::Mtsdf, 48 * 16).with_spread_texels(12);
    let entries = [StaticGlyphEntry::new(
        FontInstanceKey::from_font_source(&face()),
        glyph.key.glyph_id,
        recipe,
        [1, 1],
        [64, 64],
        Rect::new(0., -64., 64., 64.),
    )];
    let mut data = vec![[255u8; 4]; 66 * 66];
    for y in 0..64 {
        for x in 0..64 {
            // RGB encodes a square miter, A the true Euclidean distance to its corner.
            let u = (x as f32 + 0.5 - 32.).abs() - 16.;
            let v = (y as f32 + 0.5 - 32.).abs() - 16.;
            let d = u.max(v);
            let true_d = d.min(0.) + u.max(0.).hypot(v.max(0.));
            let encode = |sd: f32| (128. - sd * 127. / 12.).round() as u8;
            data[(y + 1) * 66 + x + 1] = [encode(d), encode(d), encode(d), encode(true_d)];
        }
    }
    scene
        .renderer
        .mount_static_page(StaticGlyphPageDesc::new(
            GLYPH_BAKE_RECIPE_VERSION,
            BakedPixelEncoding::MtsdfRgba8,
            [66, 66],
            StaticPageSource::Bytes(&scene.gpu.2, data.as_flattened()),
            &entries,
        ))
        .unwrap();
    let mut list = DrawList::new();
    let source = list.append_glyphs_at(&[glyph], [0.; 2]);
    list.push_glyph_pass(source, Color::WHITE, [0.; 2], 12.);
    let mut run = GlyphRunPaint::default();
    run.paint.distance_spread_texels = 12;
    let config = || {
        PrepareConfig::new()
            .with_text_render_mode(TextRenderMode::Mtsdf)
            .with_glyph_runs([run])
    };
    let ring = scene.screen(&list, config());
    assert_eq!(scene.state.last_stats().static_glyph_hits, 1);
    let alpha = |x: usize, y: usize| ring[(48 + y) * 448 + 192 + x][3];
    assert!(alpha(11, 32) > 240 && alpha(32, 32) == 0);
    assert!(
        alpha(11, 11) < 16,
        "square miter protruded beyond the rounded corner"
    );
    assert!(
        (10..22).all(|x| alpha(x, 32) > 245),
        "stroke must span both sides of the contour"
    );
    assert!(alpha(9, 32) < 10 && alpha(22, 32) < 10);
    let mut soft = run;
    soft.paint.shadow_blur_px = 2.;
    let soft_ring = scene.screen(
        &list,
        PrepareConfig::new()
            .with_text_render_mode(TextRenderMode::Mtsdf)
            .with_glyph_runs([soft]),
    );
    assert_eq!(
        soft_ring[80 * 448 + 224][3],
        0,
        "softening must not fill the ring"
    );
    assert!(soft_ring[80 * 448 + 208][3] > 245);
    // Shift the contour onto a pixel center. At sd=0 the fill is only half
    // opaque, so an outside-only stroke would leave a visible alpha dip.
    glyph.x += 0.5;
    let mut seam = DrawList::new();
    let source = seam.append_glyphs_at(&[glyph], [0.; 2]);
    seam.push_glyph_pass(source, Color::BLACK, [0.; 2], 12.);
    seam.push_glyph_pass(source, Color::WHITE, [0.; 2], 0.);
    let mut second = run;
    second.command = 1;
    let combined = scene.screen(
        &seam,
        PrepareConfig::new()
            .with_text_render_mode(TextRenderMode::Mtsdf)
            .with_glyph_display_transfer(ColorTransfer::Linear)
            .with_glyph_runs([run, second]),
    );
    let contour = combined[80 * 448 + 208];
    assert!((100..=155).contains(&contour[0]), "contour {contour:?}");
    assert_eq!(contour[3], 255);
    glyph.x -= 0.5;
    let mut fill = DrawList::new();
    fill.push_glyph_run(&[glyph], Color::WHITE);
    let grazing: Vec<Pixel> = scene.draw(&fill, config(), TARGET, Some([0.16, 1.]));
    assert!(grazing.iter().any(|p| p[3] > 200));
    for (i, p) in grazing.iter().enumerate() {
        let (x, y) = (i % 448, i / 448);
        if !(220..228).contains(&x) || !(60..100).contains(&y) {
            assert_eq!(p[3], 0, "leak at {x},{y}");
        }
    }
}

#[test]
fn compact_filter_uses_half_the_bytes_and_matches_linear_gaussian() {
    let mut scene = Scene::new(headless_gpu());
    let mut list = DrawList::new();
    let effect = list.push_layer_effect(LayerEffect::default().with_blur(2.));
    list.push(DrawCmd::PushLayer {
        opacity: 1.,
        blend_mode: BlendMode::SrcOver,
        bounds: Rect::new(0., 0., 448., 160.),
        effect: Some(effect),
    });
    list.push_glyph_run(&glyphs(), Color::WHITE);
    list.push(DrawCmd::PopLayer);
    let desktop = scene.screen(&list, PrepareConfig::new());
    let bytes = scene.state.last_stats().layer_attachment_bytes;
    assert!(bytes > 0);
    let compact = scene.screen(
        &list,
        PrepareConfig::new().with_budget_preset(RenderBudgetPreset::Compact),
    );
    assert_eq!(scene.state.last_stats().layer_attachment_bytes * 2, bytes);
    let delta = compact
        .iter()
        .zip(&desktop)
        .map(|(a, b)| a[3].abs_diff(b[3]))
        .max()
        .unwrap();
    assert!(delta <= 3, "maximum alpha delta {delta}");
    let clear = scene.screen(&text(Color::WHITE), PrepareConfig::new());
    let weight = |i: i32| (-0.125 * (i * i) as f32).exp();
    let norm: f32 = (-6..=6).map(weight).sum();
    for x in 30..130 {
        let mut sum = 0.;
        for j in -6..=6 {
            for i in -6..=6 {
                sum += weight(i) * weight(j) * clear[((80 + j) * 448 + x + i) as usize][3] as f32;
            }
        }
        assert!((desktop[80 * 448 + x as usize][3] as f32 - sum / (norm * norm)).abs() < 2.0);
    }
    for config in [
        PrepareConfig::new().with_budget_preset(RenderBudgetPreset::Balanced),
        PrepareConfig::new()
            .with_budget_preset(RenderBudgetPreset::Compact)
            .with_prefer_sdr_layers(false),
        PrepareConfig::new()
            .with_prefer_sdr_layers(true)
            .with_glyph_display_transfer(ColorTransfer::Linear),
    ] {
        scene.screen(&list, config);
        assert_eq!(scene.state.last_stats().layer_attachment_bytes, bytes);
    }
    let _: Vec<[u16; 4]> = scene.draw(
        &list,
        PrepareConfig::new().with_prefer_sdr_layers(true),
        PassTargetKey::new(Rgba16Float),
        None,
    );
    assert_eq!(scene.state.last_stats().layer_attachment_bytes, bytes);
}

#[test]
fn wide_compact_blur_preserves_energy_through_reductions_and_backdrop() {
    let mut scene = Scene::new(headless_gpu());
    let bounds = Rect::new(0., 0., 448., 160.);
    let mut list = DrawList::new();
    let effect = list.push_layer_effect(LayerEffect::default().with_blur(12.));
    list.push(DrawCmd::PushLayer {
        opacity: 1.,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: Some(effect),
    });
    list.push_glyph_run(&glyphs(), Color::WHITE);
    list.push(DrawCmd::PopLayer);
    let energy = |frame: &[Pixel]| frame.iter().map(|p| f64::from(p[3])).sum::<f64>();
    for backdrop in [false, true] {
        if backdrop {
            list.push(DrawCmd::BackdropBlur {
                bounds,
                corners: Default::default(),
                radius: 12.,
                opacity: 1.,
                saturation: 1.,
            });
        }
        let desktop = scene.screen(&list, PrepareConfig::new());
        let compact = scene.screen(&list, PrepareConfig::new().with_prefer_sdr_layers(true));
        assert_eq!(scene.state.backdrop_count(), usize::from(backdrop));
        assert!(energy(&desktop) > 100000.);
        let ratio = energy(&compact) / energy(&desktop);
        assert!((0.96..1.04).contains(&ratio), "energy ratio {ratio}");
    }
}

const SOLID_GREEN: &str = r"
fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f {
    return vec4f(0., 1., 0., 1.) * select(0., 1., input.coverage >= 0.5);
}";

fn managed(scene: &mut Scene, target: PassTargetKey, src: &str) -> GlyphRunPaint {
    let mut run = GlyphRunPaint::default();
    run.paint.material_id = Some(
        scene
            .renderer
            .register_glyph_material("test", GlyphMaterialDesc::new(target, src))
            .unwrap(),
    );
    run
}

#[test]
fn managed_distance_shader_can_paint_only_the_exterior() {
    let mut scene = Scene::new(headless_gpu());
    let run = managed(
        &mut scene,
        TARGET,
        r"
        fn median3(x:f32) -> f32 { return x; }
        fn clamp_unit(x:f32) -> f32 { return saturate(x); }
        fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f {
            let d = median3(input.signed_distance);
            let halo = input.coverage == 0.0 && d < -1.0 && d > -4.0;
            return vec4f(1.,0.,0.,1.) * clamp_unit(select(0., 1., halo));
        }",
    );
    let list = text(Color::WHITE);
    let mode = || PrepareConfig::new().with_text_render_mode(TextRenderMode::Mtsdf);
    let ink = scene.screen(&list, mode());
    let halo = scene.screen(&list, mode().with_glyph_runs([run]));
    assert!(halo.iter().filter(|&&p| p == [255, 0, 0, 255]).count() > 1000);
    assert!(halo.iter().zip(ink).all(|(p, q)| p[3] == 0 || q[3] == 0));
}

#[test]
fn managed_transparent_fragments_leave_depth_for_the_background() {
    let mut scene = Scene::new(headless_gpu());
    let target = TARGET
        .with_depth_format(wgpu::TextureFormat::Depth32Float)
        .with_depth_write(true);
    let run = managed(&mut scene, target, SOLID_GREEN);
    let (_, device, queue) = &scene.gpu;
    let mut behind = scene.renderer.create_pass_state();
    let mut background = DrawList::new();
    background.push_quad(
        Rect::new(0., 0., 448., 160.),
        Color::from_linear(1., 0., 0., 1.),
        Default::default(),
        1.,
        Default::default(),
    );
    scene
        .renderer
        .prepare(&mut behind, queue, &background, target, SCREEN)
        .unwrap();
    for mode in [TextRenderMode::Coverage, TextRenderMode::Mtsdf] {
        scene
            .renderer
            .prepare_with(
                &mut scene.state,
                queue,
                &text(Color::WHITE),
                target,
                SCREEN,
                PrepareConfig::new()
                    .with_fonts(&TestFont)
                    .with_text_render_mode(mode)
                    .with_glyph_runs([run]),
            )
            .unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let readback = record_offscreen(
            device,
            &mut encoder,
            OffscreenTarget::new(SIZE, target),
            |raw| {
                let mut pass = UiRenderPass::new(raw, SIZE);
                scene.renderer.render_screen(&scene.state, &mut pass)?;
                scene.renderer.render_with_projection(
                    &behind,
                    &mut pass,
                    [
                        [2. / 448., 0., 0., 0.],
                        [0., -2. / 160., 0., 0.],
                        [0., 0., 1., 0.],
                        [-1., 1., 0.5, 1.],
                    ],
                )
            },
        )
        .unwrap();
        let pixels: Vec<Pixel> = read_pixels(device, queue.submit([encoder.finish()]), &readback);
        assert!(pixels.iter().filter(|&&p| p == [0, 255, 0, 255]).count() > 5000);
        assert_eq!(pixels[110 * 448 + 89], [255, 0, 0, 255]); // empty lower right of F
        assert!(
            pixels.iter().all(|p| p[3] == 255),
            "transparent fragments wrote depth for {mode:?}"
        );
    }
}

#[test]
fn managed_glyphs_render_inside_layers_and_replay_the_correct_backdrop_prefix() {
    let mut scene = Scene::new(headless_gpu());
    let bounds = Rect::new(0., 0., 448., 160.);
    let mut list = DrawList::new();
    list.push(DrawCmd::PushLayer {
        opacity: 0.5,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: None,
    });
    list.push_glyph_run(&glyphs(), Color::WHITE);
    list.push(DrawCmd::PopLayer);
    let layer = scene.renderer.isolated_layer_target().unwrap();
    let mut run = managed(&mut scene, layer, SOLID_GREEN);
    run.command = 1;
    let pixels = scene.screen(&list, PrepareConfig::new().with_glyph_runs([run]));
    assert_eq!(scene.state.layer_count(), 1);
    assert!(
        pixels
            .iter()
            .filter(|&&[r, g, b, a]| r == 0 && b == 0 && (127..=128).contains(&g) && a == g)
            .count()
            > 5000
    );
    let target = TARGET.with_depth_format(wgpu::TextureFormat::Depth32Float);
    let root = managed(&mut scene, target, SOLID_GREEN);
    let prefix = managed(
        &mut scene,
        target.backdrop_prefix(),
        &SOLID_GREEN.replace("0., 1., 0., 1.", "1., 0., 0., 1."),
    );
    assert_eq!(root.paint.material_id, prefix.paint.material_id);
    let mut list = text(Color::WHITE);
    list.push(DrawCmd::BackdropBlur {
        bounds,
        corners: Default::default(),
        radius: 8.,
        opacity: 1.,
        saturation: 1.,
    });
    let pixels: Vec<Pixel> = scene.draw(
        &list,
        PrepareConfig::new().with_glyph_runs([root]),
        target,
        None,
    );
    assert_eq!(scene.state.backdrop_count(), 1);
    assert!(
        pixels.iter().filter(|p| p[0] > 160 && p[1] < 50).count() > 2000,
        "prefix must use its own material variant"
    );
}

#[test]
fn rejects_invalid_glyph_run_tables_before_recording() {
    use fret_render::{Icon, IconPath, IconStyle};
    let mut scene = Scene::new(headless_gpu());
    let mut list = text(Color::WHITE);
    list.push_glyph_run(&glyphs(), Color::BLACK);
    list.push_quad(
        Rect::new(0., 0., 10., 10.),
        Color::WHITE,
        Default::default(),
        1.,
        Default::default(),
    );
    list.push_icon(
        &Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]),
        Rect::new(0., 0., 24., 24.),
        Color::WHITE,
    );
    let mut run = managed(&mut scene, TARGET, SOLID_GREEN);
    let mut prepare = |entries: Vec<GlyphRunPaint>| {
        scene.renderer.prepare_with(
            &mut scene.state,
            &scene.gpu.2,
            &list,
            TARGET,
            SCREEN,
            PrepareConfig::new()
                .with_fonts(&TestFont)
                .with_glyph_runs(entries),
        )
    };
    let entry = |command| {
        let mut item = GlyphRunPaint::default();
        item.command = command;
        item
    };
    for entries in [
        vec![entry(1), entry(0)],
        vec![entry(1), entry(1)],
        vec![entry(4)],
        vec![entry(2)],
        vec![entry(3)],
    ] {
        assert!(matches!(
            prepare(entries),
            Err(RenderError::InvalidDrawPayload)
        ));
    }
    run.command = 3;
    assert!(matches!(
        prepare(vec![run]),
        Err(RenderError::RestrictedGlyphMaterial)
    ));
}

#[test]
fn ring_reuses_instances_but_refreshes_time_gamma_and_transfer() {
    use fret_wgpu::{FrameRingUpload, StagingRing};
    let mut scene = Scene::new(headless_gpu());
    let run = managed(
        &mut scene,
        TARGET,
        r"
        fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f {
            return vec4f(input.time,0.,0.,1.) * input.coverage;
        }",
    );
    let mut list = DrawList::new();
    let mut small = glyphs();
    for glyph in &mut small {
        glyph.key.size_px_q4 = 16 * 16;
    }
    list.push_glyph_run(&small, Color::WHITE);
    let (_, device, queue) = &scene.gpu;
    let mut ring = StagingRing::new(device);
    let base = || {
        PrepareConfig::new()
            .with_fonts(&TestFont)
            .with_glyph_runs([run])
            .with_gamma(GammaParams::NEUTRAL)
    };
    let timed = || base().with_time_seconds(1.);
    let tuned = || timed().with_gamma(GammaParams::webgpu_default());
    let mut frames: Vec<Vec<Pixel>> = Vec::new();
    for config in [
        base(),
        timed(),
        tuned(),
        tuned().with_glyph_display_transfer(ColorTransfer::Linear),
    ] {
        let mut encoder = device.create_command_encoder(&Default::default());
        ring.begin_frame().unwrap();
        let token = scene
            .renderer
            .prepare_ring(
                &mut scene.state,
                &list,
                TARGET,
                SCREEN,
                FrameRingUpload {
                    encoder: &mut encoder,
                    ring: &mut ring,
                },
                config,
            )
            .unwrap();
        assert_eq!(token.reused_prepare(), !frames.is_empty());
        ring.finish(&mut encoder).unwrap();
        queue.submit([encoder.finish()]);
        token.confirm_submitted();
        ring.recall().unwrap();
        if !frames.is_empty() {
            assert_eq!(scene.state.last_stats().instance_upload_bytes, 0);
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let readback = record_offscreen(
            device,
            &mut encoder,
            OffscreenTarget::new(SIZE, TARGET),
            |raw| {
                scene
                    .renderer
                    .render_screen(&scene.state, &mut UiRenderPass::new(raw, SIZE))
            },
        )
        .unwrap();
        frames.push(read_pixels(
            device,
            queue.submit([encoder.finish()]),
            &readback,
        ));
    }
    assert!(
        frames[0]
            .iter()
            .zip(&frames[1])
            .any(|(a, b)| a[0] == 0 && b[0] > 200 && a[3] == b[3])
    );
    for pair in frames[1..].windows(2) {
        assert!(
            pair[0]
                .iter()
                .zip(&pair[1])
                .any(|(a, b)| a[3].abs_diff(b[3]) > 3)
        );
    }
}

#[test]
fn minified_pixel_grid_is_continuous_across_texel_centers() {
    let mut scene = Scene::new(headless_gpu());
    let mut glyph = glyphs()[0];
    glyph.x = 186.;
    let mut list = DrawList::new();
    list.push_glyph_run(&[glyph], Color::WHITE);
    // The center of this panel covers 1.14 texels per pixel on each axis.
    // A clamped box footprint reduces exactly to ordinary linear filtering.
    let mut draw = |mode| -> Vec<Pixel> {
        scene.draw(
            &list,
            PrepareConfig::new()
                .with_text_render_mode(mode)
                .with_gamma(GammaParams::NEUTRAL)
                .with_glyph_display_transfer(ColorTransfer::Linear),
            TARGET,
            Some([0.88, 0.88]),
        )
    };
    let linear = draw(TextRenderMode::Coverage);
    let sharp = draw(TextRenderMode::PixelCrisp {
        base_ppem: 128,
        world_aa: true,
    });
    let mut partial = 0;
    for y in 45..110 {
        for x in 201..247 {
            let i = y * 448 + x;
            partial += usize::from((5..250).contains(&linear[i][3]));
            assert!(
                sharp[i][3].abs_diff(linear[i][3]) <= 2,
                "minified jump at {x},{y}: {:?} {:?}",
                sharp[i],
                linear[i]
            );
        }
    }
    assert!(partial > 25);
}

fn small_effect(
    stroke: f32,
    shadow: f32,
    glow: f32,
    clip: Option<Rect>,
) -> (DrawList, GlyphRunPaint) {
    let mut list = DrawList::new();
    let mut glyph = glyphs()[0];
    glyph.key.size_px_q4 = 24 * 16;
    glyph.x = 100.;
    glyph.y = 85.;
    let mut run = GlyphRunPaint::default();
    if let Some(clip) = clip {
        list.push(DrawCmd::PushClip(fret_render::ClipShape::rect(clip)));
        run.command = 1;
    }
    run.mode = Some(TextRenderMode::Mtsdf);
    run.paint.shadow_blur_px = shadow;
    run.paint.glow_px = glow;
    let source = list.append_glyphs_at(&[glyph], [0.; 2]);
    list.push_glyph_pass(source, Color::WHITE, [0.; 2], stroke);
    if clip.is_some() {
        list.push(DrawCmd::PopClip);
    }
    (list, run)
}

#[test]
fn automatic_spread_keeps_wide_effects_round_at_small_ppem() {
    let mut scene = Scene::new(headless_gpu());
    let mut draw = |stroke, shadow, glow| {
        let (list, run) = small_effect(stroke, shadow, glow, None);
        scene.screen(
            &list,
            PrepareConfig::new()
                .with_glyph_display_transfer(ColorTransfer::Linear)
                .with_gamma(GammaParams::NEUTRAL)
                .with_glyph_runs([run]),
        )
    };
    let fill = draw(0., 0., 0.);
    let sanitized = draw(f32::INFINITY, f32::NAN, f32::INFINITY);
    assert!(fill == sanitized);
    for (stroke, shadow, glow) in [(8., 0., 0.), (0., 18., 0.), (0., 0., 18.)] {
        let pixels = draw(stroke, shadow, glow);
        let a = |x: usize, y: usize| pixels[y * 448 + x][3];
        assert!(a(99, 75) > 15, "missing overhang {stroke}/{shadow}/{glow}");
        assert_eq!(a(114, 84), 0, "filled empty lower corner");
        assert_eq!(a(95, 61), 0, "filled upper corner");
        // No abrupt jumps where a saturated field meets the tile boundary.
        if stroke == 0. {
            assert!(a(97, 75) > 2, "blur did not grow past six texels");
            for y in 56..96 {
                for x in 90..127 {
                    if a(x, y) > 0
                        && [a(x - 1, y), a(x + 1, y), a(x, y - 1), a(x, y + 1)].contains(&0)
                    {
                        assert!(a(x, y) <= 24, "hard cutoff at {x},{y}: {}", a(x, y));
                    }
                }
            }
        }
    }
}

#[test]
fn cold_clip_probe_keeps_stroke_and_glow_outside_the_ink() {
    for (stroke, glow) in [(8., 0.), (0., 10.)] {
        // The right edge of F is at x=114. The pen and the outline are both
        // outside the clip. A warm atlas bypasses the cold ink probe.
        let mut scene = Scene::new(headless_gpu());
        let clip = Rect::new(116., 60., 5., 18.);
        let mut draw = |clip| {
            let (list, run) = small_effect(stroke, 0., glow, clip);
            scene.screen(&list, PrepareConfig::new().with_glyph_runs([run]))
        };
        let cold = draw(Some(clip));
        let full = draw(None);
        assert!(
            cold.iter().any(|p| p[3] > 5),
            "lost clipped overhang {stroke}/{glow}"
        );
        for (i, p) in cold.iter().enumerate() {
            let inside = (116..121).contains(&(i % 448)) && (60..78).contains(&(i / 448));
            assert_eq!(p[3], if inside { full[i][3] } else { 0 });
        }
    }
}

#[test]
fn wide_and_tiny_atlas_strokes_preserve_the_raster_outline() {
    let mut scene = Scene::new(headless_gpu());
    let mut draw = |width, mode| {
        let (list, mut run) = small_effect(width, 0., 0., None);
        run.mode = Some(mode);
        scene.screen(&list, PrepareConfig::new().with_glyph_runs([run]))
    };
    let wide = draw(18., TextRenderMode::Mtsdf);
    let sdf = draw(18., TextRenderMode::Sdf);
    assert!(wide == sdf && wide[75 * 448 + 95][3] > 200);
    let mut tiny = Scene::new(headless_gpu());
    tiny.renderer
        .set_glyph_atlas_budget(fret_wgpu::atlas::GlyphAtlasBudget::new(1, 32 * 32));
    let mut draw = |width, mode| {
        let (list, mut run) = small_effect(width, 0., 0., None);
        run.mode = Some(mode);
        tiny.screen(&list, PrepareConfig::new().with_glyph_runs([run]))
    };
    let stroke = draw(4., TextRenderMode::Mtsdf);
    let raster = draw(4., TextRenderMode::Coverage);
    assert!(stroke == raster && raster.iter().any(|p| p[3] > 200));
    assert!(stroke != draw(0., TextRenderMode::Mtsdf));
}

#[test]
fn odd_clipped_compact_blur_has_no_bright_border_halo() {
    let mut scene = Scene::new(headless_gpu());
    let mut list = DrawList::new();
    let bounds = Rect::new(84., 61., 17., 17.);
    list.push(DrawCmd::PushClip(fret_render::ClipShape::rect(bounds)));
    let id = list.push_layer_effect(LayerEffect::default().with_blur(8.));
    list.push(DrawCmd::PushLayer {
        bounds,
        opacity: 1.,
        blend_mode: BlendMode::SrcOver,
        effect: Some(id),
    });
    list.push_quad(
        bounds,
        Color::WHITE,
        Default::default(),
        1.,
        Default::default(),
    );
    list.push(DrawCmd::PopLayer);
    list.push(DrawCmd::PopClip);
    let desktop = scene.screen(
        &list,
        PrepareConfig::new().with_budget_preset(RenderBudgetPreset::Desktop),
    );
    let compact = scene.screen(
        &list,
        PrepareConfig::new().with_budget_preset(RenderBudgetPreset::Compact),
    );
    assert!(desktop[69 * 448 + 92][3] > 60);
    for (i, (c, d)) in compact.iter().zip(&desktop).enumerate() {
        let (x, y) = (i % 448, i / 448);
        if (84..101).contains(&x) && (61..78).contains(&y) {
            assert!(
                c[3] <= d[3].saturating_add(3) && c[3].abs_diff(d[3]) <= 12,
                "{x},{y}: {c:?} vs {d:?}"
            );
        } else {
            assert_eq!(c[3], 0);
        }
    }
}

#[test]
fn projected_effect_widths_scale_together_in_logical_space() {
    let mut scene = Scene::new(headless_gpu());
    for (stroke, shadow, glow) in [(6., 0., 0.), (0., 6., 0.), (0., 0., 6.), (4., 2., 0.)] {
        let (normal, run) = small_effect(stroke, shadow, glow, None);
        let mut scaled = DrawList::new();
        // Double around (100.5,75.5) to land comparisons at pixel centers.
        scaled.push_transform([
            [2., 0., 0., 0.],
            [0., 2., 0., 0.],
            [0., 0., 1., 0.],
            [-100.5, -75.5, 0., 1.],
        ]);
        let mut glyph = glyphs()[0];
        glyph.key.size_px_q4 = 24 * 16;
        glyph.x = 100.;
        glyph.y = 85.;
        let source = scaled.append_glyphs_at(&[glyph], [0.; 2]);
        scaled.push_glyph_pass(source, Color::WHITE, [0.; 2], stroke);
        scaled.push(DrawCmd::PopTransform);
        let config = |r| {
            PrepareConfig::new()
                .with_glyph_display_transfer(ColorTransfer::Linear)
                .with_glyph_runs([r])
        };
        let a = scene.screen(&normal, config(run));
        let mut transformed = run;
        transformed.command = 1;
        let b = scene.screen(&scaled, config(transformed));
        for x in 97..=100 {
            let left = a[75 * 448 + x][3];
            let right = b[75 * 448 + 2 * x - 100][3];
            // A hard stroke retains its one-device-pixel AA ramp at either zoom.
            if stroke > 0. && shadow == 0. && (1..255).contains(&left) {
                continue;
            }
            assert!(
                left.abs_diff(right) <= 4,
                "{stroke}/{shadow}/{glow} x={x} alpha={left}/{right}"
            );
        }
    }
}

#[test]
fn exhausted_vector_budget_defers_visible_overhang_for_the_next_frame() {
    let mut scene = Scene::new(headless_gpu());
    let (list, run) = small_effect(8., 0., 0., Some(Rect::new(116., 60., 5., 18.)));
    let cache = scene.renderer.glyph_cache();
    let mut budget = fret_wgpu::FrameGlyphBudget::default();
    budget.max_mtsdf = 0;
    cache.begin_frame(budget);
    let config = || PrepareConfig::new().with_glyph_runs([run]);
    scene.screen(&list, config());
    assert!(scene.state.has_deferred_glyphs());
    cache.end_frame();
    let pixels = scene.screen(&list, config());
    assert!(pixels.iter().any(|p| p[3] > 5));
}

#[test]
fn command_modes_override_defaults_and_yield_to_explicit_run_paint() {
    use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
    use fret_render::GlyphRunFlags;
    let grid = TextRenderMode::PixelCrisp {
        base_ppem: 16,
        world_aa: false,
    };
    let coverage = TextRenderMode::Coverage;
    let mut scene = Scene::new(headless_gpu());
    let build = |first, second| {
        let mut list = DrawList::new();
        let glyphs = glyphs();
        for (slice, mode) in [(&glyphs[..2], first), (&glyphs[2..], second)] {
            let source = list.append_glyphs_at(slice, [0.; 2]);
            list.push_glyph_pass_with_flags(
                source,
                Color::WHITE,
                [0.; 2],
                0.,
                GlyphRunFlags::new(mode, false),
            );
        }
        list
    };
    let auto = TextRenderMode::Auto;
    let mixed = build(grid, auto);
    let default = || PrepareConfig::new().with_text_render_mode(coverage);
    let reference = scene.screen(&build(auto, auto), default());
    let pixels = scene.screen(&mixed, default());
    assert_ne!(pixels, reference);
    assert_eq!(
        pixels,
        scene.screen(
            &build(grid, coverage),
            PrepareConfig::new().with_text_render_mode(grid)
        )
    );
    let mut paint = GlyphRunPaint::default();
    paint.mode = Some(coverage);
    assert_eq!(
        reference,
        scene.screen(&mixed, default().with_glyph_runs([paint]))
    );
    let mut cpu = CpuUiRenderer::new();
    cpu.glyph_cache_mut().set_text_render_mode(coverage);
    let mut render = |list: &DrawList| {
        let mut bytes = vec![0; 448 * 160 * 4];
        cpu.render(
            list,
            CpuTarget {
                pixels: &mut bytes,
                width: 448,
                height: 160,
                stride: 448 * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.,
            },
            DamageRegion::FULL,
            &TestFont,
        )
        .unwrap();
        bytes
    };
    let actual = render(&mixed);
    assert_eq!(actual, render(&build(grid, coverage)));
    assert_ne!(actual, render(&build(auto, auto)));
    assert_ne!(actual, render(&build(grid, grid)));
    save("command_modes.png", &[&pixels, &reference]);
}

#[test]
fn modulated_alpha_saturates_before_half_float_blending() {
    let mut scene = Scene::new(headless_gpu());
    let mut list = DrawList::new();
    let source = list.append_modulated_glyphs_at(&glyphs(), [0.; 2], |_| {
        (
            [0.; 2],
            fret_render::GlyphModulation {
                color_scale: [1., 1., 1., 2.],
            },
        )
    });
    list.push_glyph_pass(source, Color::WHITE, [0.; 2], 0.);
    let mut render = |list: &DrawList| -> Vec<[u16; 4]> {
        scene.draw(
            list,
            PrepareConfig::new().with_gamma(GammaParams::NEUTRAL),
            PassTargetKey::new(Rgba16Float),
            None,
        )
    };
    let reference = render(&text(Color::WHITE));
    let pixels = render(&list);
    // Binary16 positive finite channels at or below 1.0, including covered edges.
    assert!(pixels.iter().all(|pixel| pixel[3] <= 0x3c00));
    assert!(pixels.iter().any(|pixel| pixel[3] == 0x3c00));
    assert!(pixels == reference);
}

#[test]
fn mixed_text_modes_and_wave_modifiers_share_one_draw_list() {
    use fret_core::{
        NodeKind, NodeStyle, UiTree,
        layout::Length,
        paint::{PaintCache, extract_draw_list},
        text::{
            GlyphModifierContext, GlyphModifierOutput, ParagraphShapeRequest, ShapedParagraph,
            TextGlyphModifier, TextLayoutCache, TextStyle,
        },
    };
    let mut scene = Scene::new(headless_gpu());
    let mut cache = TextLayoutCache::new();
    assert!(cache.register_font_bytes(FONT) > 0);
    let pixel = TextRenderMode::PixelCrisp {
        base_ppem: 12,
        world_aa: false,
    };
    let style = |size, mode| {
        TextStyle::default().with(|s| {
            s.font_size = Length::Px(size);
            s.render_mode = mode;
        })
    };
    let wave = TextGlyphModifier::new(|ctx: &GlyphModifierContext| {
        let phase = ctx.glyph_ordinal as f32 * 0.85 + ctx.time_seconds as f32;
        let mut sample = GlyphModifierOutput::default();
        sample.offset[1] = 7. * phase.sin();
        sample.color_scale = [0.52 + 0.46 * phase.cos(), 0.63 + 0.34 * phase.sin(), 1., 1.];
        sample
    })
    .with_max_displacement(7.);
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.node_mut(root)
        .unwrap()
        .set_bounds(Rect::new(0., 0., 448., 160.))
        .unwrap();
    let mut add = |label: &str, y, size, modifier| {
        let id = tree.spawn(
            NodeKind::Text(label.into()),
            NodeStyle::default().with(|s| s.text_color = Color::WHITE),
        );
        tree.append_child(root, id).unwrap();
        let mut node = tree.node_mut(id).unwrap();
        node.set_bounds(Rect::new(16., y, 205., 50.)).unwrap();
        node.set_text_style(Some(style(size, pixel))).unwrap();
        tree.set_text_glyph_modifier(id, modifier).unwrap();
    };
    add("Glyphs", 24., 44., None);
    add("Waveform", 98., 36., Some(wave.clone()));
    let mut list = DrawList::new();
    extract_draw_list(
        &tree,
        root,
        &mut cache,
        &mut PaintCache::new(),
        1.,
        &mut list,
    );
    let mut paragraph = ShapedParagraph::default();
    let mut shape = |label: &str, size, mode, paragraph: &mut ShapedParagraph| {
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(label, style(size, mode)),
            paragraph,
        );
    };
    let distance = TextRenderMode::Mtsdf;
    shape("Glyphs", 44., distance, &mut paragraph);
    paragraph
        .emit_draw_list([240., 24.], Color::WHITE, &mut list)
        .unwrap();
    shape("Waveform", 36., distance, &mut paragraph);
    paragraph
        .emit_draw_list_with_modifier(
            [240., 98.],
            Color::WHITE,
            &[],
            0.,
            |ctx| wave.evaluate(ctx),
            &mut list,
        )
        .unwrap();
    let modes: Vec<_> = list
        .commands()
        .iter()
        .filter_map(|cmd| match cmd {
            DrawCmd::GlyphRun { flags, .. } => Some(flags.render_mode()),
            _ => None,
        })
        .collect();
    assert_eq!(modes, [pixel, pixel, distance, distance]);
    let caption = Color::from_linear(0.33, 0.72, 0.92, 1.);
    for (label, origin) in [
        ("PixelCrisp", [16., 5.]),
        ("Mtsdf", [240., 5.]),
        ("UiTree", [16., 79.]),
        ("ShapedParagraph", [240., 79.]),
    ] {
        shape(label, 14., TextRenderMode::Coverage, &mut paragraph);
        paragraph
            .emit_draw_list(origin, caption, &mut list)
            .unwrap();
    }
    let pixels: Vec<Pixel> =
        scene.draw_resolved(&list, PrepareConfig::new().with_fonts(&cache), TARGET, None);
    for x in [0, 224] {
        let region = |top, bottom| {
            pixels
                .as_chunks::<448>()
                .0
                .iter()
                .take(bottom)
                .skip(top)
                .flat_map(|row| &row[x..x + 224])
        };
        assert!(region(27, 78).filter(|p| p[3] > 160).count() > 500);
        assert!(
            region(100, 159)
                .filter(|p| p[2].saturating_sub(p[0]) > 30)
                .count()
                > 250
        );
    }
    if std::env::var_os("FRET_GLYPH_DUMP_DIR").is_some() {
        println!("Glyph rendering adapter {}", scene.gpu.0.get_info().name);
    }
    save("mixed_text_modes_and_modifiers.png", &[&pixels]);
}
