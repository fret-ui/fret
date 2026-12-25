//! Permanent RTX 4090 GPU oracles for systemic UX craft ratchets:
//! - Ratchet A: Universal 3-state interactive feedback matrix (rest -> hover -> held pressed -> up)
//! - Ratchet C.1: Dark & Light segmented pill elevation polarity (`selected_pill_luma > tray_luma`)
//! - Ratchet C.2: Studio PropertyRow left override bar-to-text pixel clearance (`>= 4px`)
//! - Ratchet C.3: DataTable resize handle resting discoverability + hover/press contrast

use std::{path::PathBuf, time::Duration};

use fret_core::{
    NodeId, PointerButton, PointerId, PseudoState, input::PointerPhase, semantics::SemanticsRole,
};
use fret_render::Rect;
use fret_test::{Finder, FretTester, golden::RgbaImage};

use crate::{
    capture_gpu,
    craft_harness::{SceneBuilder, keyed, only, pixel_luminance, required_bounds, save_capture},
};

fn save_proof_png(image: &RgbaImage, name: &str) {
    let dir = std::env::var_os("FRET_UX_RATCHET_PNG_DIR")
        .or_else(|| std::env::var_os("FRET_CRAFT_CAPTURE_DIR"));
    if let Some(dir) = dir {
        let dir = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        save_capture(image, &dir.join(name));
    }
}

fn rect_center(rect: Rect) -> [f32; 2] {
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn diff_pixels_in_rect(
    a: &RgbaImage,
    b: &RgbaImage,
    rect: Rect,
    pad: i32,
    min_channel_delta: u8,
) -> usize {
    let [w, h] = a.size();
    let x0 = (rect.x.floor() as i32 - pad).clamp(0, w as i32) as u32;
    let y0 = (rect.y.floor() as i32 - pad).clamp(0, h as i32) as u32;
    let x1 = (rect.x.ceil() as i32 + rect.width.ceil() as i32 + pad).clamp(0, w as i32) as u32;
    let y1 = (rect.y.ceil() as i32 + rect.height.ceil() as i32 + pad).clamp(0, h as i32) as u32;
    let mut changed = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let pa = a.pixel(x, y).unwrap();
            let pb = b.pixel(x, y).unwrap();
            let max_delta = (0..4).map(|c| pa[c].abs_diff(pb[c])).max().unwrap_or(0);
            if max_delta >= min_channel_delta {
                changed += 1;
            }
        }
    }
    changed
}

