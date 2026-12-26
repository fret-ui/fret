use super::*;
use fret_render::{DrawCmd, Rect};

fn center(r: Rect) -> [f32; 2] {
    [r.x + r.width * 0.5, r.y + r.height * 0.5]
}

pub(super) fn verify_code_view(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &HostedSurface,
) -> Result<()> {
    let editor = gallery.app.editors.get_mut(&id).ok_or("missing editor")?;
    assert_eq!(
        editor.node,
        verification::required(ui, "story_code_viewport")?
    );
    assert!(ui.tree.children(editor.node).is_empty());
    let surface = &mut editor.surface;
    assert_eq!(surface.grammar().id(), "fret");
    assert_eq!(
        surface.rope().to_string(),
        gallery.app.story_sources[&id].replace("\r\n", "\n")
    );
    assert!(gallery.app.story_sources[&id].contains("@fret(1)"));
    assert!(surface.viewport().slots().len() >= 20);
    let format = ui.store.find_path("showcase.inspector.format").unwrap();
    assert_eq!(
        ui.store.get(format).and_then(UiValue::as_str),
        Some("UTF-8   LF   @fret(1)")
    );
    let regions = surface.layout_regions();
    assert_eq!(
        Some(regions.surface_bounds),
        ui.tree.visual_bounds(editor.node)
    );
    assert!(regions.gutter_rect.width > 0.0 && regions.minimap_rect.width > 0.0);
    assert!(regions.gutter_rect.x + regions.gutter_rect.width <= regions.code_rect.x);
    assert!(regions.code_rect.x + regions.code_rect.width <= regions.minimap_rect.x + 0.01);
    let list = ui.draw_list();
    assert_eq!(list.font_scope(), gallery.text_cache.font_scope());
    assert_eq!(
        list.glyphs().iter().filter(|g| g.key.glyph_id == 0).count(),
        0
    );
    let palette = surface.theme();
    assert_eq!(
        *palette,
        code_highlight::editor_theme(
            gallery.app.theme,
            ui.tree.style(editor.node).unwrap().background
        )
    );
    let syntax = [
        palette.syntax_comment,
        palette.syntax_keyword,
        palette.syntax_string,
        palette.syntax_directive,
    ];
    let syntax_runs = list
        .commands()
        .iter()
        .filter(|cmd| matches!(cmd, DrawCmd::GlyphRun { color, .. } if syntax.contains(color)));
    assert!(syntax_runs.count() >= 10);
    assert!(list.commands().iter().any(|cmd| {
        matches!(cmd, DrawCmd::SdfQuad { bounds, fill, .. }
            if *fill == palette.gutter_divider && bounds.width == 1.0
                && bounds.height == regions.gutter_rect.height)
    }));
    let density_bars = list.commands().iter().filter(|cmd| {
        matches!(cmd, DrawCmd::SdfQuad { bounds, fill, .. }
            if regions.minimap_rect.contains(bounds.x, bounds.y)
                && (*fill == palette.minimap.code_ink || *fill == palette.minimap.code_ink_dense))
    });
    assert!(density_bars.count() > 20);
    let text = &mut gallery.text_cache;
    let first = surface.first_visual_line_rect(0, text).unwrap();
    let second = surface.first_visual_line_rect(1, text).unwrap();
    assert!(
        second.y > first.y + first.height * 1.5,
        "metadata wraps independently of gutter"
    );
    let header = surface
        .structural_folds()
        .first()
        .ok_or("missing fold")?
        .range
        .start_line;
    let chevron = surface.fold_chevron_rect(header, text).unwrap();
    assert!(list.commands().iter().any(|cmd| {
        matches!(cmd, DrawCmd::GlyphRun {
            source: fret_render::GlyphRunSource::Icon { bounds, .. }, ..
        } if *bounds == chevron)
    }));
    let row = surface.first_visual_line_rect(header, text).unwrap();
    assert!((center(chevron)[1] - center(row)[1]).abs() < 0.01);
    assert!(
        regions
            .fold_column_rect
            .contains(center(chevron)[0], center(chevron)[1])
    );
    let number = list
        .glyphs()
        .iter()
        .find(|g| regions.line_number_rect.contains(g.x, g.y) && row.contains(row.x + 1., g.y))
        .ok_or("missing line number")?;
    assert!(
        list.glyphs()
            .iter()
            .any(|g| regions.code_rect.contains(g.x, g.y) && (number.y - g.y).abs() < 1.)
    );
    Ok(())
}

