#[test]
fn app_static_tab_panel_has_a_visible_keyboard_focus_stroke() {
    for theme in APP_THEMES {
        let mut ui = mount(
            "app",
            theme,
            &["Tabs"],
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
        let rest = cpu.capture(&ui).unwrap().into_image();
        crate::craft_harness::key_down(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(tab), "{theme}");
        crate::craft_harness::key_down(&mut ui, KeyCode::Tab);
        assert_eq!(ui.tree.focused(), Some(panel), "{theme}");
        settle(&mut ui);
        let focused = cpu.capture(&ui).unwrap().into_image();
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
            &["CommandPalette"],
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
        assert!(ui.take_output().actions().is_empty());
    }
}

#[test]
fn app_segmented_control_preserves_rtl_keyboard_order_at_double_scale() {
    use crate::craft_harness::{
        SceneBuilder, capture_fixture, key_down, rects_overlap, required_bounds, required_text,
    };
    use fret_core::layout::Direction;
    use fret_render::Rect;

    let labels = [
        "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight",
    ];
    let items = labels
        .iter()
        .enumerate()
        .map(|(i, label)| format!(r#"{{id: {}u64, label: "{label}"}}"#, i + 1))
        .collect::<Vec<_>>()
        .join(", ");
    for theme in APP_THEMES {
        let theme = theme.replace('-', "_");
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, SegmentedControl, {theme} }} from "@fret_ui/app"
export component Scene() {{
    state selected: RowKey? = 8u64
    col(w: 180dp, h: 100vh, bg: $AppTokens.surface.base, text_style: $AppTokens.font.body)
        @theme(apply: {theme}) {{
        SegmentedControl(selected <=> selected, items: [{items}])
    }}
}}
"#
        );
        let mut ui = SceneBuilder::new(&source, [180, 304])
            .direction(Direction::Rtl)
            .font_scale(2.0)
            .mount();
        let inside = |inner: Rect, outer: Rect| {
            assert!(
                inner.x >= outer.x - 0.01
                    && inner.y >= outer.y - 0.01
                    && inner.x + inner.width <= outer.x + outer.width + 0.01
                    && inner.y + inner.height <= outer.y + outer.height + 0.01,
                "{theme}: {inner:?} outside {outer:?}"
            );
        };
        let group = only(&ui, Finder::Role(SemanticsRole::RadioGroup));
        let panel = required_bounds(&ui, group);
        inside(panel, Rect::new(0.0, 0.0, 180.0, 304.0));
        let segments = labels.map(|label| {
            let caption = required_text(&ui, label);
            let segment = ui.tree.parent(caption).unwrap();
            let rect = required_bounds(&ui, segment);
            inside(required_bounds(&ui, caption), rect);
            inside(rect, panel);
            (segment, rect)
        });
        for (i, &(segment, rect)) in segments.iter().enumerate() {
            for &(_, other) in &segments[..i] {
                assert!(
                    !rects_overlap(rect, other, 0.0),
                    "{theme}: {rect:?} vs {other:?}"
                );
            }
            ui.click(&Finder::Id(segment), true).unwrap();
            settle(&mut ui);
            assert!(ui.tree.pseudo_state(segment).contains(PseudoState::CHECKED));
        }
        key_down(&mut ui, KeyCode::Home);
        for (i, &(segment, rect)) in segments.iter().enumerate() {
            settle(&mut ui);
            assert_eq!(ui.tree.focused(), Some(segment), "{theme}/{}", labels[i]);
            assert!(ui.tree.pseudo_state(segment).contains(PseudoState::CHECKED));
            assert_eq!(required_bounds(&ui, segment), rect);
            let style = ui.tree.style(segment).unwrap();
            let minimum = if theme == "high_contrast" { 7.0 } else { 4.5 };
            assert!(color_contrast(style.text_color, style.background) >= minimum);
            if theme == "light" && i == 2 {
                capture_fixture(&mut ui, "app_narrow_rtl_2x.png");
            }
            key_down(&mut ui, KeyCode::Arrow(NavDirection::Left));
        }
    }
}

