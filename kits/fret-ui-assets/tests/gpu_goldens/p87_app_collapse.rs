//! RTX 4090 GPU pixel regressions for Plan 87 Wave 1:
//! - `ButtonGroup(attached: true)` outer rounded corners (3-zone outside/arc/interior check),
//!   logical LTR & RTL interior divider seams, non-clipped interactive state strokes
//!   (`.selected`, `.invalid`, `.focus_visible`, per-item `.disabled`), `HoldButton`,
//!   High-Contrast `.Solid` focus indicator contrast (`>= 3:1`), and vertical stretching
//!   under `pointer_coarse` + explicit `min_w`.
//! - Collapsed `@fret_ui/app` thin-facade controls, navigation, choices, and overlays
//!   across Light, Dark, and High-Contrast themes with live open-layer assertions.

use std::{path::PathBuf, time::Duration};

use fret_core::{InputEvent, KeyCode, KeyStroke, layout::Direction, semantics::SemanticsRole};
use fret_render::Rect;
use fret_test::{
    Finder, FretTester,
    golden::{Capture, RgbaImage},
};

use crate::{
    capture_gpu,
    craft_harness::{
        SceneBuilder, contrast_ratio, keyed, pixel_luminance, required_bounds, save_capture,
    },
    package_fixtures,
};

fn save_p87_png(image: &RgbaImage, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_P87_CAPTURE_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        save_capture(image, &dir.join(name));
    }
}

fn capture_checked(ui: &FretTester, size: [u32; 2], png_name: &str, context: &str) -> Capture {
    let capture = capture_gpu(ui, size).unwrap();
    assert!(
        capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0,
        "{context}: expected non-empty GPU capture, got {:?}",
        capture.stats
    );
    assert!(
        ui.draw_list()
            .glyphs()
            .iter()
            .all(|glyph| glyph.key.glyph_id != 0),
        "{context}: missing glyph encountered"
    );
    save_p87_png(&capture.image, png_name);
    capture
}

fn sample_luma(img: &RgbaImage, x: f32, y: f32) -> f32 {
    let [w, h] = img.size();
    let px = (x.floor() as i32).clamp(0, w as i32 - 1) as u32;
    let py = (y.floor() as i32).clamp(0, h as i32 - 1) as u32;
    pixel_luminance(img.pixel(px, py).unwrap())
}

fn assert_all_four_outer_corners(capture: &Capture, root_rect: Rect, context: &str) {
    let [img_w, img_h] = capture.image.size();
    let bg_luma = sample_luma(&capture.image, 4.0, 4.0);
    // Verify 3 distinct zones at each of the 4 outer rounded corners:
    // (1) outside the rounded corner matches surface bg,
    // (2) the 45-degree corner arc paints the continuous outer border stroke,
    // (3) the interior corner (inset 6px) matches the adjacent button's interior fill.
    let corners = [
        (
            "top-left",
            (root_rect.x - 1.0, root_rect.y - 1.0),
            (root_rect.x, root_rect.y),
            (root_rect.x + 6.0, root_rect.y + 6.0),
            (root_rect.x + 12.0, root_rect.y + 6.0),
        ),
        (
            "top-right",
            (root_rect.x + root_rect.width + 1.0, root_rect.y - 1.0),
            (root_rect.x + root_rect.width - 3.5, root_rect.y),
            (root_rect.x + root_rect.width - 7.0, root_rect.y + 6.0),
            (root_rect.x + root_rect.width - 13.0, root_rect.y + 6.0),
        ),
        (
            "bottom-left",
            (root_rect.x - 1.0, root_rect.y + root_rect.height + 1.0),
            (root_rect.x, root_rect.y + root_rect.height - 3.5),
            (root_rect.x + 6.0, root_rect.y + root_rect.height - 7.0),
            (root_rect.x + 12.0, root_rect.y + root_rect.height - 7.0),
        ),
        (
            "bottom-right",
            (
                root_rect.x + root_rect.width + 1.0,
                root_rect.y + root_rect.height + 1.0,
            ),
            (
                root_rect.x + root_rect.width - 3.5,
                root_rect.y + root_rect.height - 3.5,
            ),
            (
                root_rect.x + root_rect.width - 7.0,
                root_rect.y + root_rect.height - 7.0,
            ),
            (
                root_rect.x + root_rect.width - 13.0,
                root_rect.y + root_rect.height - 7.0,
            ),
        ),
    ];
    for (corner_name, (ox, oy), (ax, ay), (ix, iy), (fx, fy)) in corners {
        let outside = sample_luma(&capture.image, ox, oy);
        assert!(
            (outside - bg_luma).abs() < 0.04,
            "{context}: {corner_name} outside pixel ({outside:.4}) should match surface bg ({bg_luma:.4})"
        );
        let mut best_corner_delta = 0.0_f32;
        for dy in 0..4 {
            for dx in 0..4 {
                let px = (ax.floor() as i32 + dx).clamp(0, img_w as i32 - 1) as u32;
                let py = (ay.floor() as i32 + dy).clamp(0, img_h as i32 - 1) as u32;
                let luma = pixel_luminance(capture.image.pixel(px, py).unwrap());
                best_corner_delta = best_corner_delta.max((luma - outside).abs());
            }
        }
        assert!(
            best_corner_delta > 0.018,
            "{context}: {corner_name} rounded outer corner border appears clipped/missing \
             (best_delta={best_corner_delta:.4}, outside={outside:.4}, root_rect={root_rect:?})"
        );
        let corner_inside = sample_luma(&capture.image, ix, iy);
        let fill_ref = sample_luma(&capture.image, fx, fy);
        assert!(
            (corner_inside - fill_ref).abs() < 0.06,
            "{context}: {corner_name} interior ({corner_inside:.4}) diverged from button fill ({fill_ref:.4})"
        );
    }
}

