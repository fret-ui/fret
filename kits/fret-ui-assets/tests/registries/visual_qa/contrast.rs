use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, Modifiers, NavDirection, PseudoState, SeatId,
    input::{PointerId, PointerPhase},
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::DataStore;
gpu_only! { use fret_render::Rect; }
use fret_render::{BackgroundClip, BorderWidths, Color, DrawCmd};
use fret_test::{Finder, FretTester};

use super::{
    ScaleContext, center, glyph_outline, key, mount, mount_with_declarations, part_in, quad,
    settle, text_glyphs, visual,
};
gpu_only! { use super::{content, pixels}; }
gpu_only! { use crate::fixtures::text; }
use crate::{
    craft_harness::{color_contrast, composite_over, luminance, only},
    fixtures::keyed,
    palette::{APP_THEMES, registry_palette},
};

fn assert_straight_edge_border_contrast(registry: &'static str, theme: &str) {
    const SURFACES: [&str; 3] = ["base", "raised", "elevated"];
    let (component, declarations, control) = if registry == "app" {
        (
            "Button",
            "",
            r#"Button(label: "Apply", variant: .Outline, w: 136px)"#,
        )
    } else {
        (
            "ScrubNumber",
            "state number: Number? = 12.0",
            r#"ScrubNumber(value <=> number, w: 136px)"#,
        )
    };
    let tokens = if registry == "app" {
        "AppTokens"
    } else {
        "StudioTokens"
    };
    let body = SURFACES
        .map(|surface| {
            format!(
                "frame &{surface}(key: \"{surface}\", bg: ${tokens}.surface.{surface}, pad: 10px, w: 220px) {{ {control} }}"
            )
        })
        .join("\n");
    let mut ui = mount_with_declarations(
        registry,
        theme,
        &[component],
        declarations,
        &body,
        DataStore::new(),
    );
    settle(&mut ui);
    let palette = registry_palette(registry, theme);
    let border = palette(if registry == "studio" {
        "$border.control"
    } else {
        "$border.outline"
    });
    let strong = palette("$border.strong");
    let focus = palette("$border.focus");
    let input = palette("$surface.input");
    let raised = palette("$surface.raised");
    let base = palette("$surface.base");
    let high_contrast = theme == "high-contrast";
    let app = registry == "app";
    let resting_minimum = if high_contrast { 3.0 } else { 1.12 };
    let hover_minimum = if high_contrast { 3.0 } else { 1.20 };
    assert!(
        color_contrast(composite_over(border, input), input) >= resting_minimum,
        "{registry}/{theme}: resting border over input"
    );
    for (name, ground) in [("input", input), ("raised", raised)] {
        for (state, ink) in [("strong", strong), ("focus", focus)] {
            assert!(
                color_contrast(composite_over(ink, ground), ground)
                    >= if state == "focus" { 3.0 } else { hover_minimum },
                "{registry}/{theme}: {state} border over {name}"
            );
        }
    }
    if app && theme == "light" {
        assert_eq!(base, raised);
    } else if matches!(theme, "light" | "pine_light") {
        assert_ne!(base, raised, "{registry}: canvas and raised surface");
    } else if theme == "dark" {
        if registry == "studio" {
            assert_eq!(
                input, raised,
                "{registry}: dark raised surface aliases the graphite input tier"
            );
        } else {
            assert!(
                luminance(input) > luminance(raised),
                "{registry}: dark inputs must stand above cards"
            );
        }
    }
    let control = |ui: &FretTester, surface| {
        let root = keyed(ui, surface);
        if app {
            only(
                ui,
                Finder::Role(SemanticsRole::Button).within(Finder::Id(root)),
            )
        } else {
            part_in(ui, root, "input")
        }
    };
    // ScrubNumber paints its surface behind the range fill. The transparent
    // editor above it owns the stroke, including its hover state.
    fn control_quad(
        ui: &FretTester,
        rect: fret_render::Rect,
        app: bool,
    ) -> (Color, BorderWidths, Option<&fret_render::QuadPaint>) {
        let mut layers = super::quads(ui, rect);
        let (fill, widths, paint) = layers.next().expect("missing control surface");
        if app {
            (fill, widths, paint)
        } else {
            assert_eq!(widths, BorderWidths::all(0.));
            let (overlay, widths, paint) = layers.next().expect("missing editor border");
            assert_eq!(overlay.a, 0.);
            (fill, widths, paint)
        }
    }
    gpu_only! { let image = pixels::capture(&ui); }
    for (surface, app_light_ground) in SURFACES.into_iter().zip([
        Color::WHITE,
        Color::WHITE,
        Color::from_srgb8(245, 245, 245, 255),
    ]) {
        let ground = palette(&format!("$surface.{surface}"));
        if (registry, theme) == ("app", "light") {
            assert_eq!(ground, app_light_ground, "{surface}");
        }
        let rect = visual(&ui, control(&ui, surface));
        let (fill, widths, paint) = control_quad(&ui, rect, app);
        assert_eq!(
            fill,
            if app {
                palette("$surface.outline")
            } else {
                input
            },
            "{registry}/{theme}/{surface} control fill"
        );
        assert_eq!(widths, BorderWidths::all(1.0));
        let paint = paint.unwrap();
        assert_eq!(
            paint.border_color, border,
            "{registry}/{theme}/{surface} resting border"
        );
        let decoration = paint
            .decoration
            .and_then(|id| ui.draw_list().decoration(id));
        let background_clip =
            decoration.map_or(BackgroundClip::BorderBox, |paint| paint.background_clip);
        if app {
            assert_eq!(
                background_clip,
                if matches!(theme, "light" | "pine_light") {
                    BackgroundClip::PaddingBox
                } else {
                    BackgroundClip::BorderBox
                }
            );
        }
        if !high_contrast {
            let under = if background_clip == BackgroundClip::PaddingBox {
                ground
            } else {
                fill
            };
            let ratio = color_contrast(composite_over(border, under), under);
            assert!(
                (resting_minimum..=2.2).contains(&ratio),
                "{registry}/{theme}/{surface}: {ratio}"
            );
        }
        if high_contrast {
            assert!(
                color_contrast(composite_over(border, ground), ground) >= resting_minimum,
                "{registry}/{theme}/{surface}"
            );
        }

        gpu_only! {
            let has_outer_shadow = decoration.is_some_and(|data| {
                data.shadows
                    .iter()
                    .any(|shadow| !shadow.inset() && shadow.color().a > 0.0)
            });
            let [x, y] = center(rect);
            let right = rect.x + rect.width;
            let bottom = rect.y + rect.height;
            for (edge_name, on_edge, off_edge) in [
                ("top", [x, rect.y + 0.5], [x, rect.y - 8.0]),
                ("bottom", [x, bottom - 0.5], [x, bottom + 8.0]),
                ("left", [rect.x + 0.5, y], [rect.x - 8.0, y]),
                ("right", [right - 0.5, y], [right + 8.0, y]),
            ] {
                if app && matches!(edge_name, "top" | "bottom") && !high_contrast {
                    continue;
                }
                let outside = pixels::at(&image, off_edge);
                pixels::assert_color(outside, pixels::srgb(ground));
                let edge = pixels::at(&image, on_edge);
                let under = if background_clip == BackgroundClip::PaddingBox {
                    pixels::linear(outside)
                } else {
                    composite_over(fill, pixels::linear(outside))
                };
                let expected_edge = pixels::srgb(composite_over(border, under));
                if has_outer_shadow && background_clip == BackgroundClip::PaddingBox {
                    assert_eq!(edge[3], expected_edge[3]);
                    assert!(
                        edge[..3]
                            .iter()
                            .zip(expected_edge)
                            .all(|(&a, b)| a <= b && b - a <= 10),
                        "{registry}/{theme}/{surface}/{edge_name}: {edge:?} vs {expected_edge:?}"
                    );
                } else {
                    pixels::assert_color(edge, expected_edge);
                }
                let reference = if high_contrast {
                    outside
                } else {
                    pixels::srgb(fill)
                };
                let ratio = pixels::contrast_ratio(edge, reference);
                assert!(
                    ratio >= resting_minimum,
                    "{registry}/{theme}/{surface}/{edge_name}: {ratio:.2}:1"
                );
                if !high_contrast {
                    assert!(
                        ratio <= 2.2,
                        "{registry}/{theme}/{surface}/{edge_name}: decorative border glare {ratio:.2}:1"
                    );
                }
            }
        }
    }
    let hover = control(&ui, "raised");
    let rect = visual(&ui, hover);
    let _ = ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, center(rect)));
    settle(&mut ui);
    let hover_quad = control_quad(&ui, rect, app);
    let (_, widths, paint) = hover_quad;
    assert_eq!(widths, BorderWidths::all(1.0));
    let paint = paint.unwrap();
    let hover_edge = if app && !high_contrast {
        border
    } else {
        strong
    };
    assert_eq!(paint.border_color, hover_edge, "{registry}/{theme} hover");
    gpu_only! {
        let (hover_fill, _, _) = hover_quad;
        let hovered = pixels::capture(&ui);
        let y = center(rect)[1];
        let edge = pixels::at(&hovered, [rect.x + 0.5, y]);
        let outside = pixels::at(&hovered, [rect.x - 8.0, y]);
        pixels::assert_color(outside, pixels::srgb(raised));
        let hover_decoration = paint
            .decoration
            .and_then(|id| ui.draw_list().decoration(id));
        let has_outer_shadow = hover_decoration.is_some_and(|data| {
            data.shadows
                .iter()
                .any(|shadow| !shadow.inset() && shadow.color().a > 0.0)
        });
        let background_clip =
            hover_decoration.map_or(BackgroundClip::BorderBox, |paint| paint.background_clip);
        let under = if background_clip == BackgroundClip::PaddingBox {
            pixels::linear(outside)
        } else {
            composite_over(hover_fill, pixels::linear(outside))
        };
        let expected_edge = pixels::srgb(composite_over(hover_edge, under));
        if has_outer_shadow && background_clip == BackgroundClip::PaddingBox {
            assert_eq!(edge[3], expected_edge[3]);
            assert!(
                edge[..3]
                    .iter()
                    .zip(expected_edge)
                    .all(|(&a, b)| a <= b && b - a <= 10),
                "{registry}/{theme} hover: {edge:?} vs {expected_edge:?}"
            );
        } else {
            pixels::assert_color(edge, expected_edge);
        }
        let ratio = pixels::contrast_ratio(edge, outside);
        assert!(ratio >= if app {resting_minimum} else {hover_minimum}, "{registry}/{theme} hover: {ratio:.2}:1");
    }
}

