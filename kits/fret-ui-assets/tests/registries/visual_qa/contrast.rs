use fret_core::{
    ActiveInputDevice, CommandDescriptor, CursorIcon, InputEvent, KeyCode, Modifiers, NavDirection,
    PseudoState, SeatId,
    input::{PointerId, PointerPhase},
    semantics::{SemanticsFlags, SemanticsRole},
};
use fret_data::DataStore;
#[cfg(feature = "registry-goldens")]
use fret_render::Rect;
use fret_render::{BackgroundClip, BorderWidths, Color, DrawCmd};
use fret_test::{Finder, FretTester, golden::CpuGoldenRenderer};

use super::{
    SCALE, ScaleContext, center, glyph_outline, key, mount, mount_with_declarations, part_in, quad,
    settle, text_glyphs, visual,
};
#[cfg(feature = "registry-goldens")]
use super::{content, pixels};
#[cfg(feature = "registry-goldens")]
use crate::fixtures::text;
use crate::{
    cpu_preview,
    craft_harness::{color_contrast, composite_over, luminance, only},
    fixtures::keyed,
    palette::registry_palette,
};

#[test]
fn visual_qa_straight_edge_border_contrast_across_themes() {
    const SURFACES: [&str; 3] = ["base", "raised", "elevated"];
    #[cfg(feature = "registry-goldens")]
    let mut gpu = pixels::renderer();
    for (registry, theme) in [
        ("app", "light"),
        ("app", "dark"),
        ("app", "high-contrast"),
        ("studio", "light"),
        ("studio", "dark"),
        ("studio", "high-contrast"),
    ] {
        let (declarations, control) = if registry == "app" {
            ("", r#"Button(label: "Apply", variant: .Outline, w: 136px)"#)
        } else {
            (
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
        let mut ui =
            mount_with_declarations(registry, theme, declarations, &body, DataStore::new());
        settle(&mut ui);
        let palette = registry_palette(registry, theme);
        let border = palette(if registry == "studio" {
            "$border.control"
        } else {
            "$border.default"
        });
        let strong = palette("$border.strong");
        let focus = palette("$border.focus");
        let input = palette("$surface.input");
        let raised = palette("$surface.raised");
        let base = palette("$surface.base");
        let high_contrast = theme == "high-contrast";
        let app = registry == "app";
        let check_surrounding_contrast = registry == "studio" || high_contrast;
        let resting_minimum = if check_surrounding_contrast {
            3.0
        } else {
            1.15
        };
        assert!(
            color_contrast(composite_over(border, input), input) >= resting_minimum,
            "{registry}/{theme}: resting border over input"
        );
        for (name, ground) in [("input", input), ("raised", raised)] {
            for (state, ink) in [("strong", strong), ("focus", focus)] {
                assert!(
                    color_contrast(composite_over(ink, ground), ground) >= 3.0,
                    "{registry}/{theme}: {state} border over {name}"
                );
            }
        }
        if theme == "light" {
            assert_ne!(base, raised, "{registry}: canvas and raised surface");
        } else if theme == "dark" {
            assert!(
                luminance(input) < luminance(raised),
                "{registry}: dark inputs must be recessed"
            );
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
        #[cfg(feature = "registry-goldens")]
        let image = pixels::capture(&mut gpu, &ui);
        for (surface, app_light_ground) in SURFACES.into_iter().zip([
            Color::from_srgb8(250, 250, 250, 255),
            Color::WHITE,
            Color::from_srgb8(245, 245, 245, 255),
        ]) {
            let ground = palette(&format!("$surface.{surface}"));
            let surrounding_minimum = match (registry, theme, surface) {
                ("studio", "light", "base") | ("studio", "dark", "elevated") => 2.7,
                _ => resting_minimum,
            };
            if (registry, theme) == ("app", "light") {
                assert_eq!(ground, app_light_ground, "{surface}");
            }
            let rect = visual(&ui, control(&ui, surface));
            let (fill, widths, paint) = quad(&ui, rect);
            assert_eq!(fill, input, "{registry}/{theme}/{surface} control fill");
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
                    if theme == "light" {
                        BackgroundClip::PaddingBox
                    } else {
                        BackgroundClip::BorderBox
                    }
                );
                if !high_contrast {
                    let ground = if theme == "light" { ground } else { input };
                    let edge = composite_over(border, ground);
                    assert!(
                        (1.15..=1.75).contains(&color_contrast(edge, ground)),
                        "{theme}/{surface}"
                    );
                    if theme == "dark" {
                        assert!(edge.r <= Color::from_srgb8(56, 56, 56, 255).r);
                    }
                }
            }
            if check_surrounding_contrast {
                assert!(
                    color_contrast(composite_over(border, ground), ground) >= surrounding_minimum,
                    "{registry}/{theme}/{surface}"
                );
            }

            #[cfg(feature = "registry-goldens")]
            {
                let has_outer_shadow = decoration.is_some_and(|data| {
                    data.shadows
                        .iter()
                        .any(|shadow| !shadow.inset && shadow.color.a > 0.0)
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
                                .all(|(&a, b)| a <= b && b - a <= 6),
                            "{registry}/{theme}/{surface}/{edge_name}: {edge:?} vs {expected_edge:?}"
                        );
                    } else {
                        pixels::assert_color(edge, expected_edge);
                    }
                    let reference = if check_surrounding_contrast {
                        outside
                    } else {
                        pixels::srgb(input)
                    };
                    let ratio = pixels::contrast_ratio(edge, reference);
                    assert!(
                        ratio >= surrounding_minimum,
                        "{registry}/{theme}/{surface}/{edge_name}: {ratio:.2}:1"
                    );
                    if app && !high_contrast {
                        assert!(
                            ratio <= 1.75,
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
        let hover_quad = quad(&ui, rect);
        let (_, widths, paint) = hover_quad;
        assert_eq!(widths, BorderWidths::all(1.0));
        let paint = paint.unwrap();
        assert_eq!(paint.border_color, strong, "{registry}/{theme} hover");
        #[cfg(feature = "registry-goldens")]
        {
            let (hover_fill, _, _) = hover_quad;
            let hovered = pixels::capture(&mut gpu, &ui);
            let y = center(rect)[1];
            let edge = pixels::at(&hovered, [rect.x + 0.5, y]);
            let outside = pixels::at(&hovered, [rect.x - 8.0, y]);
            pixels::assert_color(outside, pixels::srgb(raised));
            let background_clip = paint
                .decoration
                .and_then(|id| ui.draw_list().decoration(id))
                .map_or(BackgroundClip::BorderBox, |paint| paint.background_clip);
            let under = if background_clip == BackgroundClip::PaddingBox {
                pixels::linear(outside)
            } else {
                composite_over(hover_fill, pixels::linear(outside))
            };
            pixels::assert_color(edge, pixels::srgb(composite_over(strong, under)));
            let ratio = pixels::contrast_ratio(edge, outside);
            assert!(ratio >= 3.0, "{registry}/{theme} hover: {ratio:.2}:1");
        }
    }
}

#[test]
fn visual_qa_disabled_button_contrast() {
    const VARIANTS: [&str; 5] = ["Solid", "Secondary", "Outline", "Ghost", "Destructive"];
    let body = VARIANTS
        .map(|variant| {
            format!(
                r#"Button(label: "MMMM {variant}", variant: .{variant}, disabled: true, w: 172px)"#,
            )
        })
        .join("\n");
    #[cfg(feature = "registry-goldens")]
    let mut gpu = pixels::renderer();
    for theme in ["light", "dark", "high-contrast"] {
        let mut ui = mount("app", theme, &body, DataStore::new());
        settle(&mut ui);
        assert!(
            !ui.draw_list()
                .commands()
                .iter()
                .any(|command| matches!(command, DrawCmd::PushLayer { .. }))
        );
        let surface = registry_palette("app", theme)("$surface.base");
        #[cfg(feature = "registry-goldens")]
        let image = pixels::capture(&mut gpu, &ui);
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
                assert_eq!(style.border_color.a, 0.0);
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

            #[cfg(feature = "registry-goldens")]
            {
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
}

#[test]
fn visual_qa_keyboard_and_gamepad_focus_rings() {
    let mut ui = mount(
        "app",
        "high-contrast",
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
    #[cfg(feature = "registry-goldens")]
    let mut gpu = pixels::renderer();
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
        #[cfg(feature = "registry-goldens")]
        let image = pixels::capture(&mut gpu, &ui);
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
            #[cfg(feature = "registry-goldens")]
            {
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

#[test]
fn app_static_tab_panel_has_a_visible_keyboard_focus_stroke() {
    for theme in ["light", "dark", "high-contrast"] {
        let mut ui = mount(
            "app",
            theme,
            r#"
Tabs(
    items: [{ id: 1u64, label: "Summary", content: "Static tab content" }],
    selected: 1u64,
    w: 280px,
)
"#,
            DataStore::new(),
        );
        settle(&mut ui);
        let panel = only(&ui, Finder::Role(SemanticsRole::TabPanel));
        let tab = only(&ui, Finder::Role(SemanticsRole::Tab));
        let rect = visual(&ui, panel);
        let sample = [
            (SCALE * (rect.x + 1.0)) as u32,
            (SCALE * center(rect)[1]) as u32,
        ];
        let mut cpu = CpuGoldenRenderer::default();
        let rest = cpu.capture(&ui).unwrap().image;
        crate::craft_harness::key_down(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(tab), "{theme}");
        crate::craft_harness::key_down(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(panel), "{theme}");
        settle(&mut ui);
        let focused = cpu.capture(&ui).unwrap().image;
        assert_ne!(
            rest.pixel(sample[0], sample[1]),
            focused.pixel(sample[0], sample[1]),
            "{theme}"
        );
        cpu_preview::write(&ui, &format!("app-tabs-focus-{theme}"));
    }
}

#[test]
fn registered_disabled_commands_keep_disabled_ink_and_cursor_while_hovered() {
    for (registry, body) in [
        ("app", "CommandPalette(open <=> overlay_open)"),
        (
            "studio",
            r#"CommandPalette(open <=> overlay_open, query: "")"#,
        ),
    ] {
        let mut store = DataStore::new();
        let open = store.path("open");
        assert!(store.set(open, false.into()));
        let command = store.action_interner_mut().intern("test.unavailable");
        let mut ui = mount_with_declarations(
            registry,
            "light",
            r#"extern overlay_open: Bool = "open""#,
            body,
            store,
        );
        ui.tree.commands_mut().register(
            CommandDescriptor::new(command, "Unavailable command").with_enablement(|_, _, _| false),
        );
        assert!(ui.store.set(open, true.into()));
        settle(&mut ui);
        let finder = Finder::Role(SemanticsRole::Option).and(Finder::Label("Unavailable command"));
        let row = only(&ui, finder);
        let ink = registry_palette(registry, "light")("$text.disabled");
        assert!(
            ui.tree
                .semantic_flags(row)
                .contains(SemanticsFlags::DISABLED)
        );
        assert!(!ui.tree.pseudo_state(row).contains(PseudoState::DISABLED));
        assert_eq!(ui.tree.state_attr(row, "data-disabled"), Some("true"));
        let style = ui.tree.style(row).unwrap();
        assert_eq!(style.text_color, ink);
        assert_eq!(style.background.a, 0.0);
        if registry == "app" {
            let [label, shortcut] = ui.tree.children(row) else {
                panic!("expected a label and shortcut on the App result");
            };
            for child in [*label, *shortcut] {
                assert_eq!(ui.tree.state_attr(child, "data-disabled"), Some("true"));
                assert_eq!(ui.tree.style(child).unwrap().text_color, ink);
            }
        }

        let point = center(visual(&ui, row));
        ui.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));
        settle(&mut ui);
        assert_eq!(ui.tree.cursor_icon(PointerId::Mouse), CursorIcon::Default);
        assert_eq!(ui.tree.style(row).unwrap().background.a, 0.0);
        ui.dispatch(
            PointerPhase::Down(fret_core::PointerButton::Primary).at(PointerId::Mouse, point),
        );
        settle(&mut ui);
        assert_eq!(ui.tree.style(row).unwrap().background.a, 0.0);
        ui.dispatch(
            PointerPhase::Up(fret_core::PointerButton::Primary).at(PointerId::Mouse, point),
        );
        assert!(ui.take_output().actions.is_empty());
    }
}

#[cfg(feature = "registry-goldens")]
#[test]
fn gpu_app_empty_input_placeholder_glyphs_meet_contrast_targets() {
    let mut gpu = pixels::renderer();
    for (theme, minimum) in [("light", 4.5), ("dark", 4.5), ("high-contrast", 7.0)] {
        let mut store = DataStore::new();
        let value = store.path("empty_value");
        let placeholder = store.path("hint");
        assert!(store.set(value, text("")));
        assert!(store.set(placeholder, text("")));
        let mut ui = mount_with_declarations(
            "app",
            theme,
            "extern readonly empty_value: String\nextern readonly hint: String",
            r#"
Input(value: empty_value, placeholder: hint, w: 260px)
SearchInput(query: empty_value, placeholder: hint, w: 260px)
"#,
            store,
        );
        settle(&mut ui);
        let keys = ["input", "search_input"];
        let areas = keys.map(|key| content(&ui, keyed(&ui, key)));
        let blank = pixels::capture(&mut gpu, &ui);
        assert!(ui.store.set(placeholder, text("Search previews")));
        settle(&mut ui);
        let painted = pixels::capture(&mut gpu, &ui);
        for (key, area) in keys.into_iter().zip(areas) {
            assert_eq!(content(&ui, keyed(&ui, key)), area);
            let peak = pixels::region(&painted, area)
                .zip(pixels::region(&blank, area))
                .map(|(ink, background)| pixels::contrast_ratio(ink, background))
                .fold(1.0, f32::max);
            assert!(
                peak >= minimum,
                "{theme} {key}: placeholder contrast {peak:.2}:1"
            );
        }
    }
}