fn assert_region_has_contrast(capture: &Capture, rect: Rect, min_ratio: f32, context: &str) {
    let [w, h] = capture.image.size();
    let x0 = (rect.x.floor() as i32).clamp(0, w as i32 - 1) as u32;
    let y0 = (rect.y.floor() as i32).clamp(0, h as i32 - 1) as u32;
    let x1 = ((rect.x + rect.width).ceil() as i32).clamp(1, w as i32) as u32;
    let y1 = ((rect.y + rect.height).ceil() as i32).clamp(1, h as i32) as u32;
    assert!(x1 > x0 + 2 && y1 > y0 + 2, "{context}: empty rect {rect:?}");
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;
    for y in y0..y1 {
        for x in x0..x1 {
            let l = pixel_luminance(capture.image.pixel(x, y).unwrap());
            lo = lo.min(l);
            hi = hi.max(l);
        }
    }
    let ratio = contrast_ratio(hi, lo);
    assert!(
        ratio >= min_ratio,
        "{context}: contrast ratio {ratio:.2} < {min_ratio:.2} in {rect:?}"
    );
}

fn assert_inset_edge_stroke_visible(capture: &Capture, rect: Rect, min_delta: f32, context: &str) {
    let [w, h] = capture.image.size();
    let fill_luma = sample_luma(&capture.image, rect.x + rect.width * 0.5, rect.y + 6.0);
    let mid_y = (rect.y + rect.height * 0.5).round() as u32;
    let mid_x = (rect.x + rect.width * 0.5).round() as u32;
    // Check all 4 inset edges (left, right, top, bottom) within 0..4px inside `rect`.
    let left_delta = (0..4)
        .map(|dx| {
            let x = (rect.x.floor() as i32 + dx).clamp(0, w as i32 - 1) as u32;
            (pixel_luminance(capture.image.pixel(x, mid_y).unwrap()) - fill_luma).abs()
        })
        .fold(0.0_f32, f32::max);
    let right_delta = (1..=4)
        .map(|dx| {
            let x = ((rect.x + rect.width).ceil() as i32 - dx).clamp(0, w as i32 - 1) as u32;
            (pixel_luminance(capture.image.pixel(x, mid_y).unwrap()) - fill_luma).abs()
        })
        .fold(0.0_f32, f32::max);
    let top_delta = (0..4)
        .map(|dy| {
            let y = (rect.y.floor() as i32 + dy).clamp(0, h as i32 - 1) as u32;
            (pixel_luminance(capture.image.pixel(mid_x, y).unwrap()) - fill_luma).abs()
        })
        .fold(0.0_f32, f32::max);
    let bot_delta = (1..=4)
        .map(|dy| {
            let y = ((rect.y + rect.height).ceil() as i32 - dy).clamp(0, h as i32 - 1) as u32;
            (pixel_luminance(capture.image.pixel(mid_x, y).unwrap()) - fill_luma).abs()
        })
        .fold(0.0_f32, f32::max);
    assert!(
        left_delta >= min_delta
            && right_delta >= min_delta
            && top_delta >= min_delta
            && bot_delta >= min_delta,
        "{context}: inset state stroke clipped/missing (left={left_delta:.4}, right={right_delta:.4}, \
         top={top_delta:.4}, bottom={bot_delta:.4}, min={min_delta:.4}, fill={fill_luma:.4}, rect={rect:?})"
    );
}

fn crop_image(img: &RgbaImage, rect: Rect, pad: i32) -> RgbaImage {
    let [w, h] = img.size();
    let x0 = (rect.x.floor() as i32 - pad).clamp(0, w as i32) as u32;
    let y0 = (rect.y.floor() as i32 - pad).clamp(0, h as i32) as u32;
    let x1 = ((rect.x + rect.width).ceil() as i32 + pad).clamp(0, w as i32) as u32;
    let y1 = ((rect.y + rect.height).ceil() as i32 + pad).clamp(0, h as i32) as u32;
    let cw = x1.saturating_sub(x0).max(1);
    let ch = y1.saturating_sub(y0).max(1);
    let mut bytes = Vec::with_capacity((cw * ch * 4) as usize);
    for y in y0..y0 + ch {
        for x in x0..x0 + cw {
            bytes.extend_from_slice(&img.pixel(x, y).unwrap());
        }
    }
    RgbaImage::from_rgba8([cw, ch], bytes).unwrap()
}

