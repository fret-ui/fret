use super::*;
use fret_core::PseudoState;

pub(super) const SCREEN: UiSurface = UiSurface::Offscreen {
    width: 1440.,
    height: 860.,
    scale_factor: 1.,
};

fn hover_divider(gallery: &mut HeadlessGallery, ui: &mut HostedSurface) -> Result<NodeId> {
    let header = verification::by_role_label(ui, SemanticsRole::ColumnHeader, "Export")?;
    let clip = ui.tree.parent(header).ok_or("missing Export clip")?;
    let divider = find_node_by_key(&ui.tree, clip, "data_table_resize")
        .ok_or("missing Export resize handle")?;
    let r = ui
        .tree
        .visual_bounds(divider)
        .ok_or("missing handle geometry")?;
    let point = [r.x + r.width / 2., r.y + r.height / 2.];
    dispatch_gallery_event(
        gallery,
        APP_SURFACE,
        ui,
        PointerPhase::Move([0., 0.]).at(PointerId::Mouse, point),
    );
    step_headless(gallery, APP_SURFACE, ui, SCREEN)?;
    if !ui.tree.pseudo_state(divider).contains(PseudoState::HOVERED) {
        return Err(format!("resize handle missed pointer at {point:?}").into());
    }
    Ok(divider)
}

fn export_row(ui: &HostedSurface, name: &str) -> Result<NodeId> {
    let label = verification::text_node(ui, name)?;
    std::iter::successors(ui.tree.parent(label), |&n| ui.tree.parent(n))
        .find(|&n| {
            ui.tree
                .semantic_node(n)
                .is_some_and(|s| s.role == SemanticsRole::Row)
        })
        .ok_or_else(|| format!("missing row for {name}").into())
}

fn hover_draft(gallery: &mut HeadlessGallery, ui: &mut HostedSurface) -> Result<()> {
    let draft = verification::text_node(ui, "Draft.jpeg")?;
    let r = ui
        .tree
        .visual_bounds(draft)
        .ok_or("missing Draft geometry")?;
    let point = [r.x + r.width / 2., r.y + r.height / 2.];
    dispatch_gallery_event(
        gallery,
        APP_SURFACE,
        ui,
        PointerPhase::Move([0.; 2]).at(PointerId::Mouse, point),
    );
    step_headless(gallery, APP_SURFACE, ui, SCREEN)
}

fn contrast([r, g, b]: [u8; 3], other: [u8; 3]) -> f32 {
    let luma = |r, g, b| {
        let color = fret_render::Color::from_srgb8(r, g, b, 255);
        0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b + 0.05
    };
    let a = luma(r, g, b);
    let b = luma(other[0], other[1], other[2]);
    a.max(b) / a.min(b)
}

fn verify_pixels(ui: &HostedSurface, theme: GalleryTheme, page: &str, pixels: &[u8]) -> Result<()> {
    let tree = &ui.tree;
    let width = SCREEN.logical_size().0 as usize;
    let pixel = |x: f32, y: f32| -> [u8; 3] {
        let i = 4 * (y as usize * width + x as usize);
        pixels[i..i + 3].try_into().unwrap()
    };
    let check = |label: &str, a, b, minimum| -> Result<()> {
        let ratio = contrast(a, b);
        println!("{theme:?} {label} {a:?} vs {b:?} {ratio:.3}");
        if ratio < minimum {
            return Err(format!(
                "{theme:?} {label} contrast {ratio:.3} below {minimum} ({a:?} vs {b:?})"
            )
            .into());
        }
        Ok(())
    };
    match page {
        "Workspace" => {
            let switch = verification::by_role_label(ui, SemanticsRole::Switch, "Auto-save")?;
            if !tree.pseudo_state(switch).contains(PseudoState::CHECKED) {
                return Err("Auto-save is off".into());
            }
            let track =
                find_node_by_key(tree, switch, "switch_track").ok_or("missing Auto-save track")?;
            let r = tree.visual_bounds(track).ok_or("missing track geometry")?;
            let y = r.y + r.height / 2.;
            check(
                "frame-0 Auto-save",
                pixel(r.x + 8., y),
                pixel(r.x - 8., y),
                4.5,
            )?;
        }
        "Collections" | "Collections-resize-hover" => {
            let selected = export_row(ui, "Review.png")?;
            let other = export_row(ui, "Draft.jpeg")?;
            if !tree.pseudo_state(selected).contains(PseudoState::SELECTED)
                || tree.pseudo_state(other).contains(PseudoState::SELECTED)
            {
                return Err("expected Review selected and Draft unselected".into());
            }
            let a = tree
                .visual_bounds(selected)
                .ok_or("missing selected bounds")?;
            let b = tree
                .visual_bounds(other)
                .ok_or("missing unselected bounds")?;
            let mid = |r: fret_render::Rect| pixel(r.x + 6., r.y + r.height / 2.);
            if page == "Collections" && theme == GalleryTheme::HighContrast {
                if !tree.pseudo_state(other).contains(PseudoState::HOVERED) {
                    return Err("missing adjacent hover".into());
                }
                check("HC selection beside hover", mid(a), mid(b), 1.06)?;
            } else {
                check("selection", mid(a), mid(b), 1.06)?;
            }
            if theme == GalleryTheme::HighContrast {
                let edge = |r: fret_render::Rect| pixel(r.x.round(), r.y + r.height / 2.);
                check("HC selection stroke", edge(a), mid(a), 7.)?;
                if edge(b) != mid(b) {
                    return Err("unselected row has a stroke".into());
                }
            }
            if page == "Collections-resize-hover" {
                let divider = find_nodes_by_key(tree, ui.root, "data_table_resize")
                    .into_iter()
                    .find(|&id| tree.pseudo_state(id).contains(PseudoState::HOVERED))
                    .ok_or("no hovered divider")?;
                let pill = find_node_by_key(tree, divider, "data_table_resize_indicator")
                    .ok_or("no indicator")?;
                let hit = tree.visual_bounds(divider).ok_or("no hit bounds")?;
                let mark = tree.visual_bounds(pill).ok_or("no indicator bounds")?;
                let y = mark.y + mark.height / 2.;
                let x = mark.x.round();
                let header = pixel(hit.x - 3., y);
                for dx in [0., 1.] {
                    check("resize pill", pixel(x + dx, y), header, 1.5)?;
                }
                for dx in [-3., -2., -1., 2., 3., 4.] {
                    let actual = pixel(x + dx, y);
                    if actual.iter().zip(header).any(|(&a, b)| a.abs_diff(b) > 1) {
                        return Err(format!(
                            "{theme:?} painted resize hit strip at {dx}: {actual:?} vs {header:?}"
                        )
                        .into());
                    }
                }
            }
        }
        _ => (),
    }
    Ok(())
}