fn pixel_contrast_ratio(a: [u8; 4], b: [u8; 4]) -> f32 {
    let la = pixel_luminance(a);
    let lb = pixel_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn crop_image(img: &RgbaImage, rect: Rect, pad: i32) -> RgbaImage {
    let [w, h] = img.size();
    let x0 = (rect.x.floor() as i32 - pad).clamp(0, w as i32) as u32;
    let y0 = (rect.y.floor() as i32 - pad).clamp(0, h as i32) as u32;
    let x1 = (rect.x.ceil() as i32 + rect.width.ceil() as i32 + pad).clamp(0, w as i32) as u32;
    let y1 = (rect.y.ceil() as i32 + rect.height.ceil() as i32 + pad).clamp(0, h as i32) as u32;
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

/// Samples the dominant interior surface luminance (25th/50th percentile or mode of non-edge pixels)
/// to isolate pill/tray fill luminance cleanly from text glyphs.
fn dominant_fill_luminance(img: &RgbaImage, rect: Rect) -> f32 {
    let [w, h] = img.size();
    // Sample a clean horizontal strip near the top & bottom interior of the pill (inside border, outside glyphs).
    let x0 = (rect.x.round() as u32 + 3).min(w - 1);
    let x1 = ((rect.x + rect.width).round() as u32)
        .saturating_sub(3)
        .min(w);
    let y_top = (rect.y.round() as u32 + 3).min(h - 1);
    let y_bot = ((rect.y + rect.height).round() as u32)
        .saturating_sub(4)
        .min(h - 1);
    let mut counts: std::collections::BTreeMap<[u8; 3], usize> = std::collections::BTreeMap::new();
    for y in [y_top, y_top + 1, y_bot.saturating_sub(1), y_bot] {
        for x in x0..x1 {
            let [r, g, b, _] = img.pixel(x, y).unwrap();
            *counts.entry([r, g, b]).or_insert(0) += 1;
        }
    }
    let (&[r, g, b], _) = counts
        .iter()
        .max_by_key(|&(_, count)| *count)
        .expect("pill interior sample must contain pixels");
    pixel_luminance([r, g, b, 255])
}

/// Strict 3-state GPU pixel feedback check: samples ONLY the exact control feedback region (pad=0),
/// and verifies ALL THREE state pairs (`rest != hover`, `hover != pressed`, `rest != pressed`)
/// exceed both the minimum changed-pixel area and minimum color channel delta.
fn assert_three_state_feedback(
    ui: &mut FretTester,
    size: [u32; 2],
    node: NodeId,
    feedback_node: NodeId,
    label: &str,
    min_changed_pixels: usize,
) -> (RgbaImage, RgbaImage, RgbaImage) {
    // Ensure pointer starts far away so rest frame is truly unhovered and settled.
    ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [2.0, 2.0]));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(200)).unwrap();
    let rest = capture_gpu(ui, size).unwrap().image;

    let hit_rect = required_bounds(ui, node);
    let sample_rect = required_bounds(ui, feedback_node);
    let pt = rect_center(hit_rect);

    // 1. Hover center -> HOVERED == true + real GPU pixel diff vs rest inside exact feedback rect.
    ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt));
    ui.pump(Duration::ZERO).unwrap();
    ui.pump(Duration::from_millis(160)).unwrap();
    assert!(
        ui.tree.pseudo_state(node).contains(PseudoState::HOVERED),
        "{label}: expected PseudoState::HOVERED on pointer hover"
    );
    let hover = capture_gpu(ui, size).unwrap().image;
    let hover_diff = diff_pixels_in_rect(&rest, &hover, sample_rect, 0, 6);
    assert!(
        hover_diff >= min_changed_pixels,
        "{label}: expected >= {min_changed_pixels} GPU changed pixels (delta>=6) from rest -> hover inside {sample_rect:?}, got {hover_diff}"
    );

    // 2. PointerDown (held!) -> ACTIVE == true AFTER controller routing & capture claim
    //    + distinct GPU pixel diff from BOTH hover and rest inside exact feedback rect.
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree.pseudo_state(node).contains(PseudoState::ACTIVE),
        "{label}: expected PseudoState::ACTIVE (.pressed) while held after controller capture claim"
    );
    let pressed = capture_gpu(ui, size).unwrap().image;
    let hover_to_pressed = diff_pixels_in_rect(&hover, &pressed, sample_rect, 0, 6);
    assert!(
        hover_to_pressed >= min_changed_pixels,
        "{label}: expected >= {min_changed_pixels} GPU changed pixels (delta>=6) from hover -> pressed inside {sample_rect:?}, got {hover_to_pressed}"
    );
    let rest_to_pressed = diff_pixels_in_rect(&rest, &pressed, sample_rect, 0, 6);
    assert!(
        rest_to_pressed >= min_changed_pixels,
        "{label}: expected >= {min_changed_pixels} GPU changed pixels (delta>=6) from rest -> pressed inside {sample_rect:?}, got {rest_to_pressed}"
    );

    // 3. PointerUp -> clears ACTIVE.
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        !ui.tree.pseudo_state(node).contains(PseudoState::ACTIVE),
        "{label}: expected PseudoState::ACTIVE to clear on PointerUp"
    );
    // Move away to leave clean state for next control in scene.
    ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [2.0, 2.0]));
    ui.pump(Duration::from_millis(200)).unwrap();

    (rest, hover, pressed)
}