fn upscale_nearest(img: &RgbaImage, factor: u32) -> RgbaImage {
    let [w, h] = img.size();
    let nw = w * factor;
    let nh = h * factor;
    let mut bytes = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh {
        let sy = y / factor;
        for x in 0..nw {
            let sx = x / factor;
            bytes.extend_from_slice(&img.pixel(sx, sy).unwrap());
        }
    }
    RgbaImage::from_rgba8([nw, nh], bytes).unwrap()
}

fn hstack_images(images: &[&RgbaImage], gap: u32, bg: [u8; 4]) -> RgbaImage {
    let h = images.iter().map(|i| i.size()[1]).max().unwrap_or(1);
    let total_w: u32 = images.iter().map(|i| i.size()[0]).sum::<u32>()
        + gap * (images.len().saturating_sub(1) as u32);
    let mut bytes = vec![0u8; (total_w * h * 4) as usize];
    for chunk in bytes.as_chunks_mut::<4>().0 {
        *chunk = bg;
    }
    let mut x_off = 0u32;
    for img in images {
        let [iw, ih] = img.size();
        for y in 0..ih {
            for x in 0..iw {
                let dst = ((y * total_w + (x_off + x)) * 4) as usize;
                bytes[dst..dst + 4].copy_from_slice(&img.pixel(x, y).unwrap());
            }
        }
        x_off += iw + gap;
    }
    RgbaImage::from_rgba8([total_w, h], bytes).unwrap()
}

fn vstack_images(images: &[&RgbaImage], gap: u32, bg: [u8; 4]) -> RgbaImage {
    let w = images.iter().map(|i| i.size()[0]).max().unwrap_or(1);
    let total_h: u32 = images.iter().map(|i| i.size()[1]).sum::<u32>()
        + gap * (images.len().saturating_sub(1) as u32);
    let mut bytes = vec![0u8; (w * total_h * 4) as usize];
    for chunk in bytes.as_chunks_mut::<4>().0 {
        *chunk = bg;
    }
    let mut y_off = 0u32;
    for img in images {
        let [iw, ih] = img.size();
        for y in 0..ih {
            for x in 0..iw {
                let dst = (((y_off + y) * w + x) * 4) as usize;
                bytes[dst..dst + 4].copy_from_slice(&img.pixel(x, y).unwrap());
            }
        }
        y_off += ih + gap;
    }
    RgbaImage::from_rgba8([w, total_h], bytes).unwrap()
}

fn button_group_source(theme: &str) -> String {
    format!(
        r#"@fret(1)
import {{ AppTokens, Button, ButtonGroup, HoldButton, {theme} }} from "@fret_ui/app"

export component Scene() {{
    col(
        w: 640dp,
        h: 400dp,
        pad: 24dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme}) {{
        text("ButtonGroup attached outer corners ({theme})", font_weight: 600, selectable: false)
        row(w: 100%, gap: 28dp, align_y: .start) {{
            col(w: .fit, gap: 14dp) {{
                ButtonGroup(key: "bg_h_outline", label: "Horizontal outline") {{
                    Button(key: "h_back", label: "Back", variant: .Outline)
                    Button(key: "h_edit", label: "Edit", variant: .Outline)
                    Button(key: "h_share", label: "Share", variant: .Outline)
                }}
                ButtonGroup(key: "bg_h_mixed", label: "Horizontal mixed") {{
                    Button(key: "h_save", label: "Save", variant: .Solid)
                    Button(label: "Draft", variant: .Outline)
                    HoldButton(key: "h_hold", label: "Hold", variant: .Outline, hold_duration: 400ms)
                }}
                ButtonGroup(key: "bg_h_disabled", label: "Horizontal disabled", disabled: true) {{
                    Button(label: "Cut", variant: .Outline, disabled: true)
                    Button(label: "Copy", variant: .Outline, disabled: true)
                    Button(label: "Paste", variant: .Outline, disabled: true)
                }}
                ButtonGroup(key: "bg_h_detached", label: "Detached", attached: false) {{
                    Button(label: "Undo", variant: .Outline)
                    Button(label: "Redo", variant: .Outline)
                }}
            }}
            ButtonGroup(key: "bg_v_outline", label: "Vertical outline", orientation: .Vertical) {{
                Button(key: "v_top", label: "Top", variant: .Outline)
                Button(key: "v_mid", label: "Middle", variant: .Outline)
                Button(key: "v_bot", label: "Bottom", variant: .Outline)
            }}
        }}
    }}
}}
"#
    )
}

