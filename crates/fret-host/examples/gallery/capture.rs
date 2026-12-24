use super::*;
use fret_core::PseudoState;

const SCREEN: UiSurface = UiSurface::Offscreen {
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

pub(super) fn run(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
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
    for theme in [GalleryTheme::Dark, GalleryTheme::Light] {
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
                "Collections-resize-hover" if theme == GalleryTheme::Light => continue,
                "Collections-resize-hover" => {
                    hover_divider(&mut gallery, &mut ui)?;
                }
                _ => select_page(&mut gallery, &mut ui, SCREEN, page)?,
            }
            let path = dir.join(format!(
                "gallery-{}-{}.png",
                page.to_lowercase(),
                theme.name()
            ));
            let (stats, missing) = render_png(
                &device,
                &queue,
                &mut renderer,
                &ui,
                &gallery.text_cache,
                SCREEN,
                &path,
            )?;
            println!(
                "{} draw_calls={} deferred_glyphs={} missing_glyphs={missing}",
                path.display(),
                stats.draw_calls,
                stats.deferred_glyph_rasters
            );
            if missing != 0 || stats.deferred_glyph_rasters != 0 {
                return Err(format!("incomplete glyphs in {}", path.display()).into());
            }
        }
    }
    Ok(())
}

#[test]
fn hosted_table_text_and_resize_geometry_follow_the_skin() -> Result<()> {
    let (mut gallery, [(id, mut ui), ..]) = HeadlessGallery::new()?;
    step_headless(&mut gallery, id, &mut ui, SCREEN)?;
    select_page(&mut gallery, &mut ui, SCREEN, "Collections")?;
    for theme in [GalleryTheme::Dark, GalleryTheme::Light] {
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
        let draft = verification::text_node(&ui, "Draft.jpeg")?;
        let r = ui.tree.visual_bounds(draft).unwrap();
        let point = [r.x + r.width / 2., r.y + r.height / 2.];
        dispatch_gallery_event(
            &mut gallery,
            id,
            &mut ui,
            PointerPhase::Move([0.; 2]).at(PointerId::Mouse, point),
        );
        step_headless(&mut gallery, id, &mut ui, SCREEN)?;
        let row = std::iter::successors(ui.tree.parent(draft), |&n| ui.tree.parent(n))
            .find(|&n| {
                ui.tree
                    .semantic_node(n)
                    .is_some_and(|s| s.role == SemanticsRole::Row)
            })
            .ok_or("missing Draft row")?;
        assert!(ui.tree.pseudo_state(row).contains(PseudoState::HOVERED));
        let probe = gallery.app.mounts[&id]
            .named_node("collection_hover_style")
            .unwrap();
        let hover = ui.tree.style(probe).unwrap().background;
        assert_eq!(ui.tree.style(row).unwrap().background, hover);
        let pills = find_nodes_by_key(&ui.tree, ui.root, "data_table_resize_indicator");
        assert_eq!(pills.len(), collections::EXPORT_COLUMNS.len());
        for pill in pills {
            assert_eq!(ui.tree.style(pill).unwrap().background.a, 0.);
        }
        let divider = hover_divider(&mut gallery, &mut ui)?;
        assert_ne!(ui.tree.style(row).unwrap().background, hover);
        let pill = find_node_by_key(&ui.tree, divider, "data_table_resize_indicator").unwrap();
        let hit = ui.tree.visual_bounds(divider).unwrap();
        let mark = ui.tree.visual_bounds(pill).unwrap();
        assert!(hit.width >= 8. && mark.width > 0. && mark.width <= 2.5);
        assert!((hit.x + hit.width / 2. - mark.x - mark.width / 2.).abs() <= 0.5);
        assert_eq!(ui.tree.style(divider).unwrap().background.a, 0.);
        assert!(ui.tree.style(pill).unwrap().background.a > 0.);
    }
    Ok(())
}