gpu_only! {
    #[test]
    fn visual_qa_straight_edge_border_contrast_across_themes() {
        for (registry, themes) in [
            ("app", APP_THEMES.as_slice()),
            ("studio", &["light", "dark", "high-contrast"][..]),
        ] {
            for &theme in themes {
                assert_straight_edge_border_contrast(registry, theme);
            }
        }
    }
}

cpu_only! {
    macro_rules! straight_edge_case {
        ($test:ident, $registry:literal, $theme:literal) => {
            #[test]
            fn $test() {
                assert_straight_edge_border_contrast($registry, $theme);
            }
        };
    }

    straight_edge_case!(app_light_straight_edge_border_contrast, "app", "light");
    straight_edge_case!(app_pine_light_straight_edge_border_contrast, "app", "pine_light");
    straight_edge_case!(app_dark_straight_edge_border_contrast, "app", "dark");
    straight_edge_case!(app_high_contrast_straight_edge_border_contrast, "app", "high-contrast");
    straight_edge_case!(studio_light_straight_edge_border_contrast, "studio", "light");
    straight_edge_case!(studio_dark_straight_edge_border_contrast, "studio", "dark");
    straight_edge_case!(studio_high_contrast_straight_edge_border_contrast, "studio", "high-contrast");
}

fn assert_disabled_button_contrast(theme: &str) {
    const VARIANTS: [&str; 5] = ["Solid", "Secondary", "Outline", "Ghost", "Destructive"];
    let body = format!(
        "flow(w: 100%, dir: .row, wrap: true, gap: 12dp) {{\n{}\n}}",
        VARIANTS
            .map(|variant| {
                format!(
                    r#"Button(label: "MMMM {variant}", variant: .{variant}, disabled: true, w: 172px)"#,
                )
            })
            .join("\n")
    );
    let mut ui = mount("app", theme, &["Button"], &body, DataStore::new());
    settle(&mut ui);
    assert!(
        !ui.draw_list()
            .commands()
            .iter()
            .any(|command| matches!(command, DrawCmd::PushLayer { .. }))
    );
    let surface = registry_palette("app", theme)("$surface.base");
    gpu_only! { let image = pixels::capture(&ui); }
    let mut outlines = ScaleContext::new();
    for variant in VARIANTS {
        let name = format!("MMMM {variant}");
        let button = only(
            &ui,
            Finder::Label(&name).and(Finder::Role(SemanticsRole::Button)),
        );
        assert!(
            ui.tree
                .semantic_flags(button)
                .contains(SemanticsFlags::DISABLED)
        );
        let rect = visual(&ui, button);
        let style = ui.tree.style(button).unwrap();
        let fill = composite_over(style.background, surface);
        let caption = part_in(&ui, button, "caption");
        let caption_bounds = visual(&ui, caption);
        let ink = ui.tree.style(caption).unwrap().text_color;
        if variant == "Ghost" {
            assert_eq!(style.background.a, 0.0);
            assert_eq!(
                style.border_color.a,
                if theme == "high-contrast" { 1.0 } else { 0.0 }
            );
        } else {
            assert_eq!(style.background.a, 1.0);
        }
        assert!(
            text_glyphs(&ui).any(|(color, glyph)| {
                color == ink
                    && rect.contains(glyph.x, glyph.y)
                    && caption_bounds
                        .intersection(glyph_outline(&ui, &mut outlines, glyph))
                        .is_some()
            }),
            "{theme}/{variant} disabled caption: {:?}, expected {ink:?}",
            ui.tree.style(caption).unwrap().text_color
        );
        let minimum = if theme == "high-contrast" { 7.0 } else { 3.0 };
        assert!(
            color_contrast(ink, fill) >= minimum,
            "{theme}/{variant} ink {ink:?}, fill {fill:?}, ratio {:.2}",
            color_contrast(ink, fill)
        );

        gpu_only! {
            let background = pixels::at(&image, [rect.x + 5.0, center(rect)[1]]);
            pixels::assert_color(background, pixels::srgb(fill));
            let ink = pixels::ink(&image, rect, background).expect("visible disabled caption");
            let ratio = pixels::region(&image, ink)
                .map(|pixel| pixels::contrast_ratio(pixel, background))
                .fold(0.0, f32::max);
            assert!(
                ratio >= minimum,
                "{theme}/{variant} caption contrast {ratio:.2}:1"
            );
        }
    }
}