#[test]
fn p87_button_group_outer_corners_and_dividers_on_gpu() {
    const SIZE: [u32; 2] = [640, 400];
    let mut zoom_rows: Vec<RgbaImage> = Vec::new();

    for (slug, theme, direction, high_contrast) in [
        ("light", "light", Direction::Ltr, false),
        ("dark", "dark", Direction::Ltr, false),
        ("hc", "high_contrast", Direction::Ltr, true),
        ("rtl", "light", Direction::Rtl, false),
    ] {
        let source = button_group_source(theme);
        let ui = SceneBuilder::new(&source, SIZE)
            .direction(direction)
            .high_contrast(high_contrast)
            .mount();
        let capture = capture_checked(
            &ui,
            SIZE,
            &format!("p87-button-group-{slug}.png"),
            &format!("ButtonGroup {slug}"),
        );

        for group_key in [
            "bg_h_outline",
            "bg_h_mixed",
            "bg_h_disabled",
            "bg_v_outline",
        ] {
            let rect = required_bounds(&ui, keyed(&ui, group_key));
            assert_all_four_outer_corners(&capture, rect, &format!("{slug} {group_key}"));
        }

        // Verify vertical attached buttons stretch to identical width.
        let v_top = required_bounds(&ui, keyed(&ui, "v_top"));
        let v_mid = required_bounds(&ui, keyed(&ui, "v_mid"));
        let v_bot = required_bounds(&ui, keyed(&ui, "v_bot"));
        assert!(
            (v_top.width - v_mid.width).abs() <= 1.0 && (v_mid.width - v_bot.width).abs() <= 1.0,
            "{slug}: vertical attached buttons must stretch evenly: top={v_top:?}, mid={v_mid:?}, bot={v_bot:?}"
        );

        // Verify interior 1px divider seam logically in BOTH LTR and RTL!
        let h_back = required_bounds(&ui, keyed(&ui, "h_back"));
        let h_edit = required_bounds(&ui, keyed(&ui, "h_edit"));
        let h_share = required_bounds(&ui, keyed(&ui, "h_share"));
        let seam_x = if direction == Direction::Rtl {
            assert!(
                h_back.x > h_edit.x && h_edit.x > h_share.x,
                "RTL ButtonGroup must flow right-to-left: back={h_back:?}, edit={h_edit:?}, share={h_share:?}"
            );
            (h_edit.x + h_edit.width).round() as u32
        } else {
            assert!(
                h_back.x < h_edit.x && h_edit.x < h_share.x,
                "{slug}: LTR ButtonGroup must flow left-to-right"
            );
            h_edit.x.round() as u32
        };
        let mid_y = (h_edit.y + h_edit.height * 0.5).round() as u32;
        let interior_luma = sample_luma(
            &capture.image,
            h_back.x + h_back.width * 0.5,
            h_back.y + 6.0,
        );
        let seam_delta = (seam_x.saturating_sub(1)..=seam_x + 1)
            .map(|x| {
                (pixel_luminance(capture.image.pixel(x, mid_y).unwrap()) - interior_luma).abs()
            })
            .fold(0.0_f32, f32::max);
        assert!(
            seam_delta > 0.015,
            "{slug}: horizontal ButtonGroup inner divider seam missing at x={seam_x} (delta={seam_delta:.4})"
        );

        // Verify interior 1px divider seam between vertical buttons.
        let v_seam_y = v_mid.y.round() as u32;
        let v_mid_x = (v_mid.x + v_mid.width * 0.5).round() as u32;
        let v_fill_luma = sample_luma(&capture.image, v_mid.x + v_mid.width * 0.5, v_top.y + 6.0);
        let v_seam_delta = (v_seam_y.saturating_sub(1)..=v_seam_y + 1)
            .map(|y| {
                (pixel_luminance(capture.image.pixel(v_mid_x, y).unwrap()) - v_fill_luma).abs()
            })
            .fold(0.0_f32, f32::max);
        assert!(
            v_seam_delta > 0.015,
            "{slug}: vertical ButtonGroup inner divider seam missing at y={v_seam_y} (delta={v_seam_delta:.4})"
        );

        if slug != "rtl" {
            let h_crop = upscale_nearest(
                &crop_image(
                    &capture.image,
                    required_bounds(&ui, keyed(&ui, "bg_h_outline")),
                    6,
                ),
                4,
            );
            let m_crop = upscale_nearest(
                &crop_image(
                    &capture.image,
                    required_bounds(&ui, keyed(&ui, "bg_h_mixed")),
                    6,
                ),
                4,
            );
            let v_crop = upscale_nearest(
                &crop_image(
                    &capture.image,
                    required_bounds(&ui, keyed(&ui, "bg_v_outline")),
                    6,
                ),
                4,
            );
            zoom_rows.push(hstack_images(
                &[&h_crop, &m_crop, &v_crop],
                16,
                [128, 128, 128, 255],
            ));
        }
    }

    let row_refs: Vec<&RgbaImage> = zoom_rows.iter().collect();
    let zoom_sheet = vstack_images(&row_refs, 16, [128, 128, 128, 255]);
    save_p87_png(&zoom_sheet, "p87-button-group-corners-4x.png");
}

