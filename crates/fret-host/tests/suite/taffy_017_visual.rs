#![cfg(not(target_arch = "wasm32"))]

use std::{fs, path::Path, sync::Arc};

use fret_core::{
    UiTree,
    layout::{LayoutPass, ViewportMetrics},
    paint::{PaintCache, extract_draw_list},
    text::{Blob, TextLayoutCache},
};
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_data::{DataStore, parse_blueprint, patch::mount_blueprint};
use fret_render::{Color, DamageRegion, DrawList};

fn render_dsl_to_rgba(
    source: &str,
    width: u32,
    height: u32,
) -> (UiTree, fret_data::patch::MountedBlueprint, Vec<u8>) {
    let blueprint = parse_blueprint(source).expect("compile @fret(1) visual showcase");
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount =
        mount_blueprint(&mut tree, &mut store, blueprint, "Main", None).expect("mount showcase");

    let mut text = TextLayoutCache::new();
    text.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::REGULAR)));
    text.register_font_blob(Blob::new(Arc::new(ttf_noto_sans::BOLD)));

    let viewport = ViewportMetrics::new([width as f32, height as f32]);
    tree.layout(LayoutPass::new(viewport).with_text(&mut text, 1.0));

    let mut draw = DrawList::new();
    let mut paint = PaintCache::new();
    extract_draw_list(&tree, mount.root(), &mut text, &mut paint, 1.0, &mut draw);

    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let mut renderer = CpuUiRenderer::new();
    renderer.set_clear_color(Color::from_srgb8(15, 19, 27, 255));
    renderer
        .render(
            &draw,
            CpuTarget {
                pixels: &mut pixels,
                width,
                height,
                stride: (width * 4) as usize,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            &text,
        )
        .expect("render CPU showcase");

    (tree, mount, pixels)
}

fn maybe_dump_png(filename: &str, width: u32, height: u32, pixels: &[u8]) {
    let Some(dir) = std::env::var_os("FRET_DUMP_TAFFY17_DIR") else {
        return;
    };
    let dir = Path::new(&dir);
    fs::create_dir_all(dir).expect("create PNG dump dir");
    let path = dir.join(filename);
    let file = fs::File::create(&path).expect("create PNG file");
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .expect("write PNG header")
        .write_image_data(pixels)
        .expect("write PNG pixels");
}

