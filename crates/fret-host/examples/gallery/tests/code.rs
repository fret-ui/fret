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

    let doc_id = gallery.app.editors[&id].surface.document_key();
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
        assert_eq!(doc_id, gallery.app.editors[&id].surface.document_key());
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
    assert_eq!(
        gallery.app.mock_clipboard.as_ref().map(|c| c.text.as_str()),
        Some(edited.as_str())
    );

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
        gallery.app.mock_clipboard.as_ref().map(|c| c.text.as_str()),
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
        gallery.app.mock_clipboard.as_ref().map(|c| c.text.as_str()),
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
    gallery.app.mock_clipboard.as_mut().unwrap().text = "\r\n// pasted\r\n".into();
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
                fret_editor::VisualAffinity::Downstream,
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

fn error_store(ui: &HostedSurface) -> &str {
    ui.store
        .find_path(code_inspector::ERROR)
        .and_then(|path| ui.store.get(path))
        .and_then(UiValue::as_str)
        .unwrap_or_default()
}

#[test]
fn code_tab_entering_editor_from_toolbar_does_not_insert_spaces() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let original = gallery.app.editors[&id].surface.rope().to_string();
    let editor_node = gallery.app.editors[&id].node;
    let copy_btn = verification::by_label(&ui, "Copy source")?;

    // Focus Copy source, then traverse into the editor via Tab.
    assert!(ui.tree.set_focus_in(ui.root, copy_btn));
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        ui.tree.focused_for_seat(fret_core::SeatId::PRIMARY),
        Some(copy_btn)
    );

    send_key(
        &mut gallery,
        id,
        &mut ui,
        KeyCode::Tab,
        Modifiers::default(),
    );
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        ui.tree.focused_for_seat(fret_core::SeatId::PRIMARY),
        Some(editor_node),
        "Tab from Copy source must enter the code editor"
    );
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original,
        "Tab entering the editor must never insert spaces"
    );
    assert!(!is_modified_store(&ui));

    // A second Tab while ALREADY focused inside the editor inserts indentation normally.
    send_key(
        &mut gallery,
        id,
        &mut ui,
        KeyCode::Tab,
        Modifiers::default(),
    );
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .starts_with("    "),
        "Tab while focused in editor must insert indent"
    );
    assert!(is_modified_store(&ui));
    Ok(())
}

#[test]
fn code_escape_cascades_and_releases_tab_for_forward_and_backward_focus_exit() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let editor_node = gallery.app.editors[&id].node;
    let copy_btn = verification::by_label(&ui, "Copy source")?;

    // Focus editor on a repeated token (`Gallery`) and create multi-cursor selection + active preedit.
    let word_pt = {
        let surface = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
        let pos = surface
            .rope()
            .to_string()
            .find("Gallery")
            .ok_or("missing Gallery")?;
        let rect = surface
            .byte_rect(
                pos + 1,
                fret_editor::VisualAffinity::Downstream,
                &mut gallery.text_cache,
            )
            .ok_or("missing byte_rect")?;
        center(rect)
    };
    click(&mut gallery, id, &mut ui, word_pt);
    primary_key(&mut gallery, id, &mut ui, "d", false);
    primary_key(&mut gallery, id, &mut ui, "d", false);
    assert_eq!(gallery.app.editors[&id].surface.selection().len(), 2);
    dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        InputEvent::ImePreedit {
            text: "nihao".into(),
            selection_utf16: Some(fret_core::Utf16Range::new(0, 5)),
        },
    );
    assert!(gallery.app.editors[&id].surface.active_preedit().is_some());

    // Escape 1: cancel active preedit only.
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Escape).consumed);
    assert!(gallery.app.editors[&id].surface.active_preedit().is_none());
    assert_eq!(gallery.app.editors[&id].surface.selection().len(), 2);

    // Escape 2: collapse multi-cursor to primary (still selected).
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Escape).consumed);
    assert_eq!(gallery.app.editors[&id].surface.selection().len(), 1);
    assert!(
        !gallery.app.editors[&id]
            .surface
            .selection()
            .primary()
            .is_collapsed()
    );

    // Escape 3: collapse selection to single caret.
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Escape).consumed);
    assert!(
        gallery.app.editors[&id]
            .surface
            .selection()
            .primary()
            .is_collapsed()
    );

    let rope_before_exit = gallery.app.editors[&id].surface.rope().to_string();

    // Escape 4 on single-caret idle: release Tab capture; Shift+Tab exits backward cleanly.
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Escape).consumed);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    send_key(&mut gallery, id, &mut ui, KeyCode::Tab, shift);
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        ui.tree.focused_for_seat(fret_core::SeatId::PRIMARY),
        Some(copy_btn),
        "Shift+Tab after Escape must exit backward to Copy source"
    );
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        rope_before_exit
    );

    // Re-enter via Tab (no indent!), press Escape, then Tab exits forward cleanly.
    send_key(
        &mut gallery,
        id,
        &mut ui,
        KeyCode::Tab,
        Modifiers::default(),
    );
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        ui.tree.focused_for_seat(fret_core::SeatId::PRIMARY),
        Some(editor_node)
    );
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        rope_before_exit
    );
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Escape).consumed);
    send_key(
        &mut gallery,
        id,
        &mut ui,
        KeyCode::Tab,
        Modifiers::default(),
    );
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    let forward_focus = ui.tree.focused_for_seat(fret_core::SeatId::PRIMARY);
    assert_ne!(
        forward_focus,
        Some(editor_node),
        "Tab after Escape must exit editor focus forward"
    );
    assert!(forward_focus.is_some());
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        rope_before_exit
    );
    Ok(())
}

