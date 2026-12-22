#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::{env, fs, io::BufWriter, path::PathBuf};

use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_render::{
    Color, DamageRegion, DrawList, FontResolver, FontSource, GlyphKey, PositionedGlyph, UiSurface,
    font_resolver,
    test_support::{linear_to_rgba8, premultiplied_srgb},
};
use fret_wgpu::{
    ColorTransfer, GammaParams, PassTargetKey, UiRenderPass, WgpuUiRenderer,
    test_support::{
        GpuContext, OffscreenColor, OffscreenTarget, channel_deltas, headless_gpu, read_pixels,
        record_offscreen, write_rgba_png,
    },
};
use skrifa::MetadataProvider;

type Rgba = [u8; 4];

const INTER: &[u8] = include_bytes!("../../../registries/fret-ui-app/fonts/InterVariable.ttf");
const SIZES: [u16; 4] = [11, 12, 13, 14];
const PHASES: [f32; 4] = [0.0, 0.25, 0.5, 0.75];
const PHASE_WIDTH: usize = 88;
const ROW_HEIGHT: usize = 24;
const BASELINE: usize = 18;
const WIDTH: usize = PHASE_WIDTH * PHASES.len();
const HEIGHT: usize = ROW_HEIGHT * SIZES.len();
const EXTENT: [u32; 2] = [WIDTH as u32, HEIGHT as u32];
const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
const H_X: usize = 5;
const O_X: usize = 18;
const SPECIMEN: [(char, usize); 8] = [
    ('H', H_X),
    ('O', O_X),
    ('I', 34),
    ('l', 39),
    ('1', 43),
    ('0', 55),
    ('8', 65),
    ('e', 75),
];
const SURFACES: [(&str, Rgba, Rgba); 3] = [
    ("Light #FAFAFA", [250, 250, 250, 255], [24, 24, 27, 255]),
    ("Dark #09090B", [9, 9, 11, 255], [244, 244, 245, 255]),
    (
        "Translucent #18181BCC",
        [24, 24, 27, 204],
        [244, 244, 245, 255],
    ),
];
const GAP: usize = 4;
const PNG_WIDTH: usize = 2 * WIDTH + GAP;
const PNG_HEIGHT: usize = SURFACES.len() * (HEIGHT + GAP) - GAP;
const DIVIDER: Rgba = [112, 112, 112, 255];

#[test]
fn windows_100_dpi_small_text_matches_software() {
    let context = headless_gpu();
    let mut gpu = WgpuUiRenderer::new(&context.1, &context.0).unwrap();
    let mut cpu = CpuUiRenderer::new();
    let fonts = font_resolver(|id| {
        (id == 0).then_some(FontSource {
            data: INTER,
            index: 0,
            normalized_coords: &[],
            embolden: false,
            skew_degrees: None,
        })
    });
    // Select the Windows parameters explicitly so the fixture is reproducible on other hosts.
    let gamma = GammaParams::from_gamma_and_contrast(1.8, 0.5);
    #[cfg(target_os = "windows")]
    assert_eq!(GammaParams::platform_default(), gamma);
    let mut capture = |list: &DrawList, paper: Color, gamma| {
        cpu.set_clear_color(paper);
        cpu.set_glyph_presentation(gamma, ColorTransfer::Srgb);
        gpu.set_gamma(gamma);
        [
            render_cpu(&mut cpu, list, &fonts),
            render_gpu(&context, &mut gpu, list, &fonts, paper),
        ]
    };
    let mut artifact = env::var_os("FRET_RENDER_CALIBRATION_DIR").map(|directory| {
        (
            PathBuf::from(directory),
            Vec::with_capacity(PNG_WIDTH * PNG_HEIGHT),
        )
    });

    println!(
        "Inter Regular, 1.0x, horizontal phases {PHASES:?}, gamma=1.8 contrast=0.5, sRGB transfer"
    );
    for (label, paper, ink) in SURFACES {
        let list = specimens(decode(ink));
        let [cpu, gpu] = capture(&list, decode(paper), gamma);
        // Transparent controls reveal glyph coverage directly in alpha. Keep the display
        // transfer fixed so the neutral comparison isolates gamma/contrast.
        let coverage = capture(&list, Color::TRANSPARENT, gamma);
        let neutral = capture(&list, Color::TRANSPARENT, GammaParams::default());
        assert_eq!(
            cpu[0], paper,
            "{label} was rendered over a different software clear"
        );
        assert!(
            channel_deltas(gpu[0], premultiplied_srgb(paper))
                .into_iter()
                .all(|delta| delta <= 1)
        );
        let cpu_premultiplied: Vec<_> = cpu.iter().copied().map(premultiplied_srgb).collect();

        for (row, ppem) in SIZES.into_iter().enumerate() {
            let y = row * ROW_HEIGHT * WIDTH;
            let band = y..y + ROW_HEIGHT * WIDTH;
            report_row(
                &format!("{label} {ppem}px"),
                paper[3] < 255,
                [&cpu_premultiplied[band.clone()], &gpu[band.clone()]],
                [&coverage[0][band.clone()], &coverage[1][band.clone()]],
                [&neutral[0][band.clone()], &neutral[1][band]],
            );
        }
        if let Some((_, pixels)) = &mut artifact {
            append_strip(pixels, &cpu, &gpu);
        }
    }

    if let Some((directory, pixels)) = artifact {
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("small-text-100dpi.png");
        let file = fs::File::create(&path).unwrap();
        write_rgba_png(
            BufWriter::new(file),
            [PNG_WIDTH as u32, PNG_HEIGHT as u32],
            &pixels,
            true,
        )
        .unwrap();
        println!(
            "{} (CPU left, GPU right; Light, Dark, Translucent top to bottom; rows 11–14px)",
            path.display()
        );
    }
}