#[test]
fn ux_ratchet_a_three_state_interactive_feedback_matrix() {
    const SIZE: [u32; 2] = [920, 680];
    let mut contact_rows = Vec::new();

    for theme in ["dark", "light"] {
        let source = r#"@fret(1)
import {
    Accordion,
    AppTokens,
    Button,
    Checkbox,
    IconButton,
    NumberField,
    RadioGroup,
    SegmentedControl,
    Select,
    Slider,
    Switch,
    Tabs,
    Toggle,
    PALETTE,
} from "@fret_ui/app"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    state samples: Number? = 8.0
    state toggle_on: Bool = false
    state auto_save: Bool = false
    state show_grid: Bool? = false
    state radio_val: RowKey? = 1u64
    state tab_val: RowKey? = 1u64
    state seg_val: RowKey? = 1u64
    state quality: RowKey? = 2u64
    state quality_open: Bool? = false
    state acc_val: RowKey? = null
    state level: Number = 50.0

    col(w: 920px, h: 680px, pad: 24dp, gap: 14dp, bg: $AppTokens.surface.base) @theme(apply: PALETTE) {
        row(w: 100%, gap: 16dp, align_y: .end) {
            NumberField(key: "nf", label: "Samples", value <=> samples, min: 0, max: 64, step: 1, w: 180dp)
            Button(label: "Apply", variant: .Outline)
            IconButton(a11y_label: "Settings", variant: .Outline, icon: $Icons.settings)
            Toggle(key: "pin_toggle", label: "Pin", checked <=> toggle_on)
        }
        row(w: 100%, gap: 20dp, align_y: .center) {
            Switch(label: "Auto-save", checked <=> auto_save)
            Checkbox(label: "Show grid", checked <=> show_grid)
            Slider(label: "Exposure", value <=> level, min: 0, max: 100, step: 1, w: 220dp)
        }
        row(w: 100%, gap: 20dp, align_y: .start) {
            RadioGroup(
                label: "Render",
                selected <=> radio_val,
                items: [{ id: 1u64, label: "Fast" }, { id: 2u64, label: "Accurate" }],
                w: 180dp,
            )
            Select(
                label: "Quality",
                value <=> quality,
                open <=> quality_open,
                options: [
                    { id: 1u64, label: "Draft" },
                    { id: 2u64, label: "Balanced" },
                    { id: 3u64, label: "High" },
                ],
                w: 200dp,
            )
        }
        Tabs(
            label: "Pages",
            selected <=> tab_val,
            items: [
                { id: 1u64, label: "Overview", content: "" },
                { id: 2u64, label: "History", content: "" },
            ],
        )
        SegmentedControl(
            label: "View",
            selected <=> seg_val,
            items: [
                { id: 1u64, label: "Grid" },
                { id: 2u64, label: "List" },
            ],
        )
        Accordion(
            expanded <=> acc_val,
            items: [{ id: 1u64, label: "Advanced", content: "Details" }],
        )
    }
}
"#
        .replace("PALETTE", theme);

        let mut ui = SceneBuilder::new(&source, SIZE)
            .reduced_motion(false)
            .mount();

        // 1. NumberField decrease & increase (capture 3-state proof contact sheet!)
        let nf_box = required_bounds(&ui, keyed(&ui, "number_frame"));
        let inc = keyed(&ui, "number_increase");
        let dec = keyed(&ui, "number_decrease");
        let (rest_inc, hover_inc, pressed_inc) = assert_three_state_feedback(
            &mut ui,
            SIZE,
            inc,
            inc,
            &format!("{theme} NumberField +"),
            32,
        );
        assert_three_state_feedback(
            &mut ui,
            SIZE,
            dec,
            dec,
            &format!("{theme} NumberField -"),
            32,
        );

        let strip = hstack_images(
            &[
                &upscale_nearest(&crop_image(&rest_inc, nf_box, 8), 2),
                &upscale_nearest(&crop_image(&hover_inc, nf_box, 8), 2),
                &upscale_nearest(&crop_image(&pressed_inc, nf_box, 8), 2),
            ],
            12,
            if theme == "dark" {
                [18, 18, 22, 255]
            } else {
                [235, 235, 240, 255]
            },
        );
        contact_rows.push(strip);

        // 2. Button, IconButton, Toggle, Checkbox, RadioGroup, Tabs, SegmentedControl, Slider thumb
        let apply = only(
            &ui,
            Finder::Label("Apply").and(Finder::Role(SemanticsRole::Button)),
        );
        assert_three_state_feedback(&mut ui, SIZE, apply, apply, &format!("{theme} Button"), 64);

        let icon_btn = only(
            &ui,
            Finder::Label("Settings").and(Finder::Role(SemanticsRole::Button)),
        );
        assert_three_state_feedback(
            &mut ui,
            SIZE,
            icon_btn,
            icon_btn,
            &format!("{theme} IconButton"),
            64,
        );

        let toggle = keyed(&ui, "pin_toggle");
        assert_three_state_feedback(
            &mut ui,
            SIZE,
            toggle,
            toggle,
            &format!("{theme} Toggle"),
            64,
        );

        let cb = only(
            &ui,
            Finder::Label("Show grid").and(Finder::Role(SemanticsRole::CheckBox)),
        );
        let cb_mark = ui.tree.find_by_key(cb, "checkbox_box").unwrap_or(cb);
        assert_three_state_feedback(&mut ui, SIZE, cb, cb_mark, &format!("{theme} Checkbox"), 24);

        let radio = only(
            &ui,
            Finder::Label("Accurate").and(Finder::Role(SemanticsRole::RadioButton)),
        );
        let radio_ind = ui
            .tree
            .find_by_key(radio, "radio_indicator")
            .unwrap_or(radio);
        assert_three_state_feedback(
            &mut ui,
            SIZE,
            radio,
            radio_ind,
            &format!("{theme} RadioGroup"),
            24,
        );

        let tab = only(
            &ui,
            Finder::Label("History").and(Finder::Role(SemanticsRole::Tab)),
        );
        assert_three_state_feedback(&mut ui, SIZE, tab, tab, &format!("{theme} Tabs"), 64);

        let seg = only(
            &ui,
            Finder::Label("List").and(Finder::Role(SemanticsRole::RadioButton)),
        );
        assert_three_state_feedback(
            &mut ui,
            SIZE,
            seg,
            seg,
            &format!("{theme} SegmentedControl"),
            64,
        );

        let thumb = keyed(&ui, "slider_thumb");
        assert_three_state_feedback(
            &mut ui,
            SIZE,
            thumb,
            thumb,
            &format!("{theme} Slider thumb"),
            16,
        );

        // Switch & Accordion now both carry full 3-state rest/hover/pressed GPU pixel feedback
        // (Plan 80 merged onto main + Accordion border_bottom hover & DisclosureTriggerSkin press).
        let sw = only(
            &ui,
            Finder::Label("Auto-save").and(Finder::Role(SemanticsRole::Switch)),
        );
        assert_three_state_feedback(&mut ui, SIZE, sw, sw, &format!("{theme} Switch"), 16);

        let acc = only(
            &ui,
            Finder::Label("Advanced").and(Finder::Role(SemanticsRole::Button)),
        );
        assert_three_state_feedback(&mut ui, SIZE, acc, acc, &format!("{theme} Accordion"), 16);

        // 3. Select trigger & open Select option
        let select_trigger = only(
            &ui,
            Finder::Label("Quality").and(Finder::Role(SemanticsRole::ComboBox)),
        );
        assert_three_state_feedback(
            &mut ui,
            SIZE,
            select_trigger,
            select_trigger,
            &format!("{theme} Select trigger"),
            64,
        );
        // The trigger click above opened the Select popup! Pump enter animation, then verify option 3-state!
        ui.pump(Duration::from_millis(200)).unwrap();
        let high = only(
            &ui,
            Finder::Label("High").and(Finder::Role(SemanticsRole::Option)),
        );
        assert_three_state_feedback(
            &mut ui,
            SIZE,
            high,
            high,
            &format!("{theme} Select option"),
            64,
        );
    }

    // 4. Studio IconButton & ScrubNumber (with steppers)
    const STUDIO_SIZE: [u32; 2] = [480, 180];
    let studio_source = r#"@fret(1)