#[test]
fn code_native_ime_projection_cjk_composition_commit_cancel_and_key_suppression() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let editor_node = gallery.app.editors[&id].node;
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
    gallery
        .app
        .sync_custom_ime(id, &mut ui, &mut gallery.text_cache);

    let snap = ui
        .custom_ime()
        .ok_or("focused code editor must publish CustomImeSnapshot")?;
    assert_eq!(snap.node(), editor_node);
    assert!(!snap.is_composing());
    assert!(snap.cursor_area().height > 0.0);
    assert!(snap.surrounding_text().contains("@fret(1)"));

    let before_preedit = gallery.app.editors[&id].surface.rope().to_string();
    dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        InputEvent::ImePreedit {
            text: "nihao".into(),
            selection_utf16: Some(fret_core::Utf16Range::new(0, 5)),
        },
    );
    assert!(gallery.app.editors[&id].surface.active_preedit().is_some());
    let comp_snap = ui.custom_ime().ok_or("missing composing IME snapshot")?;
    assert!(comp_snap.is_composing());
    assert!(comp_snap.composition_area().is_some());

    // Keys during active preedit must NOT double-mutate the Rope or advertise accepts_text.
    let key_resp = dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Backspace, Modifiers::default()),
            repeat: false,
        },
    )
    .0;
    assert!(key_resp.consumed && !key_resp.accepts_text);
    let char_resp = dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Character("x".into()), Modifiers::default()),
            repeat: false,
        },
    )
    .0;
    assert!(char_resp.consumed && !char_resp.accepts_text);
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        before_preedit
    );

    // Committing CJK text splices cleanly and exits composition.
    assert!(type_text(&mut gallery, id, &mut ui, " // 你好世界").consumed);
    assert!(gallery.app.editors[&id].surface.active_preedit().is_none());
    assert!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .line_text(1)
            .as_deref()
            == Some("@fret(1) // 你好世界")
    );
    assert!(!ui.custom_ime().unwrap().is_composing());

    // Active preedit is discarded cleanly when focus leaves the editor.
    dispatch_gallery_event(
        &mut gallery,
        id,
        &mut ui,
        InputEvent::ImePreedit {
            text: "zhongwen".into(),
            selection_utf16: Some(fret_core::Utf16Range::new(0, 8)),
        },
    );
    assert!(gallery.app.editors[&id].surface.active_preedit().is_some());
    dispatch_gallery_event(&mut gallery, id, &mut ui, InputEvent::WindowFocus(false));
    gallery
        .app
        .sync_custom_ime(id, &mut ui, &mut gallery.text_cache);
    assert!(gallery.app.editors[&id].surface.active_preedit().is_none());
    assert!(ui.custom_ime().is_none());
    assert!(
        !gallery.app.editors[&id]
            .surface
            .rope()
            .to_string()
            .contains("zhongwen")
    );
    Ok(())
}