gpu_only! {
    #[test]
    fn visual_qa_disabled_button_contrast() {
        for theme in APP_THEMES {
            assert_disabled_button_contrast(theme);
        }
    }
}

cpu_only! {
    #[test]
    fn app_light_disabled_button_contrast() {
        assert_disabled_button_contrast("light");
    }

    #[test]
    fn app_pine_light_disabled_button_contrast() {
        assert_disabled_button_contrast("pine_light");
    }

    #[test]
    fn app_dark_disabled_button_contrast() {
        assert_disabled_button_contrast("dark");
    }

    #[test]
    fn app_high_contrast_disabled_button_contrast() {
        assert_disabled_button_contrast("high-contrast");
    }
}

fn assert_ancestor_disabled_button_contrast(theme: &str) {
    const VARIANTS: [&str; 6] = [
        "Solid",
        "Secondary",
        "Outline",
        "Ghost",
        "Destructive",
        "DestructiveSolid",
    ];
    let buttons = VARIANTS
        .map(|variant| {
            format!(
                r#"
                Button(label: "Anc {variant}", variant: .{variant}, w: 172px)
                HoldButton(label: "Hold {variant}", variant: .{variant}, w: 172px)
                "#,
            )
        })
        .join("\n");
    let body = format!(
        r#"Fieldset(label: "Locked", disabled: true) {{
            col(gap: 6px) {{
                {buttons}
            }}
        }}"#
    );
    let mut ui = mount(
        "app",
        theme,
        &["Fieldset", "Button", "HoldButton"],
        &body,
        DataStore::new(),
    );
    settle(&mut ui);
    let surface = registry_palette("app", theme)("$surface.base");
    let minimum = if theme == "high-contrast" { 7.0 } else { 3.0 };
    for variant in VARIANTS {
        for prefix in ["Anc", "Hold"] {
            let name = format!("{prefix} {variant}");
            let button = only(
                &ui,
                Finder::Label(&name).and(Finder::Role(SemanticsRole::Button)),
            );
            assert!(
                ui.tree
                    .semantic_flags(button)
                    .contains(SemanticsFlags::DISABLED),
                "{theme}/{name} must be disabled via ancestor Fieldset"
            );
            let style = ui.tree.style(button).unwrap();
            let fill = composite_over(style.background, surface);
            let caption = part_in(&ui, button, "caption");
            let ink = ui.tree.node_foreground(caption);
            let ratio = color_contrast(ink, fill);
            assert!(
                ratio >= minimum,
                "{theme}/{name} ancestor-disabled ink {ink:?} over {fill:?}, ratio {ratio:.2}:1 < {minimum:.1}:1"
            );
            let style_ink = ui.tree.style(caption).unwrap().text_color;
            let style_ratio = color_contrast(style_ink, fill);
            assert!(
                style_ratio >= minimum,
                "{theme}/{name} ancestor-disabled style.text_color {style_ink:?} over {fill:?}, ratio {style_ratio:.2}:1 < {minimum:.1}:1"
            );
        }
    }
}