fn open_code() -> Result<(HeadlessGallery, SurfaceId, Box<HostedSurface>)> {
    let (mut gallery, id, mut ui) = headless_story("app.workspace")?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    let tabs = verification::by_role_label(&ui, SemanticsRole::RadioGroup, "Story inspector")?;
    let code = verification::descendant_with_label(&ui, tabs, "Code")?;
    click_node(&mut gallery, id, &mut ui, code, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    Ok((gallery, id, ui))
}

#[test]
fn code_view_uses_the_gallery_font_scope_and_palette() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let mut capture = if let Some(dir) = std::env::var_os("FRET_CAPTURE_CODE_DIR") {
        let mut options = wgpu::InstanceDescriptor::new_without_display_handle();
        options.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(options);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))?;
        let info = adapter.get_info();
        println!("Code Inspector GPU {} ({:?})", info.name, info.backend);
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let mut renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
        renderer.set_max_new_glyphs_per_frame(std::num::NonZeroU32::MAX);
        fs::create_dir_all(&dir)?;
        Some((PathBuf::from(dir), device, queue, renderer))
    } else {
        None
    };

    let doc_id = gallery.app.editors[&id].surface.document().doc_id();
    let node = gallery.app.editors[&id].node;
    for theme in [
        GalleryTheme::Dark,
        GalleryTheme::Light,
        GalleryTheme::HighContrast,
        GalleryTheme::Zinc,
        GalleryTheme::Blue,
        GalleryTheme::Rose,
        GalleryTheme::Amber,
        GalleryTheme::Pine,
    ] {
        gallery.app.theme = theme;
        settle_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert_eq!(node, gallery.app.editors[&id].node);
        assert_eq!(doc_id, gallery.app.editors[&id].surface.document().doc_id());
        verify_code_view(&mut gallery, id, &ui)?;
        if let Some((dir, device, queue, renderer)) = capture.as_mut()
            && matches!(theme, GalleryTheme::Dark | GalleryTheme::Light)
        {
            let path = dir.join(format!("code-{}.png", theme.name()));
            let (stats, missing) = render_png(
                device,
                queue,
                renderer,
                &ui,
                &gallery.text_cache,
                SCREEN,
                &path,
            )?;
            println!(
                "{} draws={} missing={missing}",
                path.display(),
                stats.draw_calls
            );
            assert_eq!(missing, 0);
        }
    }
    Ok(())
}

fn pointer(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    phase: PointerPhase,
    point: [f32; 2],
) {
    let event = phase.at(PointerId::Mouse, point);
    let response = dispatch_gallery_event(gallery, id, ui, event).0;
    assert!(
        response.consumed,
        "{phase:?} {point:?} target {:?}",
        response.target
    );
}

fn click(gallery: &mut HeadlessGallery, id: SurfaceId, ui: &mut HostedSurface, point: [f32; 2]) {
    pointer(
        gallery,
        id,
        ui,
        PointerPhase::Down(PointerButton::Primary),
        point,
    );
    pointer(
        gallery,
        id,
        ui,
        PointerPhase::Up(PointerButton::Primary),
        point,
    );
}