fn decode([r, g, b, a]: Rgba) -> Color {
    Color::from_srgb8(r, g, b, a)
}

fn specimens(ink: Color) -> DrawList {
    let font = skrifa::FontRef::from_index(INTER, 0).unwrap();
    let charmap = font.charmap();
    let glyph_ids = SPECIMEN.map(|(ch, _)| charmap.map(ch).unwrap().to_u32() as u16);
    let mut list = DrawList::new();
    for (row, ppem) in SIZES.into_iter().enumerate() {
        for (column, phase) in PHASES.into_iter().enumerate() {
            let glyphs = std::array::from_fn::<_, { SPECIMEN.len() }, _>(|i| PositionedGlyph {
                key: GlyphKey {
                    font_id: 0,
                    glyph_id: glyph_ids[i],
                    size_px_q4: ppem * 16,
                },
                x: (column * PHASE_WIDTH + SPECIMEN[i].1) as f32 + phase,
                y: (row * ROW_HEIGHT + BASELINE) as f32,
            });
            list.push_glyph_run(&glyphs, ink);
        }
    }
    list
}

fn render_cpu(
    renderer: &mut CpuUiRenderer,
    list: &DrawList,
    fonts: &dyn FontResolver,
) -> Vec<Rgba> {
    let mut pixels = vec![[0; 4]; WIDTH * HEIGHT];
    let stats = renderer
        .render(
            list,
            CpuTarget {
                pixels: pixels.as_flattened_mut(),
                width: EXTENT[0],
                height: EXTENT[1],
                stride: WIDTH * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            fonts,
        )
        .unwrap();
    assert_eq!(stats.missing_glyphs, 0);
    pixels
}

fn render_gpu(
    (_, device, queue): &GpuContext,
    renderer: &mut WgpuUiRenderer,
    list: &DrawList,
    fonts: &impl FontResolver,
    paper: Color,
) -> Vec<Rgba> {
    let mut state = renderer.create_pass_state();
    state.set_glyph_display_transfer(ColorTransfer::Srgb);
    let stats = renderer
        .prepare_with_resolver(
            &mut state,
            queue,
            list,
            TARGET,
            UiSurface::Offscreen {
                width: WIDTH as f32,
                height: HEIGHT as f32,
                scale_factor: 1.0,
            },
            fonts,
        )
        .unwrap();
    assert_eq!(
        stats.glyph_instances as usize,
        SIZES.len() * PHASES.len() * SPECIMEN.len()
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    let clear = wgpu::Color {
        r: f64::from(paper.r * paper.a),
        g: f64::from(paper.g * paper.a),
        b: f64::from(paper.b * paper.a),
        a: f64::from(paper.a),
    };
    let target = OffscreenTarget::new(EXTENT, TARGET).with_color(OffscreenColor::Clear(clear));
    let readback = record_offscreen(device, &mut encoder, target, |pass| {
        renderer.render_screen(&state, &mut UiRenderPass::new(pass, EXTENT))
    })
    .unwrap();
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}

fn report_row(
    label: &str,
    translucent: bool,
    display: [&[Rgba]; 2],
    coverage: [&[Rgba]; 2],
    neutral: [&[Rgba]; 2],
) {
    let [cpu, gpu] = display;
    let [tuned_cpu, tuned_gpu] = coverage;
    let [neutral_cpu, neutral_gpu] = neutral;
    let mut alpha_max = 0;
    let mut rgb_max = 0;
    let mut rgb_pixels_over_one = 0;
    let mut max_linear_lsb = 0.0_f32;
    let mut blend_mismatch = None;
    let mut gamma_delta = 0;
    let mut edge_pixels = 0;
    // Opaque colors have one sRGB code point or one linear UNORM8 step of tolerance.
    // The extra step for translucent RGB accounts for the CPU straight-to-premul conversion.
    let blend_tolerance = 1 + u8::from(translucent);
    for (i, (&cpu, &gpu)) in cpu.iter().zip(gpu).enumerate() {
        let [dr, dg, db, da] = channel_deltas(cpu, gpu);
        let rgb = [dr, dg, db];
        let max = dr.max(dg).max(db);
        rgb_max = rgb_max.max(max);
        rgb_pixels_over_one += usize::from(max > 1);
        alpha_max = alpha_max
            .max(da)
            .max(tuned_cpu[i][3].abs_diff(tuned_gpu[i][3]))
            .max(neutral_cpu[i][3].abs_diff(neutral_gpu[i][3]));
        gamma_delta = gamma_delta.max(tuned_gpu[i][3].abs_diff(neutral_gpu[i][3]));
        edge_pixels += usize::from((1..255).contains(&tuned_gpu[i][3]));
        let Color {
            r: cr,
            g: cg,
            b: cb,
            ..
        } = decode(cpu);
        let Color {
            r: gr,
            g: gg,
            b: gb,
            ..
        } = decode(gpu);
        for (byte_delta, linear_lsb) in rgb
            .into_iter()
            .zip([(cr - gr).abs(), (cg - gg).abs(), (cb - gb).abs()].map(|v| v * 255.0))
        {
            max_linear_lsb = max_linear_lsb.max(linear_lsb);
            if byte_delta > blend_tolerance && linear_lsb > f32::from(blend_tolerance) + 0.0001 {
                blend_mismatch.get_or_insert((i % WIDTH, i / WIDTH, cpu, gpu));
            }
        }
    }

    let profiles = display.map(stem_profiles);
    println!(
        "{label} antialiased_pixels={edge_pixels} gamma_alpha_max_lsb={gamma_delta} parity_alpha_max_lsb={alpha_max} premul_rgb_max_lsb={rgb_max} rgb_pixels_over_1_lsb={rgb_pixels_over_one} linear_rgb_max_lsb={max_linear_lsb:.3} H_stem_min={:?} O_stem_min={:?} O_counter_min_px={:?}",
        profiles.map(|(h, _, _)| h),
        profiles.map(|(_, o, _)| o),
        profiles.map(|(_, _, gap)| gap)
    );
    assert!(
        alpha_max <= 1,
        "{label} alpha parity drifted by {alpha_max} LSB"
    );
    assert!(
        blend_mismatch.is_none(),
        "{label} exceeded the blend budget at {blend_mismatch:?}"
    );
    assert!(
        edge_pixels > 32 && gamma_delta > 0,
        "{label} did not exercise the calibration curve"
    );
    for (h, o, gap) in profiles {
        assert!(
            h >= 40 && o >= 40 && gap >= 1,
            "{label} lost a stem or counter: {profiles:?}"
        );
    }
}

// Rec. 709-weighted sRGB code value. Premultiplied RGB shows the result over black,
// including the contribution of alpha to the translucent panel's displayed contrast.
fn luma([r, g, b, _]: Rgba) -> u8 {
    (0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)).round() as u8
}

fn stem_profiles(band: &[Rgba]) -> (u8, u8, usize) {
    let paper = luma(band[0]);
    let mut h_min = u8::MAX;
    let mut o_min = u8::MAX;
    let mut counter_min = usize::MAX;
    for column in 0..PHASES.len() {
        let profile = |x, y| {
            let start = y * WIDTH + column * PHASE_WIDTH + x;
            let ink: [u8; 12] = std::array::from_fn(|i| luma(band[start + i]).abs_diff(paper));
            let left = ink.iter().position(|&value| value >= 40);
            let right = ink.iter().rposition(|&value| value >= 40);
            match (left, right) {
                (Some(left), Some(right)) if left < right => {
                    let middle = (left + right) / 2;
                    let left_peak = ink[..=middle].iter().copied().max().unwrap();
                    let right_peak = ink[middle + 1..].iter().copied().max().unwrap();
                    let counter = ink[left + 1..right]
                        .split(|&value| value > 4)
                        .map(<[u8]>::len)
                        .max()
                        .unwrap_or(0);
                    (left_peak.min(right_peak), counter)
                }
                _ => (0, 0),
            }
        };
        let (h, _) = profile(H_X, BASELINE - 2); // Below the crossbar.
        let (o, counter) = profile(O_X, BASELINE - 4);
        h_min = h_min.min(h);
        o_min = o_min.min(o);
        counter_min = counter_min.min(counter);
    }
    (h_min, o_min, counter_min)
}

fn append_strip(pixels: &mut Vec<Rgba>, cpu: &[Rgba], gpu: &[Rgba]) {
    if !pixels.is_empty() {
        pixels.resize(pixels.len() + PNG_WIDTH * GAP, DIVIDER);
    }
    for (cpu, gpu) in cpu
        .as_chunks::<WIDTH>()
        .0
        .iter()
        .zip(gpu.as_chunks::<WIDTH>().0)
    {
        pixels.extend_from_slice(cpu);
        pixels.extend([DIVIDER; GAP]);
        // PNG expects straight alpha. Decode and unpremultiply the GPU's sRGB storage in linear light.
        pixels.extend(gpu.iter().copied().map(|rgba| {
            let Color { r, g, b, a } = decode(rgba);
            if a == 0.0 {
                [0; 4]
            } else {
                linear_to_rgba8([r / a, g / a, b / a, a])
            }
        }));
    }
}
