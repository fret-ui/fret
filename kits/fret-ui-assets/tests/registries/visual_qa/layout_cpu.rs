#[test]
fn breadcrumb_chevron_ink_points_toward_the_next_segment() {
    for (registry, role) in [
        ("app", SemanticsRole::Navigation),
        ("studio", SemanticsRole::Navigation),
    ] {
        let mut ui = mount(
            registry,
            "light",
            &["Breadcrumb"],
            r#"Breadcrumb(items: [{ id: 1u64, label: "Assets" }, { id: 2u64, label: "Meshes" }])"#,
            DataStore::new(),
        );
        let mut cpu = CpuGoldenRenderer::default();
        for (direction, suffix, rtl) in [
            (Direction::Ltr, "ltr", false),
            (Direction::Rtl, "rtl", true),
        ] {
            ui.tree
                .set_root_language(direction, Some(if rtl { "ar" } else { "en" }.into()));
            settle(&mut ui);
            let nav = only(&ui, Finder::Role(role));
            let icon = ui
                .tree
                .node_ids()
                .find(|&node| {
                    matches!(ui.tree.kind(node), Some(NodeKind::Icon(_)))
                        && std::iter::successors(ui.tree.parent(node), |&parent| {
                            ui.tree.parent(parent)
                        })
                        .any(|parent| parent == nav)
                })
                .unwrap();
            let bounds = visual(&ui, icon);
            let clip = Rect::new(
                bounds.x * SCALE,
                bounds.y * SCALE,
                bounds.width * SCALE,
                bounds.height * SCALE,
            );
            let image = cpu.capture(&ui).unwrap().into_image();
            let ground = image.pixel(2, 2).unwrap();
            let ink = image
                .ink_bounds(clip, ground, 2)
                .expect("visible breadcrumb chevron");
            let middle = Rect::new(ink.x, center(ink)[1] - 1.0, ink.width, 2.0);
            let tip = image.ink_bounds(middle, ground, 2).expect("chevron tip");
            let dx = center(tip)[0] - center(ink)[0];
            assert!(
                if rtl { dx < -1.0 } else { dx > 1.0 },
                "{registry} {suffix}: {ink:?}, {tip:?}"
            );
            cpu_preview::write(&ui, &format!("{registry}-breadcrumb-{suffix}"));
        }
    }
}

#[test]
fn app_input_group_grows_to_fit_text_affixes_at_double_text_scale() {
    let mut ui = mount(
        "app",
        "light",
        &["InputGroup"],
        r#"
InputGroup(prefix_text: "Ågj", suffix_text: "Hg", w: 340px) {
    text_input &editor(key: "editor", value: "Name", w: 1fr, self_align_y: .stretch)
}
"#,
        DataStore::new(),
    );
    let mut viewport =
        fret_core::layout::ViewportMetrics::new(SIZE.map(|dimension| dimension as f32));
    viewport = viewport.with_root_font_size(viewport.root_font_size() * SCALE);
    ui.set_viewport(viewport);
    settle(&mut ui);
    let group = keyed(&ui, "input_group");
    let original_height = visual(&ui, group).height;
    viewport = viewport.with_root_font_size(viewport.root_font_size() * 2.0);
    ui.set_viewport(viewport);
    settle(&mut ui);
    let frame = visual(&ui, group);
    assert!(
        frame.height > original_height,
        "{frame:?} vs {original_height}"
    );
    let editor = visual(&ui, keyed(&ui, "editor"));
    assert_eq!(editor.height, content(&ui, group).height);
    let affix_color = registry_palette("app", "light")("$text.secondary");
    let glyphs: Vec<_> = text_glyphs_with_clip(&ui)
        .filter(|(color, _, _)| *color == affix_color)
        .collect();
    assert_glyph_text(
        &ui,
        &glyphs
            .iter()
            .map(|(_, glyph, _)| *glyph)
            .collect::<Vec<_>>(),
        "ÅgjHg",
    );
    let mut outlines = ScaleContext::new();
    for (_, glyph, clip) in glyphs {
        let ink = glyph_outline(&ui, &mut outlines, glyph);
        let clip = clip.expect("affix lies inside the input frame clip");
        assert!(contains_ink(clip, ink), "ink {ink:?}, clip {clip:?}");
    }
    cpu_preview::write(&ui, "app-input-group-text-scale-2");
}