#[test]
fn p87_button_group_interactive_states_and_coarse_vertical_stretch_on_gpu() {
    const SIZE: [u32; 2] = [680, 420];
    let make_source = |theme: &str| {
        format!(
            r#"@fret(1)
import {{ AppTokens, Button, ButtonGroup, HoldButton, {theme} }} from "@fret_ui/app"

export component Scene() {{
    col(
        w: 680dp,
        h: 420dp,
        pad: 24dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme}) {{
        text("ButtonGroup interactive states ({theme})", font_weight: 600, selectable: false)
        row(w: 100%, gap: 28dp, align_y: .start) {{
            col(w: .fit, gap: 14dp) {{
                ButtonGroup(key: "bg_sel_inv", label: "Selected & invalid") {{
                    Button(key: "first_sel", label: "Selected", variant: .Outline, selected: true)
                    Button(key: "mid_inv", label: "Invalid", variant: .Outline, aria_invalid: true)
                    Button(key: "last_both", label: "Both", variant: .Outline, selected: true, aria_invalid: true)
                }}
                ButtonGroup(key: "bg_solid_focus", label: "Solid focus") {{
                    Button(key: "solid_first", label: "Primary", variant: .Solid)
                    Button(key: "solid_mid", label: "Secondary", variant: .Outline)
                    HoldButton(key: "hold_last", label: "Hold", variant: .Solid, hold_duration: 400ms)
                }}
                ButtonGroup(key: "bg_item_disabled", label: "Per-item disabled") {{
                    Button(key: "item_dis_first", label: "Locked", variant: .Outline, disabled: true)
                    Button(key: "item_en_mid", label: "Active", variant: .Outline)
                    Button(key: "item_en_last", label: "Run", variant: .Solid)
                }}
            }}
            ButtonGroup(key: "bg_v_minw", label: "Vertical min_w", orientation: .Vertical) {{
                Button(key: "vm_a", label: "A", variant: .Outline, min_w: 140dp)
                Button(key: "vm_b", label: "Wide action label", variant: .Outline, selected: true)
                Button(key: "vm_c", label: "C", variant: .Outline, aria_invalid: true)
            }}
        }}
    }}
}}
"#
        )
    };

    for (slug, theme, high_contrast) in [
        ("light", "light", false),
        ("dark", "dark", false),
        ("hc", "high_contrast", true),
    ] {
        let mut ui = SceneBuilder::new(&make_source(theme), SIZE)
            .high_contrast(high_contrast)
            .mount();
        // Tab onto `solid_first` so keyboard `.focus_visible` paints on a joined `.Solid` first child!
        let solid_first_btn = ui
            .find_all(&Finder::Label("Primary").and(Finder::Role(SemanticsRole::Button)))
            .into_iter()
            .next()
            .expect("Primary solid button must mount");
        assert!(ui.tree.set_focus_in(ui.root(), solid_first_btn));
        // Dispatch a Tab + Shift+Tab (or keyboard modality key) so focus_visible is active.
        ui.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Tab, Default::default()),
            repeat: false,
        });
        let solid_mid_btn = ui
            .find_all(&Finder::Label("Secondary").and(Finder::Role(SemanticsRole::Button)))
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(ui.tree.focused(), Some(solid_mid_btn));
        // Shift+Tab back onto `Primary` (.Solid first child) with keyboard focus-visible active!
        ui.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                KeyCode::Tab,
                fret_core::Modifiers {
                    shift: true,
                    ..Default::default()
                },
            ),
            repeat: false,
        });
        assert_eq!(ui.tree.focused(), Some(solid_first_btn));
        ui.pump(Duration::from_millis(16)).unwrap();

        let capture = capture_checked(
            &ui,
            SIZE,
            &format!("p87-button-group-states-{slug}.png"),
            &format!("ButtonGroup states {slug}"),
        );

        // 1. First-child `.Outline` `.selected` AND vertical `.invalid` strokes must be visible
        //    on ALL 4 edges (never clipped away by -1px margin).
        let first_sel_rect = required_bounds(&ui, keyed(&ui, "first_sel"));
        assert_inset_edge_stroke_visible(
            &capture,
            first_sel_rect,
            0.05,
            &format!("{slug} first-child Outline selected"),
        );
        let mid_inv_rect = required_bounds(&ui, keyed(&ui, "mid_inv"));
        assert_inset_edge_stroke_visible(
            &capture,
            mid_inv_rect,
            0.04,
            &format!("{slug} Outline invalid"),
        );
        let vm_c_rect = required_bounds(&ui, keyed(&ui, "vm_c"));
        assert_inset_edge_stroke_visible(
            &capture,
            vm_c_rect,
            0.04,
            &format!("{slug} vertical Outline invalid"),
        );

        // 2. Focused `.Solid` first child inside `ButtonGroup` must have a >= 3:1 focus stroke
        //    on all 4 inset edges — especially in High-Contrast where solid fill is white!
        let solid_rect = required_bounds(&ui, solid_first_btn);
        assert_inset_edge_stroke_visible(
            &capture,
            solid_rect,
            0.08,
            &format!("{slug} focused Solid first child"),
        );
        if high_contrast {
            let fill_luma = sample_luma(
                &capture.image,
                solid_rect.x + solid_rect.width * 0.5,
                solid_rect.y + 7.0,
            );
            let mid_y = (solid_rect.y + solid_rect.height * 0.5).round() as u32;
            let best_focus_contrast = (0..5)
                .map(|dx| {
                    let x = (solid_rect.x.floor() as i32 + dx).max(0) as u32;
                    contrast_ratio(
                        pixel_luminance(capture.image.pixel(x, mid_y).unwrap()),
                        fill_luma,
                    )
                })
                .fold(1.0_f32, f32::max);
            assert!(
                best_focus_contrast >= 3.0,
                "HC focused Solid joined button must preserve >= 3:1 contrast against solid fill, got {best_focus_contrast:.2}"
            );
            let saw_hc_focus_yellow = (-4..=0).any(|dx| {
                let x = (solid_rect.x.floor() as i32 + dx).max(0) as u32;
                let [r, g, b, _] = capture.image.pixel(x, mid_y).unwrap();
                r >= 200 && g >= 170 && b <= 130
            });
            assert!(
                saw_hc_focus_yellow,
                "HC focused Solid joined button must visibly paint the #FFDF5D focus ring outside its black keyline"
            );
        }

        // 3. Vertical attached buttons with explicit `min_w: 140dp` stretch to identical width >= 140dp!
        let vm_a = required_bounds(&ui, keyed(&ui, "vm_a"));
        let vm_b = required_bounds(&ui, keyed(&ui, "vm_b"));
        let vm_c = required_bounds(&ui, keyed(&ui, "vm_c"));
        assert!(
            vm_a.width >= 140.0
                && (vm_a.width - vm_b.width).abs() <= 1.0
                && (vm_b.width - vm_c.width).abs() <= 1.0,
            "{slug}: vertical attached min_w buttons must stretch evenly >= 140dp: a={vm_a:?}, b={vm_b:?}, c={vm_c:?}"
        );
    }

    // 4. Coarse pointer vertical attached ButtonGroup preserves >= 44dp touch floor AND stretches evenly!
    let coarse_ui = SceneBuilder::new(&make_source("light"), SIZE)
        .pointer_coarse()
        .mount();
    let ca = required_bounds(&coarse_ui, keyed(&coarse_ui, "vm_a"));
    let cb = required_bounds(&coarse_ui, keyed(&coarse_ui, "vm_b"));
    let cc = required_bounds(&coarse_ui, keyed(&coarse_ui, "vm_c"));
    assert!(
        ca.width >= 140.0
            && ca.height >= 44.0
            && (ca.width - cb.width).abs() <= 1.0
            && (cb.width - cc.width).abs() <= 1.0,
        "pointer_coarse vertical ButtonGroup must stretch evenly & preserve >= 44dp height: a={ca:?}, b={cb:?}, c={cc:?}"
    );
}