import { IconButton, ScrubNumber } from "@fret_ui/studio"
import { StudioTokens, studio_dark } from "@fret_ui/studio/themes"
import { Icons } from "@fret_ui/icons"

export component Scene() {
    state exposure: Number? = 1.25
    row(w: 480px, h: 180px, pad: 24dp, gap: 16dp, align_y: .center, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        IconButton(label: "Inspect", icon: $Icons.settings)
        ScrubNumber(
            label: "EV",
            accessible_name: "Exposure",
            value <=> exposure,
            min: -4.0,
            max: 4.0,
            step: 0.25,
            show_steppers: true,
            w: 180dp,
        )
    }
}
"#;
    let mut studio = SceneBuilder::new(studio_source, STUDIO_SIZE)
        .reduced_motion(false)
        .mount();
    let studio_btn = only(
        &studio,
        Finder::Label("Inspect").and(Finder::Role(SemanticsRole::Button)),
    );
    assert_three_state_feedback(
        &mut studio,
        STUDIO_SIZE,
        studio_btn,
        studio_btn,
        "studio IconButton",
        48,
    );
    let scrub_inc = studio
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&n| studio.mounted().unwrap().part(n) == Some("increase"))
        .expect("missing studio ScrubNumber increase part");
    assert_three_state_feedback(
        &mut studio,
        STUDIO_SIZE,
        scrub_inc,
        scrub_inc,
        "studio ScrubNumber +",
        24,
    );
    let scrub_dec = studio
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&n| studio.mounted().unwrap().part(n) == Some("decrease"))
        .expect("missing studio ScrubNumber decrease part");
    assert_three_state_feedback(
        &mut studio,
        STUDIO_SIZE,
        scrub_dec,
        scrub_dec,
        "studio ScrubNumber -",
        24,
    );

    let sheet = vstack_images(&[&contact_rows[0], &contact_rows[1]], 16, [24, 24, 28, 255]);
    save_proof_png(&sheet, "number_field_3state.png");
}