#[test]
fn visual_qa_ancestor_disabled_button_contrast_across_themes() {
    for theme in APP_THEMES {
        assert_ancestor_disabled_button_contrast(theme);
    }
}

#[test]
fn visual_qa_keyboard_and_gamepad_focus_rings() {
    let mut ui = mount(
        "app",
        "high-contrast",
        &["Button"],
        r#"
row(gap: 24px) {
    Button(label: "First", variant: .Outline)
    Button(label: "Second", variant: .Outline)
}
"#,
        DataStore::new(),
    );
    settle(&mut ui);
    let find = |ui: &FretTester, label| {
        only(
            ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
        )
    };
    let buttons = [find(&ui, "First"), find(&ui, "Second")];
    let focus_color = registry_palette("app", "high-contrast")("$border.focus");
    for (focus, ring) in [(0, None), (1, Some(1)), (0, Some(0))] {
        match ring {
            None => ui
                .click(
                    &Finder::Label("First").and(Finder::Role(SemanticsRole::Button)),
                    true,
                )
                .unwrap(),
            Some(1) => key(&mut ui, KeyCode::Tab, Modifiers::default()),
            Some(_) => assert!(
                ui.dispatch(InputEvent::Navigate {
                    direction: NavDirection::Left,
                    device: ActiveInputDevice::Gamepad,
                    seat: SeatId::PRIMARY,
                })
                .consumed
            ),
        }
        settle(&mut ui);
        assert_eq!(ui.tree.focused(), Some(buttons[focus]));
        gpu_only! { let image = pixels::capture(&ui); }
        for (index, button) in buttons.into_iter().enumerate() {
            let visible = ring == Some(index);
            assert_eq!(
                ui.tree
                    .pseudo_state(button)
                    .contains(PseudoState::FOCUS_VISIBLE),
                visible
            );
            let rect = visual(&ui, button);
            let decoration = quad(&ui, rect)
                .2
                .and_then(|paint| paint.decoration)
                .and_then(|id| ui.draw_list().decoration(id));
            assert_eq!(
                decoration.map_or(0.0, |decoration| decoration.ring_width),
                if visible { 2.0 } else { 0.0 }
            );
            if visible {
                let decoration = decoration.unwrap();
                assert_eq!(decoration.ring_offset, 1.0);
                assert_eq!(decoration.ring_color, focus_color);
            }
            gpu_only! {
                let y = center(rect)[1];
                let outside = pixels::at(&image, [rect.x - 5.0, y]);
                let band = Rect::new(rect.x - 3.0, y - 4.0, 2.0, 8.0);
                if visible {
                    let ring = pixels::at(&image, [rect.x - 2.0, y]);
                    pixels::assert_color(ring, pixels::srgb(focus_color));
                    assert!(pixels::contrast_ratio(ring, outside) >= 3.0);
                    assert!(pixels::ink(&image, band, outside).is_some());
                } else {
                    assert!(
                        image
                            .image
                            .ink_bounds(pixels::physical(band), outside, 0)
                            .is_none()
                    );
                }
            }
        }
    }
}

