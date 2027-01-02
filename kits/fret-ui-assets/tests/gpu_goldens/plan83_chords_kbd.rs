use std::time::Duration;

use fret_core::{
    NodeId, ShortcutPlatform, UiValue,
    layout::Direction,
    semantics::{LiveRegion, SemanticsRole},
};
use fret_data::DataStore;
use fret_render::Rect;

use crate::{
    capture_gpu,
    craft_harness::{
        SceneBuilder, contrast_ratio, pixel_luminance, required_bounds, required_text,
        save_fixture_capture,
    },
};

const SIZE: [u32; 2] = [840, 480];

fn chord_specimen(app_theme: &str, studio_theme: &str, heading: &str) -> String {
    format!(
        r#"@fret(1)
import {{ AppTokens, Kbd, KbdSequence, TooltipContent, TooltipRoot, TooltipTrigger, active_chord_prefix, dark, high_contrast, light }} from "@fret_ui/app"
import {{ StatusBar }} from "@fret_ui/studio"
import {{ StudioTokens, studio_dark, studio_high_contrast, studio_light }} from "@fret_ui/studio/themes"

export component Scene() {{
    col(
        w: 840px,
        h: 480px,
        pad: 20dp,
        gap: 16dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
        font_size: $AppTokens.font.size_sm,
    ) @theme(apply: {app_theme}) {{
        text("{heading}", font_weight: 600, font_size: $AppTokens.font.size_lg, selectable: false)
        row(w: 100%, gap: 20dp, align_y: .center) {{
            col(gap: 6dp) {{
                text("Idle two-key (Control)", color: $AppTokens.text.secondary, selectable: false)
                KbdSequence(
                    key: "seq_idle",
                    strokes: ["Primary+K", "Primary+S"],
                    platform: .Control,
                )
            }}
            col(gap: 6dp) {{
                text("Active via prop (Control)", color: $AppTokens.text.secondary, selectable: false)
                KbdSequence(
                    key: "seq_active_prop",
                    strokes: ["Primary+K", "Primary+S"],
                    active_prefix: "Primary+K",
                    platform: .Control,
                )
            }}
            col(gap: 6dp) {{
                text("Active via context (macOS)", color: $AppTokens.text.secondary, selectable: false)
                row(gap: 8dp, align_y: .center) {{
                    provide active_chord_prefix: "Primary+K"
                    KbdSequence(
                        key: "seq_active_ctx",
                        strokes: ["Primary+K", "Primary+C"],
                        platform: .MacOs,
                    )
                }}
            }}
            col(gap: 6dp) {{
                text("Repeated stroke (1st only)", color: $AppTokens.text.secondary, selectable: false)
                KbdSequence(
                    key: "seq_repeat",
                    strokes: ["Primary+K", "Primary+K"],
                    active_prefix: "Primary+K",
                    platform: .Control,
                )
            }}
        }}
        row(w: 100%, gap: 20dp, align_y: .center) {{
            row(gap: 10dp, align_y: .center) {{
                text("Standalone:", color: $AppTokens.text.secondary, selectable: false)
                Kbd(key: "kbd_idle", chord: "Primary+K", platform: .Control)
                Kbd(key: "kbd_active", chord: "Primary+K", active: true, platform: .Control)
            }}
            row(gap: 10dp, align_y: .center) {{
                TooltipRoot(open: true, side: .Right, align: .Center, placement_gap: 10dp) {{
                    TooltipTrigger(attached: true) {{
                        text("Inverted surface:", color: $AppTokens.text.secondary, selectable: false)
                    }}
                    TooltipContent(key: "inv_tip", message: "Save chord", show_arrow: false) {{
                        KbdSequence(
                            key: "seq_inverted",
                            strokes: ["Primary+K", "Primary+S"],
                            active_prefix: "Primary+K",
                            platform: .Control,
                        )
                    }}
                }}
            }}
        }}
        col(w: 100%, gap: 10dp) @theme(apply: {studio_theme}) {{
            text("Studio StatusBar chord states", color: $StudioTokens.text.secondary, selectable: false)
            StatusBar(
                key: "sb_idle",
                label: "Ready",
                metric: "0 B steady",
            )
            StatusBar(
                key: "sb_pending",
                label: "Scene Viewport",
                pending_chord: "Primary+K",
                chord_feedback: "Waiting for second key...",
            )
            StatusBar(
                key: "sb_unbound",
                label: "Scene Viewport",
                chord_feedback: "(Ctrl+K, Ctrl+X) is not a command",
            )
        }}
    }}
}}
"#
    )
}

