use super::*;
use fret_core::Modifiers;
use fret_render::{DrawCmd, Rect};

fn center(r: Rect) -> [f32; 2] {
    [r.x + r.width * 0.5, r.y + r.height * 0.5]
}

fn send_key(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    code: KeyCode,
    modifiers: Modifiers,
) -> InputResponse {
    let stroke = KeyStroke::logical(code, modifiers);
    let response = dispatch_gallery_event(
        gallery,
        id,
        ui,
        InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        },
    )
    .0;
    dispatch_gallery_event(gallery, id, ui, InputEvent::KeyUp { stroke });
    if modifiers != Modifiers::default() {
        ui.tree.set_input_modifiers(Modifiers::default());
    }
    response
}

fn primary_key(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    ch: &str,
    shift: bool,
) -> InputResponse {
    let mut mods = ui.tree.shortcut_platform().primary_modifiers();
    mods.shift = shift;
    send_key(gallery, id, ui, KeyCode::Character(ch.into()), mods)
}

fn type_text(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    text: &str,
) -> InputResponse {
    dispatch_gallery_event(gallery, id, ui, InputEvent::TextCommit(text.into())).0
}

fn click_with_modifiers(
    gallery: &mut HeadlessGallery,
    id: SurfaceId,
    ui: &mut HostedSurface,
    point: [f32; 2],
    modifiers: Modifiers,
) {
    ui.tree.set_input_modifiers(modifiers);
    click(gallery, id, ui, point);
    ui.tree.set_input_modifiers(Modifiers::default());
}

fn is_modified_store(ui: &HostedSurface) -> bool {
    ui.store
        .find_path(code_inspector::MODIFIED)
        .and_then(|path| ui.store.get(path))
        .and_then(UiValue::as_bool)
        .unwrap_or(false)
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
    assert_eq!(
        ui.tree
            .authored_semantics(editor.node)
            .and_then(|sem| sem.label.as_deref()),
        Some("Editable story source sandbox")
    );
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
fn code_pointer_selection_and_navigation_update_status() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let surface = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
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
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    press_key(&mut gallery, id, &mut ui, KeyCode::Home);
    assert!(send_key(&mut gallery, id, &mut ui, KeyCode::Arrow(Right), shift).consumed);
    assert!(send_key(&mut gallery, id, &mut ui, KeyCode::Arrow(Down), shift).consumed);
    assert!(
        gallery.app.editors[&id]
            .surface
            .status_snapshot()
            .selected_chars
            > 1
    );
    assert!(primary_key(&mut gallery, id, &mut ui, "a", false).consumed);
    let surface = &gallery.app.editors[&id].surface;
    assert_eq!(
        surface.status_snapshot().selected_chars,
        surface.rope().to_string().chars().count()
    );
    Ok(())
}