pub(super) fn run(dir: Option<&Path>) -> Result<()> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))?;
    let info = adapter.get_info();
    if info.device_type == wgpu::DeviceType::Cpu {
        return Err("gallery captures require a hardware GPU".into());
    }
    println!("gallery GPU {} ({:?})", info.name, info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = fret_wgpu::WgpuUiRenderer::new(&device, &adapter)?;
    renderer.set_max_new_glyphs_per_frame(std::num::NonZeroU32::MAX);
    for theme in [
        GalleryTheme::Dark,
        GalleryTheme::Light,
        GalleryTheme::HighContrast,
    ] {
        let (mut gallery, [(_, mut ui), ..]) = HeadlessGallery::with_theme(theme)?;
        // Save the first Workspace paint. A settling frame would hide attach-time flashes.
        advance_headless(&mut gallery, APP_SURFACE, &mut ui, SCREEN, Duration::ZERO)?;
        find_node_by_key(&ui.tree, ui.root, "showcase_bar").ok_or("missing ShowcaseBar")?;
        for page in [
            "Workspace",
            "Craft",
            "Collections",
            "Collections-resize-hover",
        ] {
            match page {
                "Workspace" => (),
                "Collections" if theme == GalleryTheme::HighContrast => {
                    select_page(&mut gallery, &mut ui, SCREEN, page)?;
                    hover_draft(&mut gallery, &mut ui)?;
                }
                "Collections-resize-hover" => {
                    hover_divider(&mut gallery, &mut ui)?;
                }
                _ => select_page(&mut gallery, &mut ui, SCREEN, page)?,
            }
            let suffix = if theme == GalleryTheme::HighContrast {
                "hc"
            } else {
                theme.name()
            };
            let name = format!("gallery-{}-{suffix}.png", page.to_lowercase());
            let (stats, missing, pixels) = render_frame(
                &device,
                &queue,
                &mut renderer,
                &ui,
                &gallery.text_cache,
                SCREEN,
            )?;
            if let Some(dir) = dir {
                save_png(&dir.join(&name), SCREEN, &pixels)?;
            }
            println!(
                "{name} draw_calls={} deferred_glyphs={} missing_glyphs={missing}",
                stats.draw_calls, stats.deferred_glyph_rasters
            );
            if missing != 0 || stats.deferred_glyph_rasters != 0 {
                return Err(format!("incomplete glyphs in {name}").into());
            }
            verify_pixels(&ui, theme, page, &pixels)?;
        }
    }
    Ok(())
}