fn collapsed_nav_board_source(theme: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    Accordion,
    AppTokens,
    Carousel,
    Collapsible,
    Combobox,
    RadioGroup,
    SegmentedControl,
    Select,
    Tabs,
    ToggleGroup,
    {theme},
}} from "@fret_ui/app"

export component Scene() {{
    state tab_sel: RowKey? = 1u64
    state acc_exp: RowKey? = 1u64
    state col_open: Bool = true
    state tg_sel: RowKey? = 2u64
    state rg_sel: RowKey? = 2u64
    state seg_sel: RowKey? = 2u64
    state slide_page: Int = 0
    state sel_val: RowKey? = 1u64
    state combo_val: RowKey? = 1u64

    col(
        w: 960dp,
        h: 700dp,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme}) {{
        text("Collapsed @fret_ui/app controls & navigation ({theme})", font_weight: 600, selectable: false)
        grid(w: 100%, h: 1fr, cols: [1fr, 1fr], gap: 18dp) {{
            col(w: 100%, gap: 14dp) {{
                Tabs(
                    items: [
                        {{ id: 1u64, label: "Overview", content: "Collapsed Tabs over compound primitives." }},
                        {{ id: 2u64, label: "Metrics", content: "Metrics view.", closable: true }},
                        {{ id: 3u64, label: "Logs", content: "Logs view." }},
                    ],
                    selected <=> tab_sel,
                )
                Accordion::<RowKey>(
                    items: [
                        {{ id: 1u64, label: "Shipping", content: "Dispatched within 24 hours." }},
                        {{ id: 2u64, label: "Returns", content: "30-day return window." }},
                    ],
                    expanded <=> acc_exp,
                )
                Collapsible(label: "Build artifacts", open <=> col_open) {{
                    text("fret-ui-app-v0.1.0.fretpak", selectable: false)
                }}
            }}
            col(w: 100%, gap: 14dp) {{
                ToggleGroup::<RowKey?>(
                    items: [
                        {{ id: 1u64, label: "Left" }},
                        {{ id: 2u64, label: "Center" }},
                        {{ id: 3u64, label: "Right" }},
                    ],
                    selected <=> tg_sel,
                )
                SegmentedControl(
                    items: [
                        {{ id: 1u64, label: "Day" }},
                        {{ id: 2u64, label: "Week" }},
                        {{ id: 3u64, label: "Month" }},
                    ],
                    selected <=> seg_sel,
                )
                RadioGroup(
                    label: "Quality",
                    items: [
                        {{ id: 1u64, label: "Standard" }},
                        {{ id: 2u64, label: "High" }},
                        {{ id: 3u64, label: "Lossless" }},
                    ],
                    selected <=> rg_sel,
                )
                Carousel(
                    slides: [
                        {{ id: 1u64, label: "Slide One" }},
                        {{ id: 2u64, label: "Slide Two" }},
                        {{ id: 3u64, label: "Slide Three" }},
                    ],
                    page <=> slide_page,
                )
                row(w: 100%, gap: 12dp, align_y: .start) {{
                    Select::<RowKey>(
                        w: 1fr,
                        label: "Region",
                        options: [{{ id: 1u64, label: "US East" }}, {{ id: 2u64, label: "EU West" }}],
                        value <=> sel_val,
                    )
                    Combobox(
                        w: 1fr,
                        label: "Framework",
                        items: [{{ id: 1u64, label: "Fret" }}, {{ id: 2u64, label: "Bevy" }}],
                        value <=> combo_val,
                    )
                }}
            }}
        }}
    }}
}}
"#
    )
}