#[test]
fn code_live_typing_newline_indent_undo_redo_and_reset_cycle_modified_state() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let original = gallery.app.editors[&id].surface.rope().to_string();
    assert!(!is_modified_store(&ui));
    assert!(verification::required(&ui, "story_code_modified").is_err());

    // Clicking disabled Reset on clean buffer is a no-op.
    let reset_btn = verification::by_label(&ui, "Reset")?;
    click_node(&mut gallery, id, &mut ui, reset_btn, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert!(!is_modified_store(&ui));
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );

    // Focus line 2 (`@fret(1)`) and go to its end.
    let row = gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .first_visual_line_rect(1, &mut gallery.text_cache)
        .unwrap();
    click(&mut gallery, id, &mut ui, [row.x + 12., center(row)[1]]);
    press_key(&mut gallery, id, &mut ui, KeyCode::End);

    // Printable KeyDown reports `accepts_text = true` so native winit follows up with TextCommit.
    let printable = dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Character("a".into()), Modifiers::default()),
            repeat: false,
        },
    )
    .0;
    assert!(printable.consumed && printable.accepts_text);

    // Insert newline, indent with Tab, outdent with Shift+Tab, type text, Backspace, Delete.
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Enter).consumed);
    assert!(type_text(&mut gallery, id, &mut ui, "// sandbox!").consumed);
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Backspace).consumed);
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Home).consumed);
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Tab).consumed);
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .line_text(2)
            .as_deref()
            == Some("    // sandbox")
    );
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    assert!(send_key(&mut gallery, id, &mut ui, KeyCode::Tab, shift).consumed);
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .line_text(2)
            .as_deref()
            == Some("// sandbox")
    );
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Delete).consumed);
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .line_text(2)
            .as_deref()
            == Some("/ sandbox")
    );

    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    let edited = gallery.app.editors[&id].surface.rope().to_string();
    assert_ne!(edited, original);
    assert!(is_modified_store(&ui));
    verification::required(&ui, "story_code_modified")?;
    verification::text_node(&ui, "Modified")?;

    // Copy source copies the live modified buffer text rather than stale disk source.
    let copy_btn = verification::by_label(&ui, "Copy source")?;
    click_node(&mut gallery, id, &mut ui, copy_btn, SCREEN)?;
    assert_eq!(gallery.app.mock_clipboard.as_deref(), Some(edited.as_str()));

    // Refocus editor for Undo / Redo checks.
    click(&mut gallery, id, &mut ui, [row.x + 12., center(row)[1]]);
    assert!(primary_key(&mut gallery, id, &mut ui, "z", false).consumed);
    assert_eq!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .line_text(2)
            .as_deref(),
        Some("// sandbox")
    );
    assert!(primary_key(&mut gallery, id, &mut ui, "z", true).consumed);
    assert_eq!(gallery.app.editors[&id].surface.rope().to_string(), edited);

    // Undo all steps back to clean original -> `Modified` transitions `true -> false`!
    for _ in 0..12 {
        if !is_modified_store(&ui) {
            break;
        }
        primary_key(&mut gallery, id, &mut ui, "z", false);
    }
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );
    assert!(!is_modified_store(&ui));
    assert!(verification::required(&ui, "story_code_modified").is_err());

    // Redo via Ctrl+Y restores modified state, then click `Reset` to restore clean source.
    assert!(primary_key(&mut gallery, id, &mut ui, "y", false).consumed);
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert!(is_modified_store(&ui));
    verification::required(&ui, "story_code_modified")?;

    let reset_btn = verification::by_label(&ui, "Reset")?;
    click_node(&mut gallery, id, &mut ui, reset_btn, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );
    assert!(!is_modified_store(&ui));
    assert!(verification::required(&ui, "story_code_modified").is_err());
    assert_eq!(gallery.app.editors[&id].surface.grammar().id(), "fret");
    assert!(
        !gallery.app.editors[&id]
            .surface
            .structural_folds()
            .is_empty()
    );

    // Structural folding still toggles cleanly after Reset.
    let header = gallery.app.editors[&id].surface.structural_folds()[0]
        .range
        .start_line;
    let fold = center(
        gallery
            .app
            .editors
            .get_mut(&id)
            .unwrap()
            .surface
            .fold_chevron_rect(header, &mut gallery.text_cache)
            .unwrap(),
    );
    click(&mut gallery, id, &mut ui, fold);
    advance_headless(&mut gallery, id, &mut ui, SCREEN, Duration::ZERO)?;
    assert!(
        gallery.app.editors[&id]
            .surface
            .viewport()
            .folds()
            .is_line_hidden(header + 1)
    );
    Ok(())
}