fn sample_pill_fill_lum(image: &fret_test::golden::RgbaImage, rect: Rect) -> f32 {
    let x = (rect.x + rect.width * 0.5).round() as u32;
    let y = (rect.y + 2.0).round() as u32;
    pixel_luminance(image.pixel(x, y).unwrap())
}

fn sample_pill_ink_contrast(
    image: &fret_test::golden::RgbaImage,
    rect: Rect,
    fill_lum: f32,
) -> f32 {
    let mut best = 0.0_f32;
    let x0 = (rect.x + 3.0).floor() as u32;
    let x1 = (rect.x + rect.width - 3.0).ceil() as u32;
    let y0 = (rect.y + 2.0).floor() as u32;
    let y1 = (rect.y + rect.height - 2.0).ceil() as u32;
    for y in y0..y1 {
        for x in x0..x1 {
            if let Some(px) = image.pixel(x, y) {
                best = best.max(contrast_ratio(pixel_luminance(px), fill_lum));
            }
        }
    }
    best
}

fn find_descendant(
    ui: &fret_test::FretTester,
    root: NodeId,
    pred: &impl Fn(NodeId) -> bool,
) -> Option<NodeId> {
    for &child in ui.tree.children(root) {
        if pred(child) {
            return Some(child);
        }
        if let Some(found) = find_descendant(ui, child, pred) {
            return Some(found);
        }
    }
    None
}