fn collapsed_popups_source(theme: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    Button,
    Menu,
    Popover,
    Select,
    {theme},
}} from "@fret_ui/app"

export component Scene() {{
    state pop_open: Bool = true
    state menu_open: Bool? = true
    state sel_open: Bool? = true
    state sel_val: RowKey? = 2u64

    col(
        w: 960dp,
        h: 400dp,
        pad: 24dp,
        gap: 20dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme}) {{
        text("Collapsed @fret_ui/app popups & pickers ({theme})", font_weight: 600, selectable: false)
        row(w: 100%, gap: 24dp, align_y: .start) {{
            col(w: 310dp) {{
                Popover(
                    open <=> pop_open,
                    trigger_label: "Share",
                    title: "Share link",
                    description: "Anyone with the link can view.",
                    show_arrow: true,
                ) {{
                    fill body {{
                        Button(label: "Copy link", variant: .Solid, size: .Sm)
                    }}
                }}
            }}
            col(w: 250dp) {{
                Menu(
                    open <=> menu_open,
                    trigger_label: "Actions",
                    title: "Workspace",
                    items: [
                        {{ id: 1u64, label: "Duplicate", shortcut: "Ctrl+D" }},
                        {{ id: 2u64, label: "Autosave", kind: .Checkbox, default_checked: true }},
                        {{ id: 3u64, label: "Archive", shortcut: "Ctrl+E" }},
                    ],
                )
            }}
            col(w: 220dp) {{
                Select::<RowKey>(
                    w: 210dp,
                    label: "Environment",
                    open <=> sel_open,
                    value <=> sel_val,
                    options: [
                        {{ id: 1u64, label: "Development" }},
                        {{ id: 2u64, label: "Staging" }},
                        {{ id: 3u64, label: "Production" }},
                    ],
                )
            }}
        }}
    }}
}}
"#
    )
}

fn collapsed_tooltips_source(theme: &str) -> String {
    format!(
        r#"@fret(1)
import {{
    AppTokens,
    HoverCard,
    Tooltip,
    {theme},
}} from "@fret_ui/app"

export component Scene() {{
    col(
        w: 560dp,
        h: 220dp,
        pad: 24dp,
        gap: 20dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme}) {{
        text("Collapsed Tooltip & HoverCard ({theme})", font_weight: 600, selectable: false)
        row(w: 100%, gap: 140dp, align_y: .start) {{
            Tooltip(
                key: "p87_tooltip",
                trigger_label: "Help",
                message: "Keyboard shortcut: ?",
                delay: 0ms,
                side: .Bottom,
            )
            HoverCard(
                key: "p87_hovercard",
                trigger_label: "@fret",
                title: "Fret UI",
                description: "Thin facades over compound primitives.",
                delay: 0ms,
                side: .Bottom,
            )
        }}
    }}
}}
"#
    )
}

fn collapsed_dialog_source(theme: &str) -> String {
    format!(
        r#"@fret(1)
import {{ AppTokens, Button, Dialog, {theme} }} from "@fret_ui/app"

export component Scene() {{
    state dlg_open: Bool = true
    col(
        w: 640dp,
        h: 400dp,
        pad: 24dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme}) {{
        Dialog(
            open <=> dlg_open,
            title: "Deploy release",
            description: "Review artifacts before promoting v0.1.0 to production.",
        ) {{
            fill body {{
                text("All 844 craft oracle checks and RTX 4090 pixel goldens passed.", selectable: false)
            }}
            fill footer {{
                Button(label: "Cancel", variant: .Outline)
                Button(label: "Deploy", variant: .Solid)
            }}
        }}
    }}
}}
"#
    )
}

fn collapsed_sheet_source(theme: &str) -> String {
    format!(
        r#"@fret(1)
import {{ AppTokens, Button, Sheet, {theme} }} from "@fret_ui/app"

export component Scene() {{
    state sheet_open: Bool = true
    col(
        w: 640dp,
        h: 400dp,
        pad: 24dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        text_style: $AppTokens.font.body,
    ) @theme(apply: {theme}) {{
        Sheet(
            open <=> sheet_open,
            side: .End,
            title: "Inspector",
            description: "Collapsed Sheet facade over EdgeSheetPanel.",
        ) {{
            text("Pinned header and close button stay above the scroll viewport.", selectable: false)
            Button(label: "Apply changes", variant: .Solid)
        }}
    }}
}}
"#
    )
}