#[test]
fn code_cut_preserves_selection_on_clipboard_failure_and_isolates_undo_from_typing() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let original = gallery.app.editors[&id].surface.rope().to_string();
    let line1 = gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .first_visual_line_rect(1, &mut gallery.text_cache)
        .unwrap();
    click(&mut gallery, id, &mut ui, [line1.x + 2., center(line1)[1]]);
    press_key(&mut gallery, id, &mut ui, KeyCode::Home);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    send_key(&mut gallery, id, &mut ui, KeyCode::End, shift);
    let sel_before = gallery.app.editors[&id].surface.selection().clone();
    assert!(!sel_before.primary().is_collapsed());

    let inspector = gallery.app.editors.get_mut(&id).unwrap();
    let normal = std::mem::replace(
        &mut inspector.bridge,
        fret_host::TextSurfaceHostBridge::new(inspector.node).with_max_copy_bytes(1),
    );
    inspector.sync_custom_ime(&mut ui, &mut gallery.text_cache);
    assert!(primary_key(&mut gallery, id, &mut ui, "x", false).consumed);
    assert!(error_store(&ui).contains("selection exceeds copy limit"));
    assert_eq!(gallery.app.editors[&id].surface.selection(), &sel_before);
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );
    gallery.app.editors.get_mut(&id).unwrap().bridge = normal;

    // Failing clipboard write must cancel Cut without deleting the selection.
    gallery.app.mock_clipboard.as_mut().unwrap().fail_write = true;
    assert!(primary_key(&mut gallery, id, &mut ui, "x", false).consumed);
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );
    assert_eq!(gallery.app.editors[&id].surface.selection(), &sel_before);
    assert!(!is_modified_store(&ui));
    assert!(error_store(&ui).contains("Clipboard unavailable"));

    // Successful Cut followed immediately by typing must remain two separate Undo steps.
    gallery.app.mock_clipboard.as_mut().unwrap().fail_write = false;
    assert!(primary_key(&mut gallery, id, &mut ui, "x", false).consumed);
    let after_cut = gallery.app.editors[&id].surface.rope().to_string();
    assert_ne!(after_cut, original);
    assert_eq!(error_store(&ui), "");

    assert!(type_text(&mut gallery, id, &mut ui, "@fret(2)").consumed);
    let after_type = gallery.app.editors[&id].surface.rope().to_string();
    assert_ne!(after_type, after_cut);

    assert!(primary_key(&mut gallery, id, &mut ui, "z", false).consumed);
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        after_cut,
        "first Undo must revert typing only, not coalesce with Cut"
    );
    assert!(primary_key(&mut gallery, id, &mut ui, "z", false).consumed);
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original,
        "second Undo must restore the cut text"
    );
    Ok(())
}

#[test]
fn code_oversized_clipboard_and_multi_cursor_budget_reject_cleanly_without_clobbering() -> Result<()>
{
    let (mut gallery, id, mut ui) = open_code()?;
    let original = gallery.app.editors[&id].surface.rope().to_string();
    let line1 = gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .first_visual_line_rect(1, &mut gallery.text_cache)
        .unwrap();
    click(&mut gallery, id, &mut ui, [line1.x + 2., center(line1)[1]]);
    press_key(&mut gallery, id, &mut ui, KeyCode::Home);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    send_key(&mut gallery, id, &mut ui, KeyCode::End, shift);
    let sel_before = gallery.app.editors[&id].surface.selection().clone();

    // 1. Oversized clipboard (> 1 MiB) -> rejected with OverLimit without silent prefix truncation.
    gallery.app.mock_clipboard.as_mut().unwrap().text =
        "a".repeat(code_inspector::MAX_PASTE_BYTES + 64);
    assert!(primary_key(&mut gallery, id, &mut ui, "v", false).consumed);
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );
    assert_eq!(gallery.app.editors[&id].surface.selection(), &sel_before);
    assert!(!is_modified_store(&ui));
    assert!(error_store(&ui).contains("1 MiB"));

    // 2. Failing clipboard read -> rejected cleanly without modifying selection.
    {
        let mock = gallery.app.mock_clipboard.as_mut().unwrap();
        mock.text.clear();
        mock.fail_read = true;
    }
    assert!(primary_key(&mut gallery, id, &mut ui, "v", false).consumed);
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );
    assert_eq!(gallery.app.editors[&id].surface.selection(), &sel_before);
    assert!(error_store(&ui).contains("Clipboard unavailable"));

    // 3. Multi-cursor expanded-byte budget rejection (clipboard < 1 MiB, cursors * len > 16 MiB).
    {
        let editor = gallery.app.editors.get_mut(&id).unwrap();
        let rope = editor.surface.rope();
        let mut ranges = Vec::new();
        for line in 0..20usize {
            if let Some(r) = rope.line_content_range(line) {
                let end = (r.start + 1).min(r.end);
                ranges.push(fret_editor::SelectionRange::new(r.start, end));
            }
        }
        assert_eq!(ranges.len(), 20);
        let multi = fret_editor::SelectionSet::from_ranges(ranges, 0, rope);
        let unchanged = fret_editor::ChangeSet::empty(rope.len_bytes());
        editor
            .surface
            .apply_change_set(&unchanged, multi, 0, Default::default())
            .unwrap();
    }
    let multi_sel = gallery.app.editors[&id].surface.selection().clone();
    {
        let mock = gallery.app.mock_clipboard.as_mut().unwrap();
        mock.fail_read = false;
        // 900 KiB < 1 MiB single-paste cap, but 20 * 900 KiB = 18 MiB > 16 MiB expanded cap.
        mock.text = "x".repeat(900 * 1024);
    }
    assert!(primary_key(&mut gallery, id, &mut ui, "v", false).consumed);
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );
    assert_eq!(gallery.app.editors[&id].surface.selection(), &multi_sel);
    assert!(!is_modified_store(&ui));
    assert!(error_store(&ui).contains("expanded size"));
    Ok(())
}