#[test]
fn code_fold_minimap_and_wheel_route_through_the_viewport() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let surface = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
    let header = surface.structural_folds()[0].range.start_line;
    let fold = center(
        surface
            .fold_chevron_rect(header, &mut gallery.text_cache)
            .unwrap(),
    );
    let map = surface.layout_regions().minimap_rect;
    let code = surface.layout_regions().code_rect;
    for collapsed in [true, false] {
        click(&mut gallery, id, &mut ui, fold);
        advance_headless(&mut gallery, id, &mut ui, SCREEN, Duration::ZERO)?;
        assert_eq!(
            gallery.app.editors[&id]
                .surface
                .viewport()
                .folds()
                .is_line_hidden(header + 1),
            collapsed
        );
    }
    let start = center(map);
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Down(PointerButton::Primary),
        start,
    );
    let jumped = gallery.app.editors[&id].surface.scroll_offset().1;
    assert!(jumped > 0.0);
    let end = [start[0], map.y + 5.];
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Move([0., end[1] - start[1]]),
        end,
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Up(PointerButton::Primary),
        end,
    );
    let scrubbed = gallery.app.editors[&id].surface.scroll_offset().1;
    assert!(scrubbed < jumped);
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Wheel([0., 90.], Default::default()),
        center(code),
    );
    assert!(gallery.app.editors[&id].surface.scroll_offset().1 > scrubbed);
    advance_headless(&mut gallery, id, &mut ui, SCREEN, Duration::ZERO)?;
    let edge = [center(code)[0], code.y + code.height + 20.];
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Down(PointerButton::Primary),
        center(code),
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Move([0., edge[1] - center(code)[1]]),
        edge,
    );
    let before = gallery.app.editors[&id].surface.scroll_offset().1;
    advance_headless(&mut gallery, id, &mut ui, SCREEN, Duration::from_millis(16))?;
    assert!(gallery.app.editors[&id].surface.scroll_offset().1 > before);
    dispatch_gallery_event(&mut gallery, id, &mut ui, InputEvent::WindowFocus(false));
    let after = gallery.app.editors[&id].surface.scroll_offset().1;
    settle_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(gallery.app.editors[&id].surface.scroll_offset().1, after);
    assert_eq!(
        ui.wake_demand(ui.tree.frame_monotonic_ns()).demand,
        fret_core::WakeDemand::Parked
    );
    Ok(())
}

#[test]
fn code_pointer_selection_and_read_only_navigation_update_status() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let surface = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
    let revision = surface.document().revision();
    let row = surface
        .first_visual_line_rect(1, &mut gallery.text_cache)
        .unwrap();
    let point = [row.x + 20., center(row)[1]];
    for clicks in 1..=3 {
        click(&mut gallery, id, &mut ui, point);
        let surface = &gallery.app.editors[&id].surface;
        let status = surface.status_snapshot();
        let selection = surface.selection().primary();
        let selected = surface
            .rope()
            .slice(selection.from()..selection.to())?
            .to_string();
        match clicks {
            1 => {
                assert_eq!(status.line, 2);
                assert!(status.column > 1 && selection.is_collapsed());
                let pos = ui.store.find_path("showcase.inspector.position").unwrap();
                assert_eq!(
                    ui.store.get(pos).unwrap().as_str().unwrap(),
                    format!("Ln 2, Col {}", status.column)
                );
            }
            2 => assert_eq!(selected, "fret"),
            _ => assert_eq!(selected, "@fret(1)\n"),
        }
    }
    let from = [row.x + 1., point[1]];
    let to = [row.x + 45., point[1]];
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Down(PointerButton::Primary),
        from,
    );
    pointer(&mut gallery, id, &mut ui, PointerPhase::Move([44., 0.]), to);
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Up(PointerButton::Primary),
        to,
    );
    assert!(
        gallery.app.editors[&id]
            .surface
            .status_snapshot()
            .selected_chars
            > 0
    );
    advance_headless(&mut gallery, id, &mut ui, SCREEN, Duration::ZERO)?;
    let surface = &gallery.app.editors[&id].surface;
    let pos = ui.store.find_path("showcase.inspector.position").unwrap();
    verification::text_node(&ui, ui.store.get(pos).unwrap().as_str().unwrap())?;
    assert!(ui.draw_list().commands().iter().any(|cmd| {
        matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == surface.theme().selection_bg)
    }));
    use fret_core::NavDirection::{Down, Left, Right, Up};
    for (key, line, col) in [
        (KeyCode::Home, 2, 1),
        (KeyCode::End, 2, 9),
        (KeyCode::Arrow(Left), 2, 8),
        (KeyCode::Arrow(Right), 2, 9),
        (KeyCode::Arrow(Down), 3, 9),
        (KeyCode::Arrow(Up), 2, 9),
    ] {
        assert!(press_key(&mut gallery, id, &mut ui, key.clone()).consumed);
        let status = gallery.app.editors[&id].surface.status_snapshot();
        assert_eq!((status.line, status.column), (line, col), "{key:?}");
        if key == KeyCode::End {
            advance_headless(&mut gallery, id, &mut ui, SCREEN, Duration::ZERO)?;
            let theme = gallery.app.editors[&id].surface.theme();
            let brackets = ui.draw_list().commands().iter().filter(|cmd| {
                matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == theme.matching_bracket_bg)
            });
            assert_eq!(brackets.count(), 2);
        }
    }
    press_key(&mut gallery, id, &mut ui, KeyCode::PageDown);
    let page = gallery.app.editors[&id].surface.status_snapshot().line;
    assert!(page > 3);
    press_key(&mut gallery, id, &mut ui, KeyCode::PageUp);
    assert!(gallery.app.editors[&id].surface.status_snapshot().line < page);
    let mods = ui.tree.shortcut_platform().primary_modifiers();
    let stroke = KeyStroke::logical(KeyCode::Character("a".into()), mods);
    assert!(
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            InputEvent::KeyDown {
                stroke,
                repeat: false
            }
        )
        .0
        .consumed
    );
    dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        InputEvent::TextCommit("oops".into()),
    );
    let surface = &gallery.app.editors[&id].surface;
    assert_eq!(
        surface.status_snapshot().selected_chars,
        surface.rope().to_string().chars().count()
    );
    assert_eq!(surface.document().revision(), revision);
    Ok(())
}