#[test]
fn code_cross_line_drag_selection_and_clipboard_cut_copy_paste() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let (start_pt, end_pt) = {
        let surface = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
        let line1 = surface
            .first_visual_line_rect(1, &mut gallery.text_cache)
            .unwrap();
        let line4 = surface
            .first_visual_line_rect(4, &mut gallery.text_cache)
            .unwrap();
        (
            [line1.x + 2., center(line1)[1]],
            [line4.x + 60., center(line4)[1]],
        )
    };
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Down(PointerButton::Primary),
        start_pt,
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Move([end_pt[0] - start_pt[0], end_pt[1] - start_pt[1]]),
        end_pt,
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Up(PointerButton::Primary),
        end_pt,
    );
    let selected_range = gallery.app.editors[&id].surface.selection().primary();
    let selected_text = gallery.app.editors[&id]
        .surface
        .rope()
        .slice(selected_range.from()..selected_range.to())?
        .to_string();
    assert!(
        selected_text.contains('\n'),
        "cross-line drag must span newline: {selected_text:?}"
    );
    let pos = ui.store.find_path("showcase.inspector.position").unwrap();
    assert!(
        ui.store
            .get(pos)
            .and_then(UiValue::as_str)
            .is_some_and(|label| label.contains("selected"))
    );

    // Copy cross-line selection, delete with Delete, paste back with Ctrl+V.
    assert!(primary_key(&mut gallery, id, &mut ui, "c", false).consumed);
    assert_eq!(
        gallery.app.mock_clipboard.as_deref(),
        Some(selected_text.as_str())
    );
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Delete).consumed);
    assert!(is_modified_store(&ui));
    assert!(
        !gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .contains(&selected_text)
    );

    assert!(primary_key(&mut gallery, id, &mut ui, "v", false).consumed);
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .contains(&selected_text)
    );

    // Select again via Shift+Left / Shift+Up and replace by typing; then Cut & Paste CRLF.
    let before_cut = gallery.app.editors[&id].surface.rope().to_string();
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    press_key(&mut gallery, id, &mut ui, KeyCode::Home);
    assert!(send_key(&mut gallery, id, &mut ui, KeyCode::End, shift).consumed);
    let line_cut = {
        let surface = &gallery.app.editors[&id].surface;
        let sel = surface.selection().primary();
        surface.rope().slice(sel.from()..sel.to())?.to_string()
    };
    assert!(!line_cut.is_empty());
    assert!(primary_key(&mut gallery, id, &mut ui, "x", false).consumed);
    assert_eq!(
        gallery.app.mock_clipboard.as_deref(),
        Some(line_cut.as_str())
    );
    assert_ne!(
        gallery.app.editors[&id].surface.rope().to_string(),
        before_cut
    );
    assert!(primary_key(&mut gallery, id, &mut ui, "v", false).consumed);
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        before_cut
    );

    // Replacing a selection by typing commits clean replacement and normalizes CRLF clipboard paste.
    press_key(&mut gallery, id, &mut ui, KeyCode::Home);
    assert!(send_key(&mut gallery, id, &mut ui, KeyCode::End, shift).consumed);
    assert!(type_text(&mut gallery, id, &mut ui, "// replaced line").consumed);
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .contains("// replaced line")
    );
    gallery.app.mock_clipboard = Some("\r\n// pasted\r\n".into());
    assert!(primary_key(&mut gallery, id, &mut ui, "v", false).consumed);
    let pasted_doc = gallery.app.editors[&id].surface.rope().to_string();
    assert!(pasted_doc.contains("\n// pasted\n"));
    assert!(!pasted_doc.contains('\r'));
    Ok(())
}

#[test]
fn code_multi_cursor_ctrl_d_and_alt_click_edit_in_parallel() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    // Find a repeated identifier on visible top lines and click inside it.
    let (target_word, first_offset) = {
        let surface = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
        let text = surface.rope().to_string();
        let word = "Gallery";
        let pos = text.find(word).ok_or("missing repeated token `Gallery`")?;
        assert!(
            text[pos + word.len()..].contains(word),
            "expected multiple occurrences of `{word}`"
        );
        let word_rect = surface
            .byte_rect(
                pos + 1,
                fret_editor::EditorAffinity::Downstream,
                &mut gallery.text_cache,
            )
            .ok_or("missing byte_rect for word")?;
        (word, center(word_rect))
    };

    // Ctrl+D twice: first seeds the word under caret, second adds the next occurrence.
    click(&mut gallery, id, &mut ui, first_offset);
    assert!(primary_key(&mut gallery, id, &mut ui, "d", false).consumed);
    assert_eq!(gallery.app.editors[&id].surface.selection().len(), 1);
    assert!(primary_key(&mut gallery, id, &mut ui, "d", false).consumed);
    assert_eq!(gallery.app.editors[&id].surface.selection().len(), 2);
    let pos_path = ui.store.find_path("showcase.inspector.position").unwrap();
    let status_label = ui
        .store
        .get(pos_path)
        .and_then(UiValue::as_str)
        .unwrap_or_default();
    assert!(
        status_label.contains("2 cursors") && status_label.contains("selected"),
        "expected multi-cursor status label, got: {status_label}"
    );

    let before_occurrences = gallery.app.editors[&id]
        .surface
        .rope()
        .to_string()
        .matches(target_word)
        .count();
    assert!(type_text(&mut gallery, id, &mut ui, "Sandbox").consumed);
    let after_edit = gallery.app.editors[&id].surface.rope().to_string();
    assert_eq!(after_edit.matches("Sandbox").count(), 2);
    assert_eq!(
        after_edit.matches(target_word).count(),
        before_occurrences - 2
    );
    assert!(is_modified_store(&ui));

    // Single Undo atomically restores both occurrences.
    assert!(primary_key(&mut gallery, id, &mut ui, "z", false).consumed);
    assert_eq!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .matches(target_word)
            .count(),
        before_occurrences
    );

    // Alt+Click adds a second cursor on another line; typing inserts at both cursors simultaneously.
    let (line_a_pt, line_b_pt) = {
        let surface = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
        surface.set_scroll(0.0, 0.0);
        let row2 = surface
            .first_visual_line_rect(1, &mut gallery.text_cache)
            .unwrap();
        let row4 = surface
            .first_visual_line_rect(4, &mut gallery.text_cache)
            .unwrap();
        (
            [row2.x + 1., center(row2)[1]],
            [row4.x + 1., center(row4)[1]],
        )
    };
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    click(&mut gallery, id, &mut ui, line_a_pt);
    assert_eq!(gallery.app.editors[&id].surface.selection().len(), 1);
    click_with_modifiers(&mut gallery, id, &mut ui, line_b_pt, alt);
    assert_eq!(gallery.app.editors[&id].surface.selection().len(), 2);
    assert!(type_text(&mut gallery, id, &mut ui, "/*mc*/").consumed);
    let rope = gallery.app.editors[&id].surface.rope();
    assert!(rope.line_text(1).unwrap().starts_with("/*mc*/"));
    assert!(rope.line_text(4).unwrap().starts_with("/*mc*/"));

    // Escape collapses multi-cursors back to a single primary cursor.
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Escape).consumed);
    assert_eq!(gallery.app.editors[&id].surface.selection().len(), 1);
    Ok(())
}