#[test]
fn hosted_table_text_and_resize_geometry_follow_the_skin() -> Result<()> {
    let (mut gallery, [(id, mut ui), ..]) = HeadlessGallery::new()?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    select_page(&mut gallery, &mut ui, SCREEN, "Collections")?;
    for theme in [
        GalleryTheme::Dark,
        GalleryTheme::Light,
        GalleryTheme::HighContrast,
    ] {
        gallery.app.theme = theme;
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        for (_, name, status) in collections::EXPORTS {
            for ((_, heading), value) in collections::EXPORT_COLUMNS.into_iter().zip([name, status])
            {
                let header =
                    verification::by_role_label(&ui, SemanticsRole::ColumnHeader, heading)?;
                let cell = verification::text_node(&ui, value)?;
                let x = |node| ui.tree.content_bounds(node).unwrap().x;
                assert!(
                    (x(header) - x(cell)).abs() <= 0.5,
                    "{heading} at {} vs {value} at {}",
                    x(header),
                    x(cell)
                );
            }
        }
        hover_draft(&mut gallery, &mut ui)?;
        let row = export_row(&ui, "Draft.jpeg")?;
        assert!(ui.tree.pseudo_state(row).contains(PseudoState::HOVERED));
        let probe = gallery.app.mounts[&id]
            .named_node("collection_hover_style")
            .unwrap();
        let hover = ui.tree.style(probe).unwrap().background;
        assert_eq!(ui.tree.style(row).unwrap().background, hover);
        let review = export_row(&ui, "Review.png")?;
        let has_stroke = |ui: &HostedSurface, row| {
            ui.tree
                .style(row)
                .unwrap()
                .decoration
                .is_some_and(|d| d.shadows.iter().any(|s| s.inset() && s.spread() == 1.))
        };
        assert_eq!(has_stroke(&ui, review), theme == GalleryTheme::HighContrast);
        assert!(!has_stroke(&ui, row));
        let pills = find_nodes_by_key(&ui.tree, ui.root, "data_table_resize_indicator");
        assert_eq!(pills.len(), collections::EXPORT_COLUMNS.len());
        for pill in pills {
            assert!(
                ui.tree.style(pill).unwrap().background.a > 0.,
                "resize divider hairline must stay visibly discoverable at rest"
            );
            let rest_mark = ui.tree.visual_bounds(pill).unwrap();
            if theme == GalleryTheme::HighContrast {
                assert!(rest_mark.width >= 1.5 && rest_mark.width <= 2.5);
            } else {
                assert!(rest_mark.width > 0. && rest_mark.width <= 1.5);
            }
        }
        let divider = hover_divider(&mut gallery, &mut ui)?;
        assert_ne!(ui.tree.style(row).unwrap().background, hover);
        let pill = find_node_by_key(&ui.tree, divider, "data_table_resize_indicator").unwrap();
        let hit = ui.tree.visual_bounds(divider).unwrap();
        let mark = ui.tree.visual_bounds(pill).unwrap();
        assert!(hit.width >= 10. && mark.width >= 1.5 && mark.width <= 2.5);
        assert!((hit.x + hit.width / 2. - mark.x - mark.width / 2.).abs() <= 0.5);
        assert_eq!(ui.tree.style(divider).unwrap().background.a, 0.);
        assert!(ui.tree.style(pill).unwrap().background.a > 0.);
        if theme == GalleryTheme::HighContrast {
            click_node(&mut gallery, id, &mut ui, row, SCREEN)?;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            assert!(!has_stroke(&ui, review));
            assert!(has_stroke(&ui, row));
            gallery.app.theme = GalleryTheme::Dark;
            step_headless(&mut gallery, id, &mut ui, SCREEN)?;
            assert!(!has_stroke(&ui, row));
        }
    }
    Ok(())
}

#[test]
fn segmented_control_selection_pill_matches_segment_bounds_after_click() -> Result<()> {
    for scale in [1.0_f32, 1.5, 2.0] {
        let screen = UiSurface::Offscreen {
            width: 1440.,
            height: 860.,
            scale_factor: scale,
        };
        let (mut gallery, [(id, mut ui), ..]) = HeadlessGallery::with_theme(GalleryTheme::Dark)?;
        step_headless(&mut gallery, id, &mut ui, screen)?;
        let group = verification::by_role_label(&ui, SemanticsRole::RadioGroup, "Preview view")?;
        let history = ui
            .tree
            .children(group)
            .iter()
            .copied()
            .find(|&n| {
                ui.tree
                    .semantic_node(n)
                    .is_some_and(|s| s.label.as_deref() == Some("History"))
            })
            .ok_or("missing History segment")?;
        click_node(&mut gallery, id, &mut ui, history, screen)?;
        for _ in 0..8 {
            advance_headless(&mut gallery, id, &mut ui, screen, Duration::from_millis(40))?;
        }
        let seg_bounds = ui.tree.visual_bounds(history).ok_or("missing seg bounds")?;
        let pill = find_node_by_key(&ui.tree, history, "segment_selection")
            .ok_or("missing segment_selection")?;
        let pill_bounds = ui.tree.visual_bounds(pill).ok_or("missing pill bounds")?;
        let seg_style = ui.tree.style(history).unwrap();
        let pill_style = ui.tree.style(pill).unwrap();
        assert_eq!(
            seg_style.border_color.a, 0.0,
            "scale={scale}: segment must not draw a second border alongside segment_selection"
        );
        assert!(
            pill_style.border_color.a > 0.0,
            "scale={scale}: active segment_selection pill must draw the single border"
        );
        assert!(
            (seg_bounds.x - pill_bounds.x).abs() <= 0.5
                && (seg_bounds.y - pill_bounds.y).abs() <= 0.5
                && (seg_bounds.width - pill_bounds.width).abs() <= 0.5
                && (seg_bounds.height - pill_bounds.height).abs() <= 0.5,
            "scale={scale}: segment_selection pill {pill_bounds:?} diverged from segment {seg_bounds:?}"
        );
    }
    Ok(())
}