#[test]
fn app_solid_button_ink_and_keyboard_focus_across_palettes() {
    use crate::craft_harness::{SceneBuilder, capture_fixture, key_down};
    use fret_core::PointerButton;

    for theme in APP_THEMES {
        let palette = registry_palette("app", theme);
        let name = theme.replace('-', "_");
        let source = format!(
            r#"@fret(1)
import {{ AppTokens, Button, FramePanel, Input, ProgressBar, SegmentedControl, Slider, Switch, {name} }} from "@fret_ui/app"
export component Scene() {{
    state project: String = "Evergreen"
    state mode: RowKey? = 2u64
    state quality: Number = 72
    state sync: Bool = true
    col(w: 100vw, h: 100vh, pad: 24dp, gap: 16dp, bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary, text_style: $AppTokens.font.body) @theme(apply: {name}) {{
        text("Export settings", font_size: $AppTokens.font.size_2xl, font_weight: 600)
        FramePanel {{
            Input(label: "Project name", value <=> project)
            SegmentedControl(selected <=> mode, equal_width: true, items: [
                {{id: 1u64, label: "Draft"}}, {{id: 2u64, label: "Balanced"}}, {{id: 3u64, label: "Best"}},
            ])
            Slider(label: "Quality", value <=> quality, value_text: "72%")
            Switch(label: "Sync after export", checked <=> sync, block: true)
            ProgressBar(label: "Storage used", value: 38)
        }}
        row(w: 100%, align_x: .end, gap: 12dp) {{
            Button(label: "Cancel", variant: .Outline)
            Button(label: "Export", selected: true)
        }}
    }}
}}
"#
        );
        let mut ui = SceneBuilder::new(&source, [424, 464]).mount();
        let button = only(
            &ui,
            Finder::Label("Export").and(Finder::Role(SemanticsRole::Button)),
        );
        let caption = part_in(&ui, button, "caption");
        capture_fixture(&mut ui, &format!("app_{name}.png"));
        let point = center(visual(&ui, button));
        for (phase, fill) in [
            (None, None),
            (Some(PointerPhase::Move([0.0; 2])), Some("$accent.hover")),
            (
                Some(PointerPhase::Down(PointerButton::Primary)),
                Some("$accent.active"),
            ),
        ] {
            if let Some(phase) = phase {
                ui.dispatch(phase.at(PointerId::Mouse, point));
            }
            settle(&mut ui);
            let style = ui.tree.style(button).unwrap();
            let ink = ui.tree.node_foreground(caption);
            if let Some(expected_fill) = fill {
                assert_eq!(style.background, palette(expected_fill), "{theme}/{expected_fill}");
            } else {
                assert_ne!(style.background, palette("$accent.primary"), "{theme}/selected");
            }
            if theme == "high-contrast" {
                assert_eq!(style.border_color, palette("$accent.selection_on_solid"));
            }
            assert_eq!(ink, palette("$text.on_accent"), "{theme}");
            let minimum = if theme == "high-contrast" { 7.0 } else { 4.5 };
            assert!(color_contrast(ink, style.background) >= minimum, "{theme}");
        }
        ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
        ui.click(
            &Finder::Label("Cancel").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        key_down(&mut ui, KeyCode::Tab);
        settle(&mut ui);
        assert_eq!(ui.tree.focused(), Some(button), "{theme}");
        let style = ui.tree.style(button).unwrap();
        let ring = style.decoration.unwrap();
        if theme == "high-contrast" {
            assert_eq!(ring.ring_width, 2.0);
            assert_eq!(ring.ring_offset, 2.0);
            assert_eq!(ring.ring_color, palette("$border.focus"));
            assert!(color_contrast(ring.ring_color, palette("$surface.base")) >= 3.0);
        } else {
            assert!(ring.ring_width >= 2.0, "{theme}");
            assert!(ring.ring_color.a > 0.0, "{theme}");
        }
    }
}

// Compare the full horizontal profile. CPU antialiasing can round opposing
// samples one channel step apart even on a pixel-aligned straight edge.
fn symmetric_samples(a: [u8; 4], b: [u8; 4]) -> bool {
    a.into_iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1)
}

const BRANDS: [&str; 5] = ["blue", "zinc", "rose", "amber", "pine"];