#[test]
fn code_search_uses_linear_regex_and_recovers_from_invalid_queries() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let field =
        verification::by_role_label(&ui, SemanticsRole::SearchBox, "Find regular expression")?;
    for pattern in ["[", "Gallery[A-Z][a-z]+Skin"] {
        replace_text(&mut gallery, id, &mut ui, field, pattern)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let search = gallery.app.editors[&id].surface.search();
        assert_eq!(search.regex_error().is_some(), pattern == "[");
    }
    assert!(
        !gallery.app.editors[&id]
            .surface
            .search()
            .window_matches()
            .is_empty()
    );
    for (button, expected) in [
        ("Next", "GalleryCopySkin"),
        ("Next", "GalleryMonoSkin"),
        ("Previous", "GalleryCopySkin"),
    ] {
        let node = verification::by_label(&ui, button)?;
        click_node(&mut gallery, id, &mut ui, node, SCREEN)?;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let surface = &gallery.app.editors[&id].surface;
        let range = surface.selection().primary();
        assert_eq!(
            surface.rope().slice(range.from()..range.to())?.to_string(),
            expected
        );
    }
    Ok(())
}

#[test]
fn code_inspector_idle_frame_is_parked_and_allocation_free() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let point = center(gallery.app.editors[&id].surface.layout_regions().code_rect);
    click(&mut gallery, id, &mut ui, point);
    let (mut input, _) = headless_frame_input(ui.root, SCREEN, 1.0);
    input.delta_seconds = 0.2;
    let mut now = gallery.frame_times[&id];
    for focused in [true, false] {
        if !focused {
            dispatch_gallery_event(&mut gallery, id, &mut ui, InputEvent::WindowFocus(false));
        }
        for _ in 0..10 {
            now += Duration::from_millis(200);
            ui.tree.admit_anim_frame_requests(ui.root);
            ui.step_with_app_at(
                id,
                input,
                now,
                &mut gallery.text_cache,
                gallery.app.as_mut(),
            )?;
        }
        let surface = &gallery.app.editors[&id].surface;
        assert_eq!(surface.is_focused(), focused);
        let ns = ui.tree.frame_monotonic_ns();

        assert!(!ui.tree.has_anim_frame_request());
        assert_eq!(surface.wake_demand(ns), fret_core::WakeDemand::Parked);
        assert_eq!(
            ui.wake_demand(ns).demand,
            fret_core::WakeDemand::Parked,
            "focused={focused} animations={} tree={:?} controls={:?}",
            ui.tree.has_active_animations(),
            ui.tree.surface_wake_snapshot(ui.root, ns),
            ui.controls.surface_timer_wake_demand(&ui.tree, ui.root, ns)
        );
        let alloc = allocation_counter::measure(|| {
            gallery.app.sync_shared_state(id, &mut ui);
            let frame = ui
                .step_with_app_at(
                    id,
                    input,
                    now + Duration::from_millis(16),
                    &mut gallery.text_cache,
                    gallery.app.as_mut(),
                )
                .unwrap();
            assert!(!frame.repainted);
        });
        assert_eq!(alloc.count_total, 0, "{alloc:?}");
    }
    Ok(())
}