#[test]
fn avatar_scrub_handle_and_log_detail_scale_without_clipping_at_double_text_scale() {
    // 1. @fret_ui/app Avatar scales with root rem so two-letter initials do not truncate at 2x text scale.
    let mut app_ui = mount(
        "app",
        "dark",
        &["Avatar"],
        r#"Avatar(label: "Ada Lovelace", initials: "AL")"#,
        DataStore::new(),
    );
    let mut viewport =
        fret_core::layout::ViewportMetrics::new(SIZE.map(|dimension| dimension as f32));
    let mut app_viewport = viewport;
    app_viewport = app_viewport.with_root_font_size(app_viewport.root_font_size() * SCALE);
    app_ui.set_viewport(app_viewport);
    settle(&mut app_ui);
    let avatar = only(
        &app_ui,
        Finder::Label("Ada Lovelace").and(Finder::Role(SemanticsRole::Image)),
    );
    assert_eq!(visual(&app_ui, avatar).width, 32.0 * SCALE);
    assert_eq!(visual(&app_ui, avatar).height, 32.0 * SCALE);

    app_viewport = app_viewport.with_root_font_size(app_viewport.root_font_size() * 2.0);
    app_ui.set_viewport(app_viewport);
    settle(&mut app_ui);

    let scaled_avatar = visual(&app_ui, avatar);
    assert_eq!(scaled_avatar.width, 64.0 * SCALE);
    assert_eq!(scaled_avatar.height, 64.0 * SCALE);
    let avatar_glyphs: Vec<_> = text_glyphs_with_clip(&app_ui).collect();
    assert_glyph_text(
        &app_ui,
        &avatar_glyphs
            .iter()
            .map(|(_, glyph, _)| *glyph)
            .collect::<Vec<_>>(),
        "AL",
    );
    let mut outlines = ScaleContext::new();
    for (_, glyph, clip) in avatar_glyphs {
        let ink = glyph_outline(&app_ui, &mut outlines, glyph);
        let clip = clip.expect("avatar initials sit inside clipped avatar");
        assert!(contains_ink(clip, ink), "ink {ink:?}, clip {clip:?}");
    }

    // 2. @fret_ui/studio ScrubNumber handle and LogRow detail line-height scale proportionally at 2x text scale.
    let mut store = DataStore::new();
    let exposure = store.path("exposure");
    assert!(store.set(exposure, 0.8_f64.into()));
    let mut studio_ui = mount_fixture(
        "studio",
        format!(
            r#"@fret(1)

import {{ LogRow, ScrubNumber, StudioTokens }} from "@fret_ui/studio"

extern exposure: Number?

export component Fixture() {{
    col &canvas(
        key: "canvas",
        w: {}px,
        h: {}px,
        pad: 20px,
        gap: 12px,
        align_x: .start,
        bg: $StudioTokens.surface.base,
    ) {{
        ScrubNumber(value <=> exposure, label: "EV", accessible_name: "Exposure", w: 220px)
        LogRow(entry: {{
            id: 1u64,
            time: "09:41:02",
            level: .Info,
            message: "Scene loaded",
            detail: "First line\nSecond line",
        }}, w: 420px)
    }}
}}
"#,
            SIZE[0], SIZE[1]
        ),
        store,
    );
    settle(&mut studio_ui);
    let handle = part_in(&studio_ui, studio_ui.root(), "handle");
    let detail = part_in(&studio_ui, studio_ui.root(), "detail");
    let handle_1x = visual(&studio_ui, handle);
    let detail_1x = visual(&studio_ui, detail);
    assert_eq!(handle_1x.width, 24.0);
    assert_eq!(detail_1x.height, 32.0);

    viewport = viewport.with_root_font_size(viewport.root_font_size() * 2.0);
    studio_ui.set_viewport(viewport);
    settle(&mut studio_ui);
    let handle_2x = visual(&studio_ui, handle);
    let detail_2x = visual(&studio_ui, detail);
    assert!(
        handle_2x.width >= 48.0,
        "scrub handle should scale with rem at 2x text scale: {handle_2x:?}"
    );
    assert!(
        detail_2x.height >= 63.0,
        "two-line detail line-height should scale from 32px to ~64px at 2x text scale: {detail_2x:?}"
    );
    let ev_glyphs: Vec<_> = text_glyphs_with_clip(&studio_ui)
        .filter(|(_, glyph, _)| {
            glyph.x >= handle_2x.x
                && glyph.x <= handle_2x.x + handle_2x.width
                && glyph.y >= handle_2x.y
                && glyph.y <= handle_2x.y + handle_2x.height
        })
        .collect();
    assert_glyph_text(
        &studio_ui,
        &ev_glyphs
            .iter()
            .map(|(_, glyph, _)| *glyph)
            .collect::<Vec<_>>(),
        "EV",
    );
    for (_, glyph, _) in ev_glyphs {
        let ink = glyph_outline(&studio_ui, &mut outlines, glyph);
        assert!(
            contains_ink(handle_2x, ink),
            "EV glyph ink {ink:?} must fit inside scrub handle {handle_2x:?}"
        );
    }
}