cpu_only! {
    use fret_core::{CommandDescriptor, CursorIcon};
    use fret_test::golden::{CpuGoldenRenderer, RgbaImage, contrast_ratio};
    use super::SCALE;
    use crate::cpu_preview;
    include!("contrast_cpu.rs");

    // Sample the stroke interior, excluding antialiased edge pixels.
    fn mark_contrast(image: &RgbaImage, bounds: fret_render::Rect, expected_bg: Color, context: &str) -> f32 {
        let x = (bounds.x * SCALE) as u32;
        let y = (bounds.y * SCALE) as u32;
        let bg = image.pixel(x - 2, y).unwrap();
        let [r, g, b, a] = bg;
        assert_eq!(Color::from_srgb8(r, g, b, a), expected_bg, "{context}");
        let mut ratio = 1.0_f32;
        for py in y..y + (bounds.height * SCALE) as u32 {
            for px in x..x + (bounds.width * SCALE) as u32 {
                ratio = ratio.max(contrast_ratio(image.pixel(px, py).unwrap(), bg));
            }
        }
        ratio
    }

    #[test]
    fn app_selection_checkmark_contrast() {
        check_selection_marks(APP_THEMES.map(|theme| (theme, theme.to_owned())), false);
    }

    #[test]
    fn app_dark_accent_marks() {
        check_selection_marks(BRANDS.map(|b| ("dark", format!("dark, accent_{b}"))), true);
    }

    #[test]
    fn app_light_accent_marks() {
        check_selection_marks(BRANDS.map(|b| ("light", format!("light, accent_{b}"))), true);
    }

    fn check_selection_marks<const N: usize>(schemes: [(&str, String); N], branded: bool) {
        use fret_core::PointerButton;
        let mut cpu = CpuGoldenRenderer::default();
        let capture_dir = if branded { None } else { std::env::var_os("FRET_CAPTURE_P44_APP_PNG_DIR") };
        let mut strips = Vec::new();
        for (theme, stack) in schemes {
            let palette = registry_palette("app", theme);
            let ink = palette("$accent.selection_mark");
            let minimum = if theme == "dark" || branded { 4.5 } else { 3.0 };
            assert!(color_contrast(ink, palette("$surface.base")) >= minimum, "{stack}");
            let selected = "$accent.selection_subtle";
            let choice = if theme == "high-contrast" { [selected, selected] } else { ["$surface.overlay", "$surface.elevated"] };
            for (component, role, backgrounds, body) in [
                ("Select", SemanticsRole::Option, choice, r#"Select(open <=> opened, value <=> chosen,
                    options: [{id: 1u64, label: "Select"}, {id: 2u64, label: "Other"}])"#),
                ("Combobox", SemanticsRole::Option, choice, r#"Combobox(open <=> opened, value <=> chosen,
                    items: [{id: 1u64, label: "Combobox"}, {id: 2u64, label: "Other"}])"#),
                ("Menu", SemanticsRole::MenuItem, choice, r#"Menu(open <=> opened, selected: 1u64,
                    items: [{id: 1u64, label: "Menu"}, {id: 2u64, label: "Other"}])"#),
                ("Menu", SemanticsRole::MenuItemCheckBox, ["$surface.overlay", "$surface.elevated"],
                    r#"Menu(open <=> opened, items: [
                        {id: 1u64, label: "Menu checkbox", checked: true}, {id: 2u64, label: "Other"}
                    ])"#),
                ("Menu", SemanticsRole::MenuItemRadio, ["$surface.overlay", "$surface.elevated"],
                    r#"Menu(open <=> opened, items: [
                        {id: 1u64, label: "Menu radio", kind: .Radio, group: "view", checked: true},
                        {id: 2u64, label: "Other"}
                    ])"#),
            ] {
                let mut store = DataStore::new();
                let open = store.path("opened");
                let chosen = store.path("chosen");
                assert!(store.set(open, true.into()));
                assert!(store.set(chosen, 1u64.into()));
                let mut ui = mount_with_declarations(
                    "app", &stack, &[component], "extern opened: Bool?\nextern chosen: RowKey?", body, store,
                );
                settle(&mut ui);
                let radio = role == SemanticsRole::MenuItemRadio;
                let row = if radio || role == SemanticsRole::MenuItemCheckBox {
                    only(&ui, Finder::Role(role))
                } else {
                    only(&ui, Finder::Role(role).and(Finder::Label(component)))
                };
                let indicator = if role == SemanticsRole::Option {
                    ui.tree.find_by_key(row, "choice_checkmark").unwrap()
                } else {
                    part_in(&ui, row, "indicator")
                };
                let mark = if radio { ui.tree.children(indicator)[0] } else { indicator };
                let other_role = if role == SemanticsRole::Option { role } else { SemanticsRole::MenuItem };
                let other = only(&ui, Finder::Label("Other").and(Finder::Role(other_role)));
                let hover = PointerPhase::Move([0.0; 2]);
                let channel = ui.tree.intern_state_attr_channel("contrast");
                for (state, target, phase, expected) in [
                    ("selected", other, hover, backgrounds[0]),
                    ("active", other, hover, backgrounds[0]),
                    ("hovered", row, hover, backgrounds[1]),
                    ("pressed", row, PointerPhase::Down(PointerButton::Primary), "$surface.pressed"),
                ] {
                    if state == "active" {
                        if !radio { continue; }
                        // The DSL reads .active from data-active and .pressed from ACTIVE.
                        ui.tree.set_state_attr(row, channel, "data-active", Some("true"));
                    } else {
                        if radio { ui.tree.clear_state_attr_channel(row, channel); }
                        let point = center(visual(&ui, target));
                        ui.dispatch(phase.at(PointerId::Mouse, point));
                    }
                    settle(&mut ui);
                    let context = format!("{stack}/{component}/{role:?}/{state}");
                    let bounds = visual(&ui, mark);
                    let image = cpu.capture(&ui).unwrap().into_image();
                    if radio {
                        let flags = ui.tree.pseudo_state(row);
                        assert!(flags.contains(PseudoState::CHECKED), "{context}");
                        assert_eq!(ui.tree.state_attr(row, "data-active") == Some("true"), state == "active", "{context}");
                        assert_eq!(flags.contains(PseudoState::HOVERED), target == row, "{context}");
                        assert_eq!(flags.contains(PseudoState::ACTIVE), state == "pressed", "{context}");
                        assert_eq!(ui.tree.style(mark).unwrap().background, ink, "{context}");
                    } else {
                        assert_eq!(ui.tree.node_foreground(mark), ink, "{context}");
                    }
                    let ratio = mark_contrast(&image, bounds, palette(expected), &context);
                    assert!(ratio >= minimum, "{context}: {ratio:.3}:1");
                    if stack == "dark, accent_blue" && component == "Select" && state == "hovered" {
                        crate::craft_harness::save_fixture_capture(&image, "dark-accent-blue-select.png");
                    }
                    if capture_dir.is_some() {
                        eprintln!("{context}: {ratio:.3}:1");
                        if theme != "dark" { continue; }
                        let rect = visual(&ui, row);
                        let stride = image.size()[0] as usize * 4;
                        let top = (rect.y * SCALE) as usize;
                        let bottom = ((rect.y + rect.height) * SCALE) as usize;
                        strips.extend_from_slice(&image.bytes()[top * stride..bottom * stride]);
                    }
                }
            }
        }
        if let Some(dir) = capture_dir {
            let width = super::SIZE[0] * SCALE as u32;
            let height = strips.len() as u32 / (4 * width);
            RgbaImage::from_rgba8([width, height], strips).unwrap()
                .save_png(&std::path::Path::new(&dir).join("dark-choice-checkmarks.png")).unwrap();
        }
    }

    #[test]
    fn app_selected_rating_star_contrast() {
        let mut cpu = CpuGoldenRenderer::default();
        for theme in APP_THEMES {
            let palette = registry_palette("app", theme);
            let mut ui = mount("app", theme, &["Rating"], "Rating(count: 1.0)", DataStore::new());
            settle(&mut ui);
            let item = part_in(&ui, ui.root(), "item");
            let point = center(visual(&ui, item));
            ui.dispatch(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, point));
            settle(&mut ui);
            assert!(ui.tree.pseudo_state(item).contains(PseudoState::CHECKED | PseudoState::SELECTED));
            let star = crate::craft_harness::required_text(&ui, "★");
            assert_eq!(ui.tree.node_foreground(star), palette("$text.primary"), "{theme}");
            let image = cpu.capture(&ui).unwrap().into_image();
            let bounds = visual(&ui, item);
            let ratio = mark_contrast(&image, bounds, palette("$surface.base"), theme);
            if let Some(dir) = std::env::var_os("FRET_CAPTURE_P44_APP_PNG_DIR") {
                eprintln!("{theme}/Rating/selected: {ratio:.3}:1");
                image.save_png(&std::path::Path::new(&dir).join(format!("{theme}-rating.png"))).unwrap();
            }
            let minimum = if theme == "high-contrast" { 7.0 } else { 4.5 };
            assert!(ratio >= minimum, "{theme}/Rating: {ratio:.3}:1");
        }
    }
}
gpu_only! { include!("contrast_gpu.rs"); }