#[test]
fn app_brand_slider_and_solid_button_contrast_on_both_schemes() {
    let mut cpu = CpuGoldenRenderer::default();
    for theme in ["light", "dark"] {
        for brand in BRANDS {
            let stack = format!("{theme}, accent_{brand}");
            let mut ui = mount(
                "app",
                &stack,
                &["Slider", "ProgressBar", "Button", "ButtonGroup"],
                r#"
                Slider(value: 50.0, w: 216dp)
                ProgressBar(key: "meter", value: 50.0, label: "", show_value: false, w: 216dp)
                Button(label: "Unavailable", disabled: true)
                row(gap: 12dp) {
                    Button(label: "Selected", selected: true)
                    ButtonGroup {
                        Button(label: "Cut")
                        Button(label: "Copy")
                        Button(label: "Paste")
                    }
                }
                ButtonGroup {
                    Button(label: "Back")
                    Button(label: "Joined", selected: true)
                    Button(label: "Next")
                }"#,
                DataStore::new(),
            );
            settle(&mut ui);
            let image = cpu.capture(&ui).unwrap().into_image();
            if brand == "blue" {
                crate::craft_harness::save_fixture_capture(
                    &image,
                    &format!("{theme}-accent-blue-slider-buttons.png"),
                );
            }
            let sample =
                |x: f32, y: f32| image.pixel((x * SCALE) as u32, (y * SCALE) as u32).unwrap();
            let track = visual(&ui, crate::craft_harness::keyed(&ui, "slider_track"));
            let y = track.y + track.height / 2.;
            let fill = sample(track.x + track.width * 0.25, y);
            let rail = sample(track.x + track.width * 0.75, y);
            let light = crate::craft_harness::pixel_luminance;
            assert!(
                contrast_ratio(fill, rail) >= 3.,
                "{stack} slider {fill:?}/{rail:?}"
            );
            assert_eq!(light(fill) > light(rail), theme == "dark", "{stack}");
            let meter = visual(&ui, crate::craft_harness::keyed(&ui, "meter"));
            let y = center(meter)[1];
            let progress = sample(meter.x + meter.width * 0.25, y);
            let unfilled = sample(meter.x + meter.width * 0.75, y);
            assert!(symmetric_samples(progress, fill), "{stack} progress fill");
            assert!(contrast_ratio(progress, unfilled) >= 3., "{stack} progress");
            assert_eq!(
                light(progress) > light(unfilled),
                theme == "dark",
                "{stack}"
            );
            for label in ["Copy", "Paste"] {
                let button = only(
                    &ui,
                    Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
                );
                let b = visual(&ui, button);
                let y = center(b)[1];
                let seam = sample(b.x + 0.25, y);
                let ground = sample(b.x + 2., y);
                assert!(
                    light(seam) > light(ground),
                    "{stack} missing {label} divider"
                );
                assert!(
                    symmetric_samples(sample(b.x + 1.25, y), ground),
                    "{stack} wide {label} divider"
                );
            }
            let thumb = visual(&ui, crate::craft_harness::keyed(&ui, "slider_thumb"));
            let [tx, ty] = center(thumb);
            assert!(contrast_ratio(sample(tx, ty), fill) >= 3., "{stack} thumb");
            let mut primary = None;
            let mut selected = None;
            for label in ["Back", "Next", "Unavailable", "Selected", "Joined"] {
                let button = only(
                    &ui,
                    Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
                );
                let b = visual(&ui, button);
                let fill = sample(b.x + 8., b.y + 6.);
                let [red, green, blue, alpha] = fill;
                let background = Color::from_srgb8(red, green, blue, alpha);
                let ink = ui.tree.node_foreground(part_in(&ui, button, "caption"));
                let minimum = if label == "Unavailable" { 3. } else { 4.5 };
                assert!(
                    color_contrast(ink, background) >= minimum,
                    "{stack} {label}: {ink:?} on {fill:?}"
                );
                let x = b.x + b.width / 2.;
                let page = sample(x, b.y - 3.);
                assert!(
                    contrast_ratio(fill, page) >= 3.,
                    "{stack} {label} fill {fill:?} on {page:?}"
                );
                if matches!(label, "Back" | "Next") {
                    assert_eq!(*primary.get_or_insert(fill), fill);
                } else if label != "Unavailable" {
                    assert_eq!(*selected.get_or_insert(fill), fill);
                    assert!(
                        contrast_ratio(primary.unwrap(), fill) >= 1.05,
                        "{stack} selected fill"
                    );
                    let y = b.y + b.height * 0.5;
                    let left = sample(b.x + 0.25, y);
                    let right = sample(b.x + b.width - 0.25, y);
                    assert!(
                        symmetric_samples(left, right),
                        "{stack} {label} asymmetric edges {left:?} {right:?}"
                    );
                    assert_ne!(left, [0, 0, 0, 255]);
                    for inset in [0.75, 1.25, 1.75, 2.25, 2.75, 3.25] {
                        let a = sample(b.x + inset, y);
                        let b = sample(b.x + b.width - inset, y);
                        assert!(
                            symmetric_samples(a, b),
                            "{stack} {label} inset {inset}: {a:?} {b:?}"
                        );
                    }
                } else {
                    let mut best = 1.0_f32;
                    for py in ((b.y + 6.) * SCALE) as u32..((b.y + b.height - 6.) * SCALE) as u32 {
                        for px in ((b.x + 6.) * SCALE) as u32..((b.x + b.width - 6.) * SCALE) as u32
                        {
                            best = best.max(contrast_ratio(image.pixel(px, py).unwrap(), fill));
                        }
                    }
                    assert!(best >= 3., "{stack} disabled pixels: {best}");
                }
            }
        }
    }
}