#[test]
fn visual_qa_nested_scroll_area_isolated() {
    let mut ui = mount(
        "app",
        "light",
        &["ScrollArea"],
        r#"
scroll_view &outer(key: "outer", w: 240px, h: 192px, axis: .y, overscroll: .propagate) {
    col() {
        frame(h: 112px)
        frame(w: 200px, h: 80px) {
            ScrollArea(w: 200px, h: 80px, overscroll: "contain") {
                fill { frame(w: 200px, h: 240px, bg: $AppTokens.surface.elevated) }
            }
        }
        frame(h: 208px)
    }
}
"#,
        DataStore::new(),
    );
    settle(&mut ui);
    let outer = keyed(&ui, "outer");
    let inner = keyed(&ui, "scroll_area_viewport");
    assert_eq!(
        ui.tree.style(inner).unwrap().overscroll_behavior,
        OverscrollBehavior::Contain
    );
    let outer_end = ui.tree.scroll_limit(outer)[1];
    let inner_end = ui.tree.scroll_limit(inner)[1];
    let midpoint = outer_end * 0.5;
    let baseline = [0.0, midpoint];
    let step = 24.0;
    assert!(
        midpoint > step && inner_end > step,
        "scroll limits: {outer_end}, {inner_end}"
    );
    assert!(ui.tree.set_scroll_offset(outer, baseline));
    let wheel = |ui: &mut FretTester, point, delta| {
        assert!(
            ui.dispatch(InputEvent::Wheel {
                id: PointerId::Mouse,
                point,
                delta: [0.0, delta],
                modifiers: Modifiers::default(),
            })
            .consumed
        );
        settle(ui);
    };
    for (edge, delta) in [(0.0, -step), (inner_end, step)] {
        assert!(ui.tree.set_scroll_offset(inner, [0.0, edge - delta * 0.5]));
        settle(&mut ui);
        let point = center(visual(&ui, inner));
        let outside = visual(&ui, outer);
        assert!(outside.contains(point[0], point[1]));
        for _ in 0..2 {
            wheel(&mut ui, point, delta);
            assert_eq!(
                ui.tree.scroll_offset(inner),
                [0.0, edge],
                "hit {:?}; inner {:?}; outer {:?}; wheel at {point:?}; inner limit {inner_end}",
                ui.tree.hit_test(ui.root(), point),
                visual(&ui, inner),
                visual(&ui, outer)
            );
            assert_eq!(ui.tree.scroll_offset(outer), baseline);
        }
        wheel(&mut ui, [outside.x + outside.width - 8.0, point[1]], delta);
        assert_eq!(ui.tree.scroll_offset(outer), [0.0, midpoint + delta]);
        assert!(ui.tree.set_scroll_offset(outer, baseline));
    }
}