#[test]
fn code_preserves_unsaved_draft_and_undo_history_across_tab_switches_until_reset_or_destroy()
-> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let original = gallery.app.editors[&id].surface.rope().to_string();
    let line1 = gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .first_visual_line_rect(1, &mut gallery.text_cache)
        .unwrap();
    click(&mut gallery, id, &mut ui, [line1.x + 2., center(line1)[1]]);
    assert!(type_text(&mut gallery, id, &mut ui, "// draft-1\n").consumed);
    assert!(press_key(&mut gallery, id, &mut ui, KeyCode::Enter).consumed);
    assert!(type_text(&mut gallery, id, &mut ui, "// draft-2").consumed);
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    let edited = gallery.app.editors[&id].surface.rope().to_string();
    assert_ne!(edited, original);
    assert!(is_modified_store(&ui));

    // Switch to Preview, then Perf HUD -> viewport unmounts cleanly while draft stays parked.
    let tabs = verification::by_role_label(&ui, SemanticsRole::RadioGroup, "Story inspector")?;
    let preview_tab = verification::descendant_with_label(&ui, tabs, "Preview")?;
    click_node(&mut gallery, id, &mut ui, preview_tab, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert!(!gallery.app.editors.contains_key(&id));
    assert!(gallery.app.parked_editors.contains_key(&id));
    gallery
        .app
        .sync_custom_ime(id, &mut ui, &mut gallery.text_cache);
    assert!(ui.custom_ime().is_none());

    let perf_tab = verification::descendant_with_label(&ui, tabs, "Perf HUD")?;
    click_node(&mut gallery, id, &mut ui, perf_tab, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert!(!gallery.app.editors.contains_key(&id));
    assert!(gallery.app.parked_editors.contains_key(&id));

    // Switch back to Code -> unsaved buffer, Modified badge, and Undo/Redo history are intact!
    let code_tab = verification::descendant_with_label(&ui, tabs, "Code")?;
    click_node(&mut gallery, id, &mut ui, code_tab, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert!(gallery.app.editors.contains_key(&id));
    assert!(!gallery.app.parked_editors.contains_key(&id));
    assert_eq!(gallery.app.editors[&id].surface.rope().to_string(), edited);
    assert!(is_modified_store(&ui));
    verification::required(&ui, "story_code_modified")?;

    // Undo still works across the tab-switch boundary.
    let new_line = gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .first_visual_line_rect(1, &mut gallery.text_cache)
        .unwrap();
    click(
        &mut gallery,
        id,
        &mut ui,
        [new_line.x + 2., center(new_line)[1]],
    );
    assert!(primary_key(&mut gallery, id, &mut ui, "z", false).consumed);
    assert_ne!(gallery.app.editors[&id].surface.rope().to_string(), edited);
    assert!(primary_key(&mut gallery, id, &mut ui, "y", false).consumed);
    assert_eq!(gallery.app.editors[&id].surface.rope().to_string(), edited);

    // Reset clears the session so switching away does NOT keep a parked editor.
    let reset_btn = verification::by_label(&ui, "Reset")?;
    click_node(&mut gallery, id, &mut ui, reset_btn, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert_eq!(
        gallery.app.editors[&id].surface.rope().to_string(),
        original
    );
    assert!(!is_modified_store(&ui));

    let preview_tab = verification::descendant_with_label(&ui, tabs, "Preview")?;
    click_node(&mut gallery, id, &mut ui, preview_tab, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    assert!(!gallery.app.editors.contains_key(&id));
    assert!(!gallery.app.parked_editors.contains_key(&id));

    // Surface destruction cleans up both active and parked editors.
    let code_tab = verification::descendant_with_label(&ui, tabs, "Code")?;
    click_node(&mut gallery, id, &mut ui, code_tab, SCREEN)?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    gallery.app.on_surface_destroyed(id, &mut ui);
    assert!(!gallery.app.editors.contains_key(&id));
    assert!(!gallery.app.parked_editors.contains_key(&id));
    assert!(ui.custom_ime().is_none());
    Ok(())
}

#[test]
fn code_alt_click_jitter_preserves_multi_cursor_while_alt_drag_enters_column_mode() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    let (line_a, line_b, line_c) = {
        let surface = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
        let r1 = surface
            .first_visual_line_rect(1, &mut gallery.text_cache)
            .unwrap();
        let r3 = surface
            .first_visual_line_rect(3, &mut gallery.text_cache)
            .unwrap();
        let r6 = surface
            .first_visual_line_rect(6, &mut gallery.text_cache)
            .unwrap();
        (
            [r1.x + 8., center(r1)[1]],
            [r3.x + 8., center(r3)[1]],
            [r6.x + 60., center(r6)[1]],
        )
    };
    click(&mut gallery, id, &mut ui, line_a);
    assert_eq!(gallery.app.editors[&id].surface.selection().len(), 1);

    // Alt+Click with zero move and small 2px jitter must preserve the 2-cursor toggle.
    let alt = Modifiers {
        alt: true,
        ..Default::default()
    };
    ui.tree.set_input_modifiers(alt);
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Down(PointerButton::Primary),
        line_b,
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Move([0.0, 0.0]),
        line_b,
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Move([2.0, 1.5]),
        [line_b[0] + 2.0, line_b[1] + 1.5],
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Up(PointerButton::Primary),
        [line_b[0] + 2.0, line_b[1] + 1.5],
    );
    ui.tree.set_input_modifiers(Modifiers::default());
    assert_eq!(
        gallery.app.editors[&id].surface.selection().len(),
        2,
        "small jitter during Alt+Click must preserve multi-cursor toggle"
    );

    // Large Alt+Drag past drag slop enters column selection mode across multiple lines.
    ui.tree.set_input_modifiers(alt);
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Down(PointerButton::Primary),
        line_a,
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Move([line_c[0] - line_a[0], line_c[1] - line_a[1]]),
        line_c,
    );
    pointer(
        &mut gallery,
        id,
        &mut ui,
        PointerPhase::Up(PointerButton::Primary),
        line_c,
    );
    ui.tree.set_input_modifiers(Modifiers::default());
    assert!(
        gallery.app.editors[&id].surface.selection().len() >= 3,
        "Alt+Drag across lines must create multi-line column selection"
    );
    Ok(())
}

#[test]
fn code_narrow_viewport_and_2x_scale_wrap_toolbar_and_protect_status_bar() -> Result<()> {
    let (mut gallery, id, mut ui) = open_code()?;
    // Put editor into modified state + long multi-cursor selection + active error message.
    let line1 = gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .first_visual_line_rect(1, &mut gallery.text_cache)
        .unwrap();
    click(&mut gallery, id, &mut ui, [line1.x + 2., center(line1)[1]]);
    assert!(type_text(&mut gallery, id, &mut ui, "// modified\n").consumed);
    let field =
        verification::by_role_label(&ui, SemanticsRole::SearchBox, "Find regular expression")?;
    replace_text(&mut gallery, id, &mut ui, field, "[")?;
    // Create 12 cursors with long selections so status text is long.
    {
        let editor = gallery.app.editors.get_mut(&id).unwrap();
        let rope = editor.surface.rope();
        let mut ranges = Vec::new();
        for line in 0..12usize {
            if let Some(r) = rope.line_content_range(line) {
                ranges.push(fret_editor::SelectionRange::new(r.start, r.end));
            }
        }
        let multi = fret_editor::SelectionSet::from_ranges(ranges, 0, rope);
        let unchanged = fret_editor::ChangeSet::empty(rope.len_bytes());
        editor
            .surface
            .apply_change_set(&unchanged, multi, 0, Default::default())
            .unwrap();
    }

    let narrow = UiSurface::Offscreen {
        width: 560.0,
        height: 720.0,
        scale_factor: 1.0,
    };
    gallery.text_scale = 2.0;
    gallery.app.text_scale_override = Some(2.0);
    settle_headless(&mut gallery, id, &mut ui, narrow)?;

    let panel = verification::required(&ui, "story_code_panel")?;
    let panel_rect = ui.tree.visual_bounds(panel).ok_or("missing panel bounds")?;
    let toolbar = verification::required(&ui, "story_code_toolbar")?;
    let toolbar_rect = ui
        .tree
        .visual_bounds(toolbar)
        .ok_or("missing toolbar bounds")?;

    let search =
        verification::by_role_label(&ui, SemanticsRole::SearchBox, "Find regular expression")?;
    let prev = verification::by_label(&ui, "Previous")?;
    let next = verification::by_label(&ui, "Next")?;
    let reset = verification::by_label(&ui, "Reset")?;
    let copy = verification::by_label(&ui, "Copy source")?;
    let mut max_item_h = 0.0f32;
    for (name, node) in [
        ("Find regex", search),
        ("Previous", prev),
        ("Next", next),
        ("Reset", reset),
        ("Copy source", copy),
    ] {
        let r = ui
            .tree
            .visual_bounds(node)
            .ok_or_else(|| format!("missing bounds for {name}"))?;
        assert!(r.width > 0.0 && r.height > 0.0, "{name} collapsed: {r:?}");
        assert!(
            r.x >= panel_rect.x - 1.0 && r.x + r.width <= panel_rect.x + panel_rect.width + 1.0,
            "{name} overflowed narrow panel horizontally: {r:?} vs {panel_rect:?}"
        );
        max_item_h = max_item_h.max(r.height);
    }
    assert!(
        toolbar_rect.height > max_item_h * 1.4,
        "toolbar should wrap onto multiple rows at 560dp/2x: toolbar={toolbar_rect:?} item_h={max_item_h}"
    );

    let err_node = verification::required(&ui, "story_code_error")?;
    let pos_node = verification::required(&ui, "story_code_position")?;
    let fmt_node = verification::required(&ui, "story_code_format")?;
    let err_rect = ui
        .tree
        .visual_bounds(err_node)
        .ok_or("missing error rect")?;
    let pos_rect = ui.tree.visual_bounds(pos_node).ok_or("missing pos rect")?;
    let fmt_rect = ui.tree.visual_bounds(fmt_node).ok_or("missing fmt rect")?;
    for (name, r) in [
        ("story_code_error", err_rect),
        ("story_code_position", pos_rect),
        ("story_code_format", fmt_rect),
    ] {
        assert!(
            r.x >= panel_rect.x - 1.0 && r.x + r.width <= panel_rect.x + panel_rect.width + 1.0,
            "{name} overflowed panel at 560dp/2x: {r:?} vs {panel_rect:?}"
        );
    }
    assert!(
        err_rect.width >= 80.0,
        "code_error must not be crushed by long multi-cursor status: err={err_rect:?} pos={pos_rect:?} fmt={fmt_rect:?}"
    );
    assert!(
        pos_rect.height <= fmt_rect.height * 1.5 + 1.0,
        "story_code_position must stay single-line truncated: pos={pos_rect:?} fmt={fmt_rect:?}"
    );
    Ok(())
}

#[test]
fn code_windowed_accesskit_projection_and_semantic_actions_handle_edits_scroll_and_multibyte()
-> Result<()> {
    struct NoopHandler;
    impl accesskit_consumer::TreeChangeHandler for NoopHandler {
        fn node_added(&mut self, _node: &accesskit_consumer::NodeRef<'_>) {}
        fn node_updated(
            &mut self,
            _old_node: &accesskit_consumer::NodeRef<'_>,
            _new_node: &accesskit_consumer::NodeRef<'_>,
        ) {
        }
        fn focus_moved(
            &mut self,
            _old_node: Option<&accesskit_consumer::NodeRef<'_>>,
            _new_node: Option<&accesskit_consumer::NodeRef<'_>>,
        ) {
        }
        fn node_removed(&mut self, _node: &accesskit_consumer::NodeRef<'_>) {}
    }

    let (mut gallery, id, mut ui) = open_code()?;
    let editor_node = gallery.app.editors[&id].node;
    let tree_id = ui.accessibility_tree_id();
    let mut bridge = fret_host::a11y::Accessibility::default();
    bridge.set_active(true);

    let publish_into = |bridge: &mut fret_host::a11y::Accessibility,
                        gallery: &mut HeadlessGallery,
                        ui: &HostedSurface,
                        consumer: &mut Option<accesskit_consumer::Tree>|
     -> Vec<accesskit::TreeUpdate> {
        let surface_tree_id = ui.accessibility_tree_id();
        bridge.begin_custom_text_publish(&ui.tree, ui.root, surface_tree_id);
        gallery
            .app
            .publish_custom_text_a11y(id, ui, &mut gallery.text_cache, bridge);
        bridge.finish_custom_text_publish();
        let updates = bridge.update(
            &ui.tree,
            ui.root,
            &mut gallery.text_cache,
            fret_host::a11y::GraftTarget {
                tree_id: surface_tree_id,
                scale: 1.0,
            },
        );
        assert!(
            updates
                .iter()
                .filter(|u| u.tree_id == surface_tree_id)
                .count()
                <= 1
        );
        for update in &updates {
            if let Some(tree) = consumer.as_mut() {
                tree.update_and_process_changes(update.clone(), &mut NoopHandler);
            } else {
                *consumer = Some(accesskit_consumer::Tree::new(update.clone(), true));
            }
        }
        updates
    };

    let mut consumer = None;
    let initial = publish_into(&mut bridge, &mut gallery, &ui, &mut consumer);
    assert!(!initial.is_empty());
    let target_id = bridge
        .published_id(editor_node)
        .ok_or("editor must have published AccessKit id")?;
    {
        let tree = consumer.as_ref().ok_or("missing consumer tree")?;
        let state = tree.state();
        let node = state
            .node_by_tree_local_id(target_id, tree_id)
            .ok_or("missing editor node")?;
        assert_eq!(node.role(), accesskit::Role::MultilineTextInput);
        assert_eq!(
            node.label().as_deref(),
            Some("Editable story source sandbox")
        );
        assert!(node.data().supports_action(accesskit::Action::Focus));
        assert!(
            node.data()
                .supports_action(accesskit::Action::SetTextSelection)
        );
        assert!(
            node.data()
                .supports_action(accesskit::Action::ReplaceSelectedText)
        );
        assert!(!node.data().supports_action(accesskit::Action::SetValue));
        let children: Vec<_> = node.children().collect();
        assert!(
            !children.is_empty(),
            "editor must publish windowed TextRun children"
        );
        assert!(children.iter().all(|c| {
            let local_id = state.locate_node(c.id()).map(|(id, _)| id.0).unwrap_or(0);
            c.role() == accesskit::Role::TextRun && local_id >= 0xC000_0000_0000_0000
        }));
        assert!(node.raw_text_selection().is_some());
    }

    assert!(publish_into(&mut bridge, &mut gallery, &ui, &mut consumer).is_empty());
    // Action::Focus focuses the editor node.
    assert!(ui.accessibility_action(
        id,
        gallery.app.as_mut(),
        &bridge,
        accesskit::ActionRequest {
            action: accesskit::Action::Focus,
            target_tree: tree_id,
            target_node: target_id,
            data: None,
        },
    ));
    assert_eq!(
        ui.tree.focused_for_seat(fret_core::SeatId::PRIMARY),
        Some(editor_node)
    );

    // A partial publication cannot authorize replacing an entire document.
    let before = gallery.app.editors[&id].current_source();
    assert!(!ui.accessibility_action(
        id,
        gallery.app.as_mut(),
        &bridge,
        accesskit::ActionRequest {
            action: accesskit::Action::SetValue,
            target_tree: tree_id,
            target_node: target_id,
            data: Some(accesskit::ActionData::Value("rejected".into())),
        }
    ));
    assert_eq!(gallery.app.editors[&id].current_source(), before);
    primary_key(&mut gallery, id, &mut ui, "a", false);
    assert_eq!(
        gallery.app.editors[&id]
            .surface
            .selection()
            .primary()
            .range(),
        0..before.len()
    );
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    publish_into(&mut bridge, &mut gallery, &ui, &mut consumer);
    let target_id = bridge.published_id(editor_node).unwrap();
    let mut multibyte = String::from("第一行 🚀 alpha\n第二行 ✨ beta\n第三行 γ\n");
    for line in 4..=80 {
        use std::fmt::Write;
        let _ = writeln!(multibyte, "// line-{line:03} 内容");
    }
    assert!(ui.accessibility_action(
        id,
        gallery.app.as_mut(),
        &bridge,
        accesskit::ActionRequest {
            action: accesskit::Action::ReplaceSelectedText,
            target_tree: tree_id,
            target_node: target_id,
            data: Some(accesskit::ActionData::Value(multibyte.clone().into())),
        },
    ));
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    publish_into(&mut bridge, &mut gallery, &ui, &mut consumer);

    let target_id = bridge.published_id(editor_node).unwrap();
    let first_run_id = {
        let tree = consumer.as_ref().unwrap();
        let state = tree.state();
        let node = state.node_by_tree_local_id(target_id, tree_id).unwrap();
        let first_run = node.children().next().ok_or("missing first run")?;
        assert_eq!(first_run.value().as_deref(), Some("第一行 🚀 alpha"));
        state
            .locate_node(first_run.id())
            .ok_or("missing local run id")?
            .0
    };

    // Action::SetTextSelection selects the 4-byte emoji "🚀" (grapheme index 4..5 in "第一行 🚀 alpha").
    assert!(ui.accessibility_action(
        id,
        gallery.app.as_mut(),
        &bridge,
        accesskit::ActionRequest {
            action: accesskit::Action::SetTextSelection,
            target_tree: tree_id,
            target_node: first_run_id,
            data: Some(accesskit::ActionData::SetTextSelection(
                accesskit::TextSelection {
                    anchor: accesskit::TextPosition {
                        node: first_run_id,
                        character_index: 4,
                    },
                    focus: accesskit::TextPosition {
                        node: first_run_id,
                        character_index: 5,
                    },
                },
            )),
        },
    ));
    {
        let surface = &gallery.app.editors[&id].surface;
        let sel = surface.selection().primary();
        assert_eq!(
            surface.rope().slice(sel.from()..sel.to())?.to_string(),
            "🚀"
        );
    }

    publish_into(&mut bridge, &mut gallery, &ui, &mut consumer);
    let target_id = bridge.published_id(editor_node).unwrap();
    // Action::ReplaceSelectedText replaces the selected emoji cleanly.
    assert!(ui.accessibility_action(
        id,
        gallery.app.as_mut(),
        &bridge,
        accesskit::ActionRequest {
            action: accesskit::Action::ReplaceSelectedText,
            target_tree: tree_id,
            target_node: target_id,
            data: Some(accesskit::ActionData::Value("🎉".into())),
        },
    ));
    assert_eq!(
        gallery.app.editors[&id]
            .surface
            .rope()
            .line_text(0)
            .as_deref(),
        Some("第一行 🎉 alpha")
    );
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    publish_into(&mut bridge, &mut gallery, &ui, &mut consumer);
    let target_id = bridge.published_id(editor_node).unwrap();
    {
        let tree = consumer.as_ref().unwrap();
        let node = tree
            .state()
            .node_by_tree_local_id(target_id, tree_id)
            .unwrap();
        let first_run = node.children().next().unwrap();
        assert_eq!(first_run.value().as_deref(), Some("第一行 🎉 alpha"));
    }

    let prior_runs: Vec<_> = {
        let state = consumer.as_ref().unwrap().state();
        state
            .node_by_tree_local_id(target_id, tree_id)
            .unwrap()
            .children()
            .map(|child| state.locate_node(child.id()).unwrap().0)
            .collect()
    };
    // Scrolling updates the windowed TextRun projection incrementally without breaking the consumer tree.
    gallery
        .app
        .editors
        .get_mut(&id)
        .unwrap()
        .surface
        .scroll_by(0.0, 520.0);
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    let scroll_updates = publish_into(&mut bridge, &mut gallery, &ui, &mut consumer);
    assert!(!scroll_updates.is_empty());
    let target_id = bridge.published_id(editor_node).unwrap();
    let tree = consumer.as_ref().unwrap();
    let node = tree
        .state()
        .node_by_tree_local_id(target_id, tree_id)
        .unwrap();
    let retained = node
        .children()
        .map(|child| tree.state().locate_node(child.id()).unwrap().0)
        .find(|run| prior_runs.contains(run))
        .ok_or("scroll must retain a visible text run")?;
    let before = gallery.app.editors[&id].surface.rope().to_string();
    for action in [
        accesskit::Action::ReplaceSelectedText,
        accesskit::Action::SetValue,
    ] {
        assert!(!ui.accessibility_action(
            id,
            gallery.app.as_mut(),
            &bridge,
            accesskit::ActionRequest {
                action,
                target_tree: tree_id,
                target_node: retained,
                data: Some(accesskit::ActionData::Value("late".into())),
            }
        ));
        assert_eq!(gallery.app.editors[&id].surface.rope().to_string(), before);
    }
    let run_texts: Vec<String> = node.children().filter_map(|child| child.value()).collect();
    assert!(
        run_texts.iter().any(|t| t.contains("line-0")),
        "scrolled window must publish lower lines: {run_texts:?}"
    );
    Ok(())
}

#[test]
fn code_typing_paste_and_cut_preserve_intent_and_undo_at_each_cursor_count() -> Result<()> {
    use fret_core::text::{BeforeInputDecision, BeforeInputKind};
    use fret_editor::{SelectionRange, SelectionSet};
    use std::sync::{Arc, Mutex};
    for count in [1, 2] {
        let (mut gallery, id, mut ui) = open_code()?;
        let editor = gallery.app.editors.get_mut(&id).unwrap();
        let line = editor
            .surface
            .first_visual_line_rect(1, &mut gallery.text_cache)
            .unwrap();
        click(&mut gallery, id, &mut ui, [line.x + 2., center(line)[1]]);
        let editor = gallery.app.editors.get_mut(&id).unwrap();
        let view = &mut editor.surface;
        let original = view.rope().to_string();
        let starts: Vec<_> = (0..count)
            .map(|i| view.rope().line_content_range(i).unwrap().start)
            .collect();
        view.set_selection(SelectionSet::from_ranges(
            starts.iter().copied().map(SelectionRange::caret),
            0,
            view.rope(),
        ));
        let log = Arc::new(Mutex::new(Vec::new()));
        let record = log.clone();
        view.set_before_input_hook(move |ev| {
            record.lock().unwrap().push(ev.kind());
            BeforeInputDecision::Accept
        });
        editor.sync_custom_ime(&mut ui, &mut gallery.text_cache);
        for c in ["x", "y"] {
            assert!(
                send_key(
                    &mut gallery,
                    id,
                    &mut ui,
                    KeyCode::Character(c.into()),
                    Modifiers::default()
                )
                .accepts_text
            );
            assert!(type_text(&mut gallery, id, &mut ui, c).consumed);
        }
        let typed = gallery.app.editors[&id].surface.rope().to_string();
        assert_eq!(typed.len(), original.len() + count * 2);
        gallery.app.mock_clipboard.as_mut().unwrap().text = "!".into();
        assert!(primary_key(&mut gallery, id, &mut ui, "v", false).consumed);
        assert_eq!(
            gallery.app.editors[&id].surface.rope().len_bytes(),
            typed.len() + count
        );
        for expected in [&typed, &original] {
            assert!(primary_key(&mut gallery, id, &mut ui, "z", false).consumed);
            assert_eq!(
                &gallery.app.editors[&id].surface.rope().to_string(),
                expected
            );
        }
        let view = &mut gallery.app.editors.get_mut(&id).unwrap().surface;
        view.set_selection(SelectionSet::from_ranges(
            starts.iter().map(|&s| SelectionRange::new(s, s + 1)),
            0,
            view.rope(),
        ));
        assert!(primary_key(&mut gallery, id, &mut ui, "x", false).consumed);
        assert_eq!(
            gallery.app.editors[&id].surface.rope().len_bytes(),
            original.len() - count
        );
        assert!(primary_key(&mut gallery, id, &mut ui, "z", false).consumed);
        assert_eq!(
            gallery.app.editors[&id].surface.rope().to_string(),
            original
        );
        assert_eq!(
            *log.lock().unwrap(),
            [
                BeforeInputKind::InsertText,
                BeforeInputKind::InsertText,
                BeforeInputKind::InsertPaste,
                BeforeInputKind::DeleteByCut
            ]
        );
    }
    Ok(())
}