#[test]
fn ux_ratchet_c_dark_and_light_segmented_elevation_polarity() {
    const SIZE: [u32; 2] = [560, 340];

    for (theme_label, import_line, theme_apply) in [
        ("light", "", "light"),
        ("dark", "", "dark"),
        (
            "studio_app_light",
            r#"import { studio_app_light } from "@fret_ui/studio/themes""#,
            "studio_app_light",
        ),
        (
            "studio_app_dark",
            r#"import { studio_app_dark } from "@fret_ui/studio/themes""#,
            "studio_app_dark",
        ),
    ] {
        let source = format!(
            r#"@fret(1)
import {{
    AppTokens,
    SegmentedControl,
    SegmentedControlItem,
    SegmentedControlRoot,
    Tabs,
    TabsContent,
    TabsList,
    TabsRoot,
    TabsTrigger,
    dark,
    light,
}} from "@fret_ui/app"
{import_line}

export component Scene() {{
    state tab_a: RowKey? = 1u64
    state tab_b: RowKey? = 1u64
    state seg_a: RowKey? = 1u64
    state seg_b: RowKey? = 1u64

    col(w: 560px, h: 340px, pad: 24dp, gap: 18dp, bg: $AppTokens.surface.base) @theme(apply: {theme_apply}) {{
        Tabs(
            key: "legacy_tabs",
            label: "Legacy Tabs",
            selected <=> tab_a,
            items: [
                {{ id: 1u64, label: "Workspace", content: "" }},
                {{ id: 2u64, label: "Collections", content: "" }},
                {{ id: 3u64, label: "Feedback", content: "" }},
            ],
        )
        TabsRoot(key: "compound_tabs", label: "Compound Tabs", selected <=> tab_b) {{
            TabsList(key: "compound_tabs_list", label: "Compound Tabs") {{
                TabsTrigger(value: 1u64, label: "Design")
                TabsTrigger(value: 2u64, label: "Code")
                TabsTrigger(value: 3u64, label: "Inspect")
            }}
            TabsContent(value: 1u64) {{}}
            TabsContent(value: 2u64) {{}}
            TabsContent(value: 3u64) {{}}
        }}
        SegmentedControl(
            key: "legacy_seg",
            label: "Legacy Segmented",
            selected <=> seg_a,
            items: [
                {{ id: 1u64, label: "Preview" }},
                {{ id: 2u64, label: "Split" }},
                {{ id: 3u64, label: "Diff" }},
            ],
        )
        SegmentedControlRoot(key: "compound_seg", label: "Compound Segmented", value <=> seg_b) {{
            SegmentedControlItem(value: 1u64, label: "Day")
            SegmentedControlItem(value: 2u64, label: "Week")
            SegmentedControlItem(value: 3u64, label: "Month")
        }}
    }}
}}
"#
        );

        let mut ui = SceneBuilder::new(&source, SIZE)
            .reduced_motion(false)
            .mount();
        ui.pump(Duration::from_millis(200)).unwrap();
        let img = capture_gpu(&ui, SIZE).unwrap().image;
        save_proof_png(&img, &format!("tabs_segmented_{theme_label}.png"));

        let cases = [
            ("Tabs", "Workspace", "Collections", SemanticsRole::Tab),
            ("TabsRoot", "Design", "Code", SemanticsRole::Tab),
            (
                "SegmentedControl",
                "Preview",
                "Split",
                SemanticsRole::RadioButton,
            ),
            (
                "SegmentedControlRoot",
                "Day",
                "Week",
                SemanticsRole::RadioButton,
            ),
        ];
        for (name, selected_label, unselected_label, role) in cases {
            let sel = only(&ui, Finder::Label(selected_label).and(Finder::Role(role)));
            let unsel = only(&ui, Finder::Label(unselected_label).and(Finder::Role(role)));
            let sel_luma = dominant_fill_luminance(&img, required_bounds(&ui, sel));
            let tray_luma = dominant_fill_luminance(&img, required_bounds(&ui, unsel));
            assert!(
                sel_luma > tray_luma + 0.008,
                "{theme_label} {name}: selected pill must be BRIGHTER than tray (selected_luma={sel_luma:.4} vs tray_luma={tray_luma:.4})"
            );
        }
    }
}