#[test]
fn code_search_uses_linear_regex_and_updates_live_after_edits_and_reset() -> Result<()> {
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

    // Search for a token that does not exist yet -> "No matches".
    replace_text(&mut gallery, id, &mut ui, field, r"SandboxToken\d+")?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    let next_btn = verification::by_label(&ui, "Next")?;
    click_node(&mut gallery, id, &mut ui, next_btn, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    let err_path = ui.store.find_path("showcase.inspector.error").unwrap();
    assert_eq!(
        ui.store.get(err_path).and_then(UiValue::as_str),
        Some("No matches")
    );

    // Edit the buffer to add two live regex matches; matches appear and "No matches" clears.
    let row = gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .first_visual_line_rect(1, &mut gallery.text_cache)
        .unwrap();
    click(&mut gallery, id, &mut ui, [row.x + 1., center(row)[1]]);
    assert!(
        type_text(
            &mut gallery,
            id,
            &mut ui,
            "// SandboxToken42 SandboxToken99\n"
        )
        .consumed
    );
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        gallery.app.editors[&id]
            .surface
            .search()
            .window_matches()
            .len(),
        2
    );
    assert_eq!(ui.store.get(err_path).and_then(UiValue::as_str), Some(""));

    let next_btn = verification::by_label(&ui, "Next")?;
    click_node(&mut gallery, id, &mut ui, next_btn, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    let surface = &gallery.app.editors[&id].surface;
    let range = surface.selection().primary();
    assert_eq!(
        surface.rope().slice(range.from()..range.to())?.to_string(),
        "SandboxToken42"
    );

    // Resetting clears the added matches while keeping the compiled regex query active.
    let reset_btn = verification::by_label(&ui, "Reset")?;
    click_node(&mut gallery, id, &mut ui, reset_btn, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert!(gallery.app.editors[&id].surface.search().is_active());
    assert!(
        gallery.app.editors[&id]
            .surface
            .search()
            .window_matches()
            .is_empty()
    );
    Ok(())
}

#[test]
fn code_canonical_source_sync_updates_clean_buffer_and_preserves_dirty_edits() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let updated_disk = "@fret(1)\n// reloaded from disk\nexport component Reloaded() {}\n";
    gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .sync_canonical_source(updated_disk, &mut ui.tree, &mut ui.store);
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        updated_disk
    );
    assert!(!is_modified_store(&ui));

    // Edit sandbox so it becomes modified, then hot-reload disk source again.
    let row = gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .first_visual_line_rect(0, &mut gallery.text_cache)
        .unwrap();
    click(&mut gallery, id, &mut ui, [row.x + 1., center(row)[1]]);
    assert!(type_text(&mut gallery, id, &mut ui, "// user draft\n").consumed);
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert!(is_modified_store(&ui));

    let newer_disk = "@fret(1)\n// newer disk revision\nexport component Reloaded() {}\n";
    gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .sync_canonical_source(newer_disk, &mut ui.tree, &mut ui.store);
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    // User edits stay intact until explicit Reset, which resets to the latest disk source!
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .starts_with("// user draft\n")
    );
    assert!(is_modified_store(&ui));

    let reset_btn = verification::by_label(&ui, "Reset")?;
    click_node(&mut gallery, id, &mut ui, reset_btn, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        newer_disk
    );
    assert!(!is_modified_store(&ui));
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
    for edited in [false, true] {
        if edited {
            dispatch_gallery_event(&mut gallery, id, &mut ui, InputEvent::WindowFocus(true));
            click(&mut gallery, id, &mut ui, point);
            assert!(type_text(&mut gallery, id, &mut ui, "// idle check").consumed);
            assert!(is_modified_store(&ui));
        }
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
                "edited={edited} focused={focused} animations={} tree={:?} controls={:?}",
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
            assert_eq!(
                alloc.count_total, 0,
                "edited={edited} focused={focused} {alloc:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn code_editable_sandbox_renders_modified_reset_and_multiline_selection() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let original = gallery.app.editors[&id].surface.rope().to_string();

    // Insert a visible live edit right below `@fret(1)` and drag-select across 3 lines.
    let line1 = gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .first_visual_line_rect(1, &mut gallery.text_cache)
        .unwrap();
    click(&mut gallery, id, &mut ui, [line1.x + 8., center(line1)[1]]);
    press_key(&mut gallery, id, &mut ui, KeyCode::End);
    press_key(&mut gallery, id, &mut ui, KeyCode::Enter);
    assert!(
        type_text(
            &mut gallery,
            id,
            &mut ui,
            "// Live editable sandbox — edit, select, undo/redo, or Reset"
        )
        .consumed
    );
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;

    let (drag_start, drag_end) = {
        let surface = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
        let r2 = surface
            .first_visual_line_rect(2, &mut gallery.text_cache)
            .unwrap();
        let r5 = surface
            .first_visual_line_rect(5, &mut gallery.text_cache)
            .unwrap();
        ([r2.x + 1., center(r2)[1]], [r5.x + 172., center(r5)[1]])
    };
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Down(PointerButton::Primary),
        drag_start,
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Move([drag_end[0] - drag_start[0], drag_end[1] - drag_start[1]]),
        drag_end,
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Up(PointerButton::Primary),
        drag_end,
    );

    let mut capture = if let Some(dir) = std::env::var_os("FRET_CAPTURE_EDITABLE_CODE_DIR") {
        let mut options = wgpu::InstanceDescriptor::new_without_display_handle();
        options.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(options);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))?;
        let info = adapter.get_info();
        println!(
            "Editable Code Inspector GPU {} ({:?})",
            info.name, info.backend
        );
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let mut renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
        renderer.set_max_new_glyphs_per_frame(std::num::NonZeroU32::MAX);
        fs::create_dir_all(&dir)?;
        Some((PathBuf::from(dir), device, queue, renderer))
    } else {
        None
    };

    for theme in [GalleryTheme::Dark, GalleryTheme::Light] {
        gallery.app.theme = theme;
        settle_headless(&mut gallery, id, &mut ui, SCREEN)?;
        assert!(is_modified_store(&ui));
        verification::required(&ui, "story_code_modified")?;
        verification::text_node(&ui, "Modified")?;
        verification::by_label(&ui, "Reset")?;
        let sel_bg = gallery.app.editors[&id].surface.theme().selection_bg;
        assert!(
            ui.draw_list()
                .commands()
                .iter()
                .filter(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == sel_bg))
                .count()
                >= 2,
            "expected multi-line selection quads in {theme:?}"
        );
        if let Some((dir, device, queue, renderer)) = capture.as_mut() {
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

    // Verify Reset restores exact original source cleanly after visual verification.
    let reset_btn = verification::by_label(&ui, "Reset")?;
    click_node(&mut gallery, id, &mut ui, reset_btn, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );
    assert!(!is_modified_store(&ui));
    Ok(())
}