#[test]
fn plan83_chords_kbd_and_status_bar_themes_gpu() {
    for (slug, app_theme, studio_theme, heading) in [
        ("light", "light", "studio_light", "Plan 83 Chords — Light"),
        ("dark", "dark", "studio_dark", "Plan 83 Chords — Dark"),
        (
            "high-contrast",
            "high_contrast",
            "studio_high_contrast",
            "Plan 83 Chords — High Contrast",
        ),
    ] {
        let source = chord_specimen(app_theme, studio_theme, heading);
        let mut store = DataStore::new();
        store.set_system_locale(Some("en"), Direction::Ltr);
        let mut ui = SceneBuilder::new(&source, SIZE).store(store).mount();
        ui.tree.set_shortcut_platform(ShortcutPlatform::Control);
        ui.pump(Duration::ZERO).unwrap();

        // Verify unique keycaps and status bar feedback texts are mounted with non-zero bounds.
        for expected in [
            "⌘K",
            "⌘C",
            "Waiting for second key...",
            "(Ctrl+K, Ctrl+X) is not a command",
        ] {
            let node = required_text(&ui, expected);
            let rect = required_bounds(&ui, node);
            assert!(
                rect.width > 0.0 && rect.height > 0.0,
                "{slug}: zero bounds for {expected:?}: {rect:?}"
            );
        }
        for key in [
            "seq_idle",
            "seq_active_prop",
            "seq_active_ctx",
            "seq_repeat",
            "seq_inverted",
            "kbd_idle",
            "kbd_active",
            "sb_idle",
            "sb_pending",
            "sb_unbound",
        ] {
            let node = ui
                .tree
                .find_by_key(ui.root(), key)
                .unwrap_or_else(|| panic!("{slug}: missing keyed node {key:?}"));
            let rect = required_bounds(&ui, node);
            assert!(
                rect.width > 0.0 && rect.height > 0.0,
                "{slug}: zero bounds for {key:?}: {rect:?}"
            );
        }

        let capture = capture_gpu(&ui, SIZE).unwrap();
        save_fixture_capture(&capture.image, &format!("plan83-chords-kbd-{slug}.png"));
        assert!(
            capture.stats.draw_calls > 0 && capture.stats.glyph_instances > 0,
            "{slug}: expected GPU draw calls and glyphs"
        );

        let bg_lum = pixel_luminance(capture.image.pixel(6, 6).unwrap());
        let idle_kbd = ui.tree.find_by_key(ui.root(), "kbd_idle").unwrap();
        let idle_fill_lum = sample_pill_fill_lum(&capture.image, required_bounds(&ui, idle_kbd));

        // Direct pixel verification on prop, context, and repeated-stroke KbdSequences:
        // first keycap MUST be active (high contrast vs bg and vs second keycap),
        // second keycap MUST remain idle (matching standalone idle Kbd)!
        for seq_key in ["seq_active_prop", "seq_active_ctx", "seq_repeat"] {
            let seq = ui.tree.find_by_key(ui.root(), seq_key).unwrap();
            let children: Vec<_> = ui.tree.children(seq).to_vec();
            assert_eq!(children.len(), 2, "{slug}/{seq_key}: expected 2 keycaps");
            let first_rect = required_bounds(&ui, children[0]);
            let second_rect = required_bounds(&ui, children[1]);
            assert!(
                first_rect.x + first_rect.width < second_rect.x,
                "{slug}/{seq_key}: adjacent keycaps overlap: {first_rect:?} vs {second_rect:?}"
            );
            let first_fill = sample_pill_fill_lum(&capture.image, first_rect);
            let second_fill = sample_pill_fill_lum(&capture.image, second_rect);
            assert!(
                contrast_ratio(first_fill, bg_lum) >= 4.5,
                "{slug}/{seq_key}: first keycap vs page bg {:.2} < 4.5",
                contrast_ratio(first_fill, bg_lum)
            );
            assert!(
                contrast_ratio(first_fill, second_fill) >= 3.0,
                "{slug}/{seq_key}: first vs second keycap contrast {:.2} < 3.0 (first={first_fill:.3}, second={second_fill:.3})",
                contrast_ratio(first_fill, second_fill)
            );
            assert!(
                (second_fill - idle_fill_lum).abs() < 0.03,
                "{slug}/{seq_key}: second keycap should stay idle (second={second_fill:.3}, idle={idle_fill_lum:.3})"
            );
            let ink_ratio = sample_pill_ink_contrast(&capture.image, first_rect, first_fill);
            assert!(
                ink_ratio >= 4.5,
                "{slug}/{seq_key}: active first keycap ink contrast {ink_ratio:.2} < 4.5"
            );
        }

        // Verify inverted KbdSequence inside TooltipContent highlights ONLY the first keycap with >= 4.5:1 ink!
        let seq_inv = ui.tree.find_by_key(ui.root(), "seq_inverted").unwrap();
        let inv_children: Vec<_> = ui.tree.children(seq_inv).to_vec();
        assert_eq!(inv_children.len(), 2);
        let inv_first_rect = required_bounds(&ui, inv_children[0]);
        let inv_second_rect = required_bounds(&ui, inv_children[1]);
        let inv_first_fill = sample_pill_fill_lum(&capture.image, inv_first_rect);
        let inv_second_fill = sample_pill_fill_lum(&capture.image, inv_second_rect);
        assert!(
            contrast_ratio(inv_first_fill, inv_second_fill) >= 3.0,
            "{slug}/seq_inverted: inverted first vs second contrast {:.2} < 3.0 (first={inv_first_fill:.3}, second={inv_second_fill:.3})",
            contrast_ratio(inv_first_fill, inv_second_fill)
        );
        let inv_ink = sample_pill_ink_contrast(&capture.image, inv_first_rect, inv_first_fill);
        assert!(
            inv_ink >= 4.5,
            "{slug}/seq_inverted: inverted active keycap ink contrast {inv_ink:.2} < 4.5"
        );

        // Verify StatusBar chord_status live-region semantics AND embedded Kbd pill breathing room!
        for sb_key in ["sb_pending", "sb_unbound"] {
            let sb = ui.tree.find_by_key(ui.root(), sb_key).unwrap();
            let chord_status = find_descendant(&ui, sb, &|node| {
                ui.tree.authored_semantics(node).is_some_and(|sem| {
                    sem.role == SemanticsRole::Status
                        && sem.live == Some(LiveRegion::Polite)
                        && !ui.tree.children(node).is_empty()
                })
            })
            .unwrap_or_else(|| panic!("{slug}/{sb_key}: missing polite Status live region"));

            if sb_key == "sb_pending" {
                let sb_rect = required_bounds(&ui, sb);
                let pill_node = ui.tree.children(chord_status)[0];
                let pill_rect = required_bounds(&ui, pill_node);
                let top_gap = pill_rect.y - sb_rect.y;
                let bottom_gap = (sb_rect.y + sb_rect.height) - (pill_rect.y + pill_rect.height);
                assert!(
                    top_gap >= 2.0 && bottom_gap >= 2.0,
                    "{slug}/sb_pending: embedded Kbd pill must have >= 2dp vertical breathing room inside StatusBar (top_gap={top_gap:.2}, bottom_gap={bottom_gap:.2}, sb={sb_rect:?}, pill={pill_rect:?})"
                );
            }
        }
    }
}