#[test]
fn ux_ratchet_c_studio_property_row_override_bar_text_clearance() {
    const SIZE: [u32; 2] = [440, 140];
    let source = r#"@fret(1)
import { PropertyGroup, PropertyRow, ScrubNumber } from "@fret_ui/studio"
import { StudioTokens, studio_dark } from "@fret_ui/studio/themes"

export component Scene() {
    state exposure: Number? = 1.25
    col(w: 440px, h: 140px, pad: 16dp, bg: $StudioTokens.surface.base) @theme(apply: studio_dark) {
        PropertyGroup(label: "CAMERA RIG") {
            PropertyRow(label: "Exposure", overridden: true, modified: true, can_reset: true) {
                fill control {
                    ScrubNumber(
                        label: "EV",
                        accessible_name: "Exposure",
                        value <=> exposure,
                        min: -4.0,
                        max: 4.0,
                        step: 0.25,
                    )
                }
            }
        }
    }
}
"#;
    let ui = SceneBuilder::new(source, SIZE).mount();
    let img = capture_gpu(&ui, SIZE).unwrap().image;

    let label_column = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .find(|&n| ui.mounted().unwrap().part(n) == Some("label_column"))
        .expect("missing PropertyRow label_column");
    let rect = required_bounds(&ui, label_column);
    let x0 = rect.x.round() as u32;
    let x1 = (rect.x + rect.width).round() as u32;
    let y0 = rect.y.round() as u32 + 2;
    let y1 = (rect.y + rect.height).round() as u32 - 2;

    // Sample clean panel background pixel right above/near end of label_column.
    let bg = img.pixel(x1.saturating_sub(4), y0 + 1).unwrap();
    let is_blue_bar = |[r, _g, b, _]: [u8; 4]| b > r.saturating_add(30) && b > 140;
    let is_glyph_ink = |p: [u8; 4]| {
        !is_blue_bar(p)
            && ((p[0].abs_diff(bg[0]) as u32)
                + (p[1].abs_diff(bg[1]) as u32)
                + (p[2].abs_diff(bg[2]) as u32))
                > 40
    };

    let mut bar_right_x: Option<u32> = None;
    let mut glyph_left_x: Option<u32> = None;
    for x in x0..x1 {
        let col_has_bar = (y0..y1).any(|y| is_blue_bar(img.pixel(x, y).unwrap()));
        let col_has_glyph = (y0..y1).any(|y| is_glyph_ink(img.pixel(x, y).unwrap()));
        if col_has_bar {
            bar_right_x = Some(x);
        } else if col_has_glyph && glyph_left_x.is_none() && bar_right_x.is_some() {
            glyph_left_x = Some(x);
        }
    }
    let bar_right = bar_right_x.expect("expected visible blue left override bar on Exposure row");
    let glyph_left = glyph_left_x.expect("expected visible Exposure label glyphs");
    let gap_px = glyph_left.saturating_sub(bar_right + 1);
    assert!(
        gap_px >= 4,
        "PropertyRow Exposure label must have >= 4px clean gap from blue override bar (bar_right={bar_right}, glyph_left={glyph_left}, gap={gap_px}px)"
    );

    let zoom = upscale_nearest(&crop_image(&img, rect, 6), 4);
    let combined = vstack_images(&[&img, &zoom], 12, [14, 14, 16, 255]);
    save_proof_png(&combined, "property_row_exposure_clearance.png");
}