#[test]
fn grid_lanes_masonry_renders_responsive_waterfall_with_span_and_dense_backfill() {
    let source = r##"@fret(1)
export component Main() {
    col(
        w: 620dp,
        h: 420dp,
        pad: 20dp,
        gap: 14dp,
        bg: #0f131b,
        color: #f1f5f9,
        font_size: 13dp,
        line_height: 1.3x,
    ) {
        text("Grid Lanes — repeat(.auto_fill, minmax(160dp, 1fr)), dense: true", font_weight: 700, color: #e2e8f0, selectable: false)
        grid_lanes &lanes(
            w: 1fr,
            cols: repeat(.auto_fill, minmax(160dp, 1fr)),
            align_x: .stretch,
            gap: 12dp,
            dense: true,
            fit_tolerance: 8dp,
        ) {
            col &c1(h: 52dp, pad: 12dp, bg: #1e3a5f, radius: 10dp, border: { width: 1dp, color: #3b82f6 }) {
                text("Card 1 (52dp)", font_weight: 700, selectable: false)
            }
            col &c2(h: 112dp, pad: 12dp, bg: #14532d, radius: 10dp, border: { width: 1dp, color: #22c55e }) {
                text("Card 2 (112dp)", font_weight: 700, selectable: false)
            }
            col &c3(h: 96dp, pad: 12dp, bg: #581c87, radius: 10dp, border: { width: 1dp, color: #a855f7 }) {
                text("Card 3 (96dp)", font_weight: 700, selectable: false)
            }
            col &c4(col_span: 2, h: 74dp, pad: 12dp, bg: #7c2d12, radius: 10dp, border: { width: 1dp, color: #f97316 }) {
                text("Card 4 — col_span: 2 (74dp)", font_weight: 700, selectable: false)
                text("Spans two lanes cleanly", color: #fed7aa, selectable: false)
            }
            col &c5(h: 48dp, pad: 12dp, bg: #164e63, radius: 10dp, border: { width: 1dp, color: #06b6d4 }) {
                text("Card 5 dense (48dp)", font_weight: 700, selectable: false)
            }
            col &c6(h: 92dp, pad: 12dp, bg: #713f12, radius: 10dp, border: { width: 1dp, color: #eab308 }) {
                text("Card 6 (92dp)", font_weight: 700, selectable: false)
            }
            col &c7(h: 66dp, pad: 12dp, bg: #831843, radius: 10dp, border: { width: 1dp, color: #ec4899 }) {
                text("Card 7 (66dp)", font_weight: 700, selectable: false)
            }
            col &c8(h: 72dp, pad: 12dp, bg: #1e293b, radius: 10dp, border: { width: 1dp, color: #94a3b8 }) {
                text("Card 8 (72dp)", font_weight: 700, selectable: false)
            }
            col &c9(h: 56dp, pad: 12dp, bg: #064e3b, radius: 10dp, border: { width: 1dp, color: #10b981 }) {
                text("Card 9 (56dp)", font_weight: 700, selectable: false)
            }
        }
    }
}
"##;

    let (tree, mount, pixels) = render_dsl_to_rgba(source, 620, 420);
    let rect = |name| {
        tree.bounds(mount.named_node(name).expect("handle"))
            .expect("rect")
    };

    // 580dp inner width with minmax(160dp, 1fr) and 12dp gap produces 3 equal columns (~185.3dp).
    let r1 = rect("c1");
    let r2 = rect("c2");
    let r3 = rect("c3");
    let r4 = rect("c4");
    let r5 = rect("c5");
    assert!((r1.y - r2.y).abs() < 0.5 && (r2.y - r3.y).abs() < 0.5);
    assert!(r1.x < r2.x && r2.x < r3.x);
    // Spanning card spans 2 columns (~382.6dp > 350dp).
    assert!(
        r4.width > r1.width * 1.9,
        "expected 2-column span: {r4:?} vs {r1:?}"
    );
    // The 60dp opening holds a 48dp card and its trailing 12dp gutter.
    assert_eq!(r4.x, r1.x);
    assert_eq!(r4.y, r2.y + r2.height + 12.);
    assert_eq!(r5.x, r1.x);
    assert_eq!(r5.y, r1.y + r1.height + 12.);
    assert_eq!(r5.y + r5.height + 12., r4.y);

    let sparse = source.replace("dense: true", "dense: false");
    let (sparse_tree, sparse_mount, sparse_pixels) = render_dsl_to_rgba(&sparse, 620, 420);
    let sparse_rect = |name| {
        sparse_tree
            .bounds(sparse_mount.named_node(name).unwrap())
            .unwrap()
    };
    assert_eq!(sparse_rect("c4"), r4);
    let sparse_fifth = sparse_rect("c5");
    assert_eq!(sparse_fifth.x, r3.x);
    assert_eq!(sparse_fifth.y, r3.y + r3.height + 12.);
    assert!(sparse_fifth.y > r5.y);
    // Sample the right padding of card 5, clear of its text and rounded corners.
    let x = (r5.x + r5.width - 12.) as usize;
    let y = (r5.y + r5.height * 0.5) as usize;
    let sample = y * 620 + x;
    let (rgba, _) = pixels.as_chunks::<4>();
    assert_eq!(rgba[sample], [0x16, 0x4e, 0x63, 255]);
    assert_eq!(
        sparse_pixels.as_chunks::<4>().0[sample],
        [0x0f, 0x13, 0x1b, 255]
    );
    assert!(rgba.iter().any(|px| px[0] > 180 && px[3] == 255));

    maybe_dump_png("grid_lanes_masonry.png", 620, 420, &pixels);
}

#[test]
fn flexbox_balance_renders_comparison_against_greedy_wrap() {
    let source = r##"@fret(1)
export component Main() {
    col(
        w: 520dp,
        h: 340dp,
        pad: 24dp,
        gap: 20dp,
        bg: #0f131b,
        color: #f8fafc,
        font_size: 13dp,
        line_height: 1.3x,
    ) {
        col(w: 1fr, pad: 16dp, gap: 10dp, bg: #161c28, radius: 12dp, border: { width: 1dp, color: #334155 }) {
            text("Greedy wrap (wrap: true) — 4 chips on row 1, 1 orphan on row 2", font_weight: 700, color: #cbd5e1, selectable: false)
            flow &greedy(w: 420dp, dir: .row, wrap: true, gap: 8dp) {
                row &g1(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #334155, radius: 17dp) { text("Alpha", selectable: false) }
                row &g2(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #334155, radius: 17dp) { text("Bravo", selectable: false) }
                row &g3(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #334155, radius: 17dp) { text("Charlie", selectable: false) }
                row &g4(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #334155, radius: 17dp) { text("Delta", selectable: false) }
                row &g5(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #991b1b, radius: 17dp, border: { width: 1dp, color: #f87171 }) { text("Orphan", font_weight: 700, selectable: false) }
            }
        }
        col(w: 1fr, pad: 16dp, gap: 10dp, bg: #161c28, radius: 12dp, border: { width: 1dp, color: #2563eb }) {
            text("Balanced wrap (wrap: .balance) — 3 chips on row 1, 2 chips on row 2", font_weight: 700, color: #93c5fd, selectable: false)
            flow &balanced(w: 420dp, dir: .row, wrap: .balance, gap: 8dp) {
                row &b1(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #1d4ed8, radius: 17dp) { text("Alpha", selectable: false) }
                row &b2(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #1d4ed8, radius: 17dp) { text("Bravo", selectable: false) }
                row &b3(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #1d4ed8, radius: 17dp) { text("Charlie", selectable: false) }
                row &b4(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #047857, radius: 17dp) { text("Delta", selectable: false) }
                row &b5(w: 96dp, h: 34dp, align_x: .center, align_y: .center, bg: #047857, radius: 17dp) { text("Echo", selectable: false) }
            }
        }
    }
}
"##;

    let (tree, mount, pixels) = render_dsl_to_rgba(source, 520, 340);
    let rect = |name| {
        tree.bounds(mount.named_node(name).expect("handle"))
            .expect("rect")
    };

    // Greedy wrap puts 4 items on row 1 and 1 orphan on row 2.
    assert!((rect("g1").y - rect("g4").y).abs() < 0.5);
    assert!(rect("g5").y > rect("g1").y + 30.0);

    // Balanced wrap puts 3 items on row 1 and 2 items on row 2.
    assert!((rect("b1").y - rect("b3").y).abs() < 0.5);
    assert!(rect("b4").y > rect("b1").y + 30.0);
    assert!((rect("b4").y - rect("b5").y).abs() < 0.5);

    maybe_dump_png("flexbox_balance.png", 520, 340, &pixels);
}