#[test]
fn plan83_chords_kbd_live_dynamic_prefix_switch_gpu() {
    let source = r#"@fret(1)
import { AppTokens, KbdSequence, active_chord_prefix, dark } from "@fret_ui/app"

extern chord_prefix: String? = "chord.prefix"

export component Scene() {
    col(
        w: 320px,
        h: 120px,
        pad: 20dp,
        gap: 12dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
    ) @theme(apply: dark) {
        provide active_chord_prefix: chord_prefix
        KbdSequence(
            key: "seq_live",
            strokes: ["Primary+K", "Primary+S"],
            platform: .Control,
        )
    }
}
"#;
    let size = [320, 120];
    let mut store = DataStore::new();
    store.set_system_locale(Some("en"), Direction::Ltr);
    let prefix_path = store.path("chord.prefix");
    let _ = store.set(prefix_path, UiValue::Null);

    let mut ui = SceneBuilder::new(source, size).store(store).mount();
    ui.tree.set_shortcut_platform(ShortcutPlatform::Control);
    ui.pump(Duration::ZERO).unwrap();

    let seq = ui.tree.find_by_key(ui.root(), "seq_live").unwrap();
    let children: Vec<_> = ui.tree.children(seq).to_vec();
    assert_eq!(children.len(), 2);
    let first_rect = required_bounds(&ui, children[0]);
    let second_rect = required_bounds(&ui, children[1]);

    // Phase 1: Idle (prefix = Null) -> both keycaps share identical idle luminance.
    let idle_cap = capture_gpu(&ui, size).unwrap();
    let lum0_idle = sample_pill_fill_lum(&idle_cap.image, first_rect);
    let lum1_idle = sample_pill_fill_lum(&idle_cap.image, second_rect);
    assert!(
        (lum0_idle - lum1_idle).abs() < 0.02,
        "idle sequence keycaps should match: {lum0_idle:.3} vs {lum1_idle:.3}"
    );

    // Phase 2: Live switch to "Primary+K" -> first pill activates, second stays idle!
    assert!(ui.store.set(prefix_path, UiValue::Str("Primary+K".into())));
    ui.pump(Duration::ZERO).unwrap();
    let active_cap = capture_gpu(&ui, size).unwrap();
    let lum0_active = sample_pill_fill_lum(&active_cap.image, first_rect);
    let lum1_active = sample_pill_fill_lum(&active_cap.image, second_rect);
    assert!(
        contrast_ratio(lum0_active, lum1_active) >= 3.0,
        "dynamic active_chord_prefix must highlight first keycap: {lum0_active:.3} vs {lum1_active:.3}"
    );
    assert!((lum1_active - lum1_idle).abs() < 0.02);

    // Phase 3: Clear back to Null -> returns to idle!
    assert!(ui.store.set(prefix_path, UiValue::Null));
    ui.pump(Duration::ZERO).unwrap();
    let cleared_cap = capture_gpu(&ui, size).unwrap();
    let lum0_cleared = sample_pill_fill_lum(&cleared_cap.image, first_rect);
    let lum1_cleared = sample_pill_fill_lum(&cleared_cap.image, second_rect);
    assert!(
        (lum0_cleared - lum1_cleared).abs() < 0.02,
        "clearing active_chord_prefix must return first keycap to idle: {lum0_cleared:.3} vs {lum1_cleared:.3}"
    );
}