#[test]
fn p87_collapsed_app_facades_on_gpu() {
    for (slug, theme, high_contrast) in [
        ("light", "light", false),
        ("dark", "dark", false),
        ("hc", "high_contrast", true),
    ] {
        // 1. Controls & navigation board.
        let nav_ui = SceneBuilder::new(&collapsed_nav_board_source(theme), [960, 700])
            .high_contrast(high_contrast)
            .mount();
        let _ = capture_checked(
            &nav_ui,
            [960, 700],
            &format!("p87-collapsed-nav-{slug}.png"),
            &format!("collapsed nav board {slug}"),
        );

        // 2. Popups & pickers board: verify Popover & Menu open panels are painted & legible.
        let popups_ui = SceneBuilder::new(&collapsed_popups_source(theme), [960, 400])
            .high_contrast(high_contrast)
            .mount();
        let open_contents: Vec<_> = package_fixtures::parts(&popups_ui, "content")
            .filter(|&n| popups_ui.tree.is_painted(n))
            .collect();
        assert!(
            open_contents.len() >= 2,
            "{slug}: expected Popover and Menu content layers painted, got {}",
            open_contents.len()
        );
        let popups_cap = capture_checked(
            &popups_ui,
            [960, 400],
            &format!("p87-collapsed-popups-{slug}.png"),
            &format!("collapsed popups board {slug}"),
        );
        for &panel in &open_contents {
            assert_region_has_contrast(
                &popups_cap,
                required_bounds(&popups_ui, panel),
                3.0,
                &format!("{slug} open popup panel"),
            );
        }

        // 2b. Tooltip & HoverCard: verify BOTH open live via hover and sample target regions!
        let mut tip_ui = SceneBuilder::new(&collapsed_tooltips_source(theme), [560, 220])
            .high_contrast(high_contrast)
            .mount();
        let help_btn = tip_ui
            .find_all(&Finder::Label("Help"))
            .into_iter()
            .next()
            .expect("Tooltip Help trigger must mount");
        tip_ui.hover(&Finder::Id(help_btn), true).unwrap();
        tip_ui.pump(Duration::from_millis(80)).unwrap();
        let tip_panel = package_fixtures::parts(&tip_ui, "content")
            .find(|&n| tip_ui.tree.is_painted(n))
            .expect("Tooltip content must be painted on hover");
        let tip_cap = capture_gpu(&tip_ui, [560, 220]).unwrap();
        assert_region_has_contrast(
            &tip_cap,
            required_bounds(&tip_ui, tip_panel),
            3.0,
            &format!("{slug} open Tooltip"),
        );

        let hover_btn = tip_ui
            .find_all(&Finder::Label("@fret"))
            .into_iter()
            .next()
            .expect("HoverCard @fret trigger must mount");
        tip_ui.hover(&Finder::Id(hover_btn), true).unwrap();
        tip_ui.pump(Duration::from_millis(80)).unwrap();
        let card_panel = package_fixtures::parts(&tip_ui, "content")
            .find(|&n| tip_ui.tree.is_painted(n))
            .expect("HoverCard content must be painted on hover");
        let card_cap = capture_checked(
            &tip_ui,
            [560, 220],
            &format!("p87-collapsed-tooltips-{slug}.png"),
            &format!("collapsed tooltips {slug}"),
        );
        assert_region_has_contrast(
            &card_cap,
            required_bounds(&tip_ui, card_panel),
            3.0,
            &format!("{slug} open HoverCard"),
        );

        // 3. Modal Dialog facade: assert painted content & legible contrast.
        let dlg_ui = SceneBuilder::new(&collapsed_dialog_source(theme), [640, 400])
            .high_contrast(high_contrast)
            .mount();
        let dlg_panel = package_fixtures::part(&dlg_ui, "content");
        assert!(dlg_ui.tree.is_painted(dlg_panel));
        assert_eq!(
            dlg_ui
                .find_all(&Finder::Label("Deploy").and(Finder::Role(SemanticsRole::Button)))
                .len(),
            1
        );
        let dlg_cap = capture_checked(
            &dlg_ui,
            [640, 400],
            &format!("p87-collapsed-dialog-{slug}.png"),
            &format!("collapsed dialog {slug}"),
        );
        assert_region_has_contrast(
            &dlg_cap,
            required_bounds(&dlg_ui, dlg_panel),
            3.0,
            &format!("{slug} open Dialog"),
        );

        // 4. Edge Sheet facade: assert painted content & legible contrast.
        let sheet_ui = SceneBuilder::new(&collapsed_sheet_source(theme), [640, 400])
            .high_contrast(high_contrast)
            .mount();
        let sheet_panel = package_fixtures::part(&sheet_ui, "content");
        assert!(sheet_ui.tree.is_painted(sheet_panel));
        let sheet_cap = capture_checked(
            &sheet_ui,
            [640, 400],
            &format!("p87-collapsed-sheet-{slug}.png"),
            &format!("collapsed sheet {slug}"),
        );
        assert_region_has_contrast(
            &sheet_cap,
            required_bounds(&sheet_ui, sheet_panel),
            3.0,
            &format!("{slug} open Sheet"),
        );
    }
}