#[test]
fn ux_ratchet_c_data_table_resize_handle_discoverability() {
    const SIZE: [u32; 2] = [440, 140];
    let mut rows = Vec::new();

    for (label, source) in [
        (
            "app_dark",
            r#"@fret(1)
import { AppTokens, DataTable, dark } from "@fret_ui/app"
export component Scene() {
    col(w: 440px, h: 140px, pad: 16dp, bg: $AppTokens.surface.base) @theme(apply: dark) {
        DataTable(
            show_header: false,
            columns: [{ id: 1u64, label: "Asset" }, { id: 2u64, label: "Status" }],
        )
    }
}
"#,
        ),
        (
            "app_light",
            r#"@fret(1)
import { AppTokens, DataTable, light } from "@fret_ui/app"
export component Scene() {
    col(w: 440px, h: 140px, pad: 16dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        DataTable(
            show_header: false,
            columns: [{ id: 1u64, label: "Asset" }, { id: 2u64, label: "Status" }],
        )
    }
}
"#,
        ),
        (
            "studio_dark",
            r#"@fret(1)
import { DataTable } from "@fret_ui/studio"
import { StudioTokens, studio_dark } from "@fret_ui/studio/themes"
export component Scene() {
    col(w: 440px, h: 140px, pad: 16dp, bg: $StudioTokens.surface.base) @theme(apply: studio_dark) {
        DataTable(
            columns: [{ id: 1u64, label: "Asset" }, { id: 2u64, label: "Status" }],
        )
    }
}
"#,
        ),
    ] {
        let mut ui = SceneBuilder::new(source, SIZE)
            .reduced_motion(false)
            .mount();
        let divider = keyed(&ui, "data_table_resize");
        let rect = required_bounds(&ui, divider);
        assert!(
            rect.width >= 10.0,
            "{label}: data_table_resize hit width must be >= 10dp, got {}",
            rect.width
        );

        // Capture rest, hover, and held pressed states and verify geometry, continuity, and contrast.
        let measure_bar = |img: &RgbaImage| -> (usize, usize, f32) {
            let x0 = rect.x.round() as u32;
            let x1 = (rect.x + rect.width).round() as u32;
            let y0 = rect.y.round() as u32 + 2;
            let y1 = (rect.y + rect.height).round() as u32 - 2;
            let bg = img.pixel(x0.saturating_add(1), (y0 + y1) / 2).unwrap();
            let mut max_run = 0usize;
            let mut current_run = 0usize;
            let mut max_row_width = 0usize;
            let mut max_contrast = 1.0_f32;
            for y in y0..y1 {
                let mut row_px = 0usize;
                for x in (x0 + 2)..x1.saturating_sub(2) {
                    let p = img.pixel(x, y).unwrap();
                    let delta = (0..3).map(|c| p[c].abs_diff(bg[c])).max().unwrap_or(0);
                    if delta >= 14 {
                        row_px += 1;
                        max_contrast = max_contrast.max(pixel_contrast_ratio(p, bg));
                    }
                }
                if row_px > 0 {
                    current_run += 1;
                    max_run = max_run.max(current_run);
                    max_row_width = max_row_width.max(row_px);
                } else {
                    current_run = 0;
                }
            }
            (max_run, max_row_width, max_contrast)
        };

        let rest = capture_gpu(&ui, SIZE).unwrap().image;
        let (rest_run, rest_w, rest_contrast) = measure_bar(&rest);
        assert!(
            rest_run >= 14 && (1..=2).contains(&rest_w) && rest_contrast >= 1.5,
            "{label}: resting resize divider must paint a continuous >=14px visible hairline (run={rest_run}px, width={rest_w}px, contrast={rest_contrast:.2}:1)"
        );

        let pt = rect_center(rect);
        ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt));
        ui.pump(Duration::from_millis(160)).unwrap();
        assert!(ui.tree.pseudo_state(divider).contains(PseudoState::HOVERED));
        let hover = capture_gpu(&ui, SIZE).unwrap().image;
        let (hover_run, hover_w, hover_contrast) = measure_bar(&hover);
        assert!(
            hover_run >= 14 && hover_w >= 2 && hover_contrast > rest_contrast + 0.15,
            "{label}: hover resize divider must widen and increase contrast vs rest (rest: {rest_w}px/{rest_contrast:.2}:1, hover: {hover_w}px/{hover_contrast:.2}:1, run={hover_run}px)"
        );
        assert!(
            diff_pixels_in_rect(&rest, &hover, rect, 0, 10) >= 14,
            "{label}: hover resize divider must visibly change >=14 pixels inside divider rect"
        );

        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
        ui.pump(Duration::ZERO).unwrap();
        assert!(ui.tree.pseudo_state(divider).contains(PseudoState::ACTIVE));
        let pressed = capture_gpu(&ui, SIZE).unwrap().image;
        let (pressed_run, pressed_w, pressed_contrast) = measure_bar(&pressed);
        assert!(
            pressed_run >= 14 && pressed_w >= 2 && pressed_contrast >= 2.0,
            "{label}: pressed resize divider must stay >=14px tall and high-contrast (run={pressed_run}px, width={pressed_w}px, contrast={pressed_contrast:.2}:1)"
        );
        assert!(
            diff_pixels_in_rect(&hover, &pressed, rect, 0, 12) >= 20
                && diff_pixels_in_rect(&rest, &pressed, rect, 0, 12) >= 20,
            "{label}: pressed resize divider must clearly differ from both hover and rest"
        );
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
        ui.pump(Duration::ZERO).unwrap();

        let crop_rect = Rect::new(rect.x - 42.0, rect.y, rect.width + 84.0, rect.height);
        let row = hstack_images(
            &[
                &upscale_nearest(&crop_image(&rest, crop_rect, 4), 2),
                &upscale_nearest(&crop_image(&hover, crop_rect, 4), 2),
                &upscale_nearest(&crop_image(&pressed, crop_rect, 4), 2),
            ],
            10,
            [20, 20, 24, 255],
        );
        rows.push(row);
    }

    let sheet = vstack_images(&[&rows[0], &rows[1], &rows[2]], 12, [14, 14, 16, 255]);
    save_proof_png(&sheet, "data_table_resize_states.png");
}
