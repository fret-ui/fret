#[cfg(feature = "backend-cpu")]
use super::composition::paint_dock_window;
use super::dock::{resolve_dock_focus_target, update_overlay_modal_return_surface};
#[cfg(feature = "backend-wgpu")]
use super::present_wgpu::{WindowDraw, WindowEncoder, sync_gpu_uploads};
use super::*;
use fret_core::{
    GamepadRepeatSettings, InputEvent, NavDirection, NodeKind, NodeStyle, SeatId, UiTree,
};

#[cfg(feature = "backend-cpu")]
#[test]
fn dock_card_damage_matches_cold_capture_after_each_visual_change() {
    use super::super::dock_damage::DockDamage;
    use crate::session::{
        DockChromeTheme, DockHeaderActionVisual, DockTabDecoration, HeaderActionId,
        HeaderActionSlot, HostConfig, SurfaceCoordinates,
    };
    use dockspace::{DockLayout, DockNode, EdgeInsets, ItemId};
    use fret_cpu::{CpuTarget, CpuUiRenderer};
    use fret_render::{Color, Icon, IconPath, IconStyle};

    const SIZE: [u32; 2] = [420, 144];
    let coordinates = SurfaceCoordinates::new(SIZE, 1., 1.);
    let mapping = coordinates.mapping();
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut host = HostSession::new(HostConfig::default(), ui);
    host.text_cache_mut()
        .register_font_bytes(ttf_noto_sans::REGULAR);
    let pane = SurfaceId::ROOT;
    let item = ItemId::try_new(pane.0).unwrap();
    host.set_dockspace(DockLayout::single(DockNode::tabs([item])))
        .unwrap();
    let mut config = host.dock_layout_config().unwrap().clone();
    config.surface_padding = EdgeInsets::uniform(6.);
    host.set_dock_layout_config(config).unwrap();
    let mut palette = DockChromeTheme::dark();
    palette.group_corner_radius = 6.;
    palette.group_border = Some(Color::WHITE);
    palette.canvas_backdrop = Some(Color::BLACK);
    let action = HeaderActionId::Pin;
    host.set_dock_header_actions(
        host.dock_tabs_node(pane).unwrap(),
        &[],
        &[HeaderActionSlot::new(action, 28., 1)],
    )
    .unwrap();
    let icon = |path: &'static str| Icon::new([IconPath::new(path, IconStyle::Fill)]);
    let first = icon("M2 2H22V22H2Z");
    let second = icon("M12 2L22 22H2Z");
    let mut tab = DockTabDecoration::default().with_icon(Some(first.clone()));
    let mut damage = DockDamage::default();
    let mut renderer = CpuUiRenderer::new();
    let [width, height] = SIZE;
    let mut pixels = vec![0; (width * height * 4) as usize];
    for frame in 0..9 {
        match frame {
            1 => tab = tab.with_dirty(true),
            2 => tab = tab.with_icon(Some(second.clone())),
            3 => host.set_dock_header_action_visual(
                action,
                DockHeaderActionVisual::default().with_icon(Some(first.clone())),
            ),
            4 => palette.group_border = Some(Color::from_srgb8(130, 150, 170, 255)),
            5 => tab = tab.with_dirty(false),
            6 => palette.group_corner_radius = 12.,
            7 => palette.canvas_backdrop = Some(Color::from_srgb8(30, 31, 35, 255)),
            _ => {}
        }
        host.set_dock_chrome(Some(palette), Default::default())
            .unwrap();
        host.set_dock_tab_decoration(pane, tab.clone()).unwrap();
        let cold = host.capture_dock_composite(&mut (), coordinates).unwrap();
        let dock = host.dock.as_mut().unwrap();
        let solved = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        let mut list = DrawList::new();
        list.set_font_scope(host.text.font_scope());
        damage.begin(true, list.font_scope());
        // Reuse the captured pane list so only the host chrome can dirty pixels.
        compose_surface(&mut list, mapping, |list| {
            paint_dock_window(
                &solved,
                &mut Painter::new(
                    list,
                    &mut host.text,
                    &mut dock.titles,
                    solved.strips(),
                    Some(solved.layout()),
                    1.,
                    palette,
                    |placement, list: &mut DrawList, _: &mut TextLayoutCache| {
                        compose_pane(list, &host.surfaces[&pane].0.list, placement, |slot| slot)
                    },
                )
                .with_chrome_damage(Some(damage.chrome())),
            )
        })
        .unwrap();
        let region = damage.finish(mapping);
        let stats = renderer
            .render(
                &list,
                CpuTarget::new(
                    &mut pixels,
                    width,
                    height,
                    width as usize * 4,
                    Default::default(),
                    1.,
                ),
                region,
                &host.text,
            )
            .unwrap();
        if (1..=6).contains(&frame) {
            assert!(
                (1..(width * height) as usize).contains(&stats.pixels_touched),
                "frame {frame}: {region:?}"
            );
        } else if frame == 8 {
            assert!(region.is_empty());
        }
        assert!(
            pixels == cold.rgba(),
            "frame {frame}, first differing byte {:?}",
            pixels.iter().zip(cold.rgba()).position(|(a, b)| a != b)
        );
        damage.commit();
    }
}

#[test]
fn redraw_cancels_a_failed_acquisition_but_not_a_pending_native_release() {
    use super::super::input::{apply_input_lock, failed_lock_acquisition};

    let tree = UiTree::new();
    for request in [false, true] {
        let mut cancellations = Vec::new();
        assert!(finish_presentation(
            &mut cancellations,
            |_| true,
            |_| Some(request),
            |cancellations, response| {
                let applied = apply_input_lock(&tree, response.pointer_lock, None, |lock, _, _| {
                    assert_eq!(lock, request);
                    false
                });
                if failed_lock_acquisition(response.pointer_lock, applied) {
                    cancellations.push(super::super::drag::MOUSE_CANCEL);
                }
            },
        ));
        assert_eq!(cancellations.len(), usize::from(request));
    }
}

#[cfg(feature = "backend-wgpu")]
#[test]
fn warmed_timer_redraw_dispatch_reuses_its_window_queue() {
    use crate::session::{HostConfig, HostSession};
    use winit::window::WindowId;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let session =
        HostSession::new_with_fonts(HostConfig::default(), ui, crate::FontPolicy::BundledOnly);
    let mut driver = Driver::new(session, ());
    let windows = [1, 2, 3].map(WindowId::from_raw);
    let tick = |driver: &mut Driver<()>| {
        driver.timer_frames.extend(windows);
        let mut dispatched = 0;
        assert!(driver.drain_timer_frames(|_, id| {
            assert_eq!(id, windows[dispatched]);
            dispatched += 1;
        }));
        assert_eq!(dispatched, windows.len());
    };
    tick(&mut driver);
    let allocations = allocation_counter::measure(|| {
        for _ in 0..1_000 {
            tick(&mut driver);
        }
    });
    assert_eq!(allocations.count_total, 0);
}

#[test]
fn session_profiles_admission_layout_and_extraction_in_order() {
    use fret_render::{ProfileEvent::*, ProfileSpan::*, RecordingProfiler};
    use std::sync::{Arc, Mutex};
    struct Shared(Arc<Mutex<RecordingProfiler>>);
    impl ProfilerSink for Shared {
        fn enter(&mut self, span: ProfileSpan) {
            self.0.lock().unwrap().enter(span);
        }
        fn exit(&mut self, span: ProfileSpan) {
            self.0.lock().unwrap().exit(span);
        }
    }
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut host =
        HostSession::new_with_fonts(Default::default(), ui, crate::FontPolicy::BundledOnly);
    assert!(host.take_profiler().is_none());
    let log = Arc::new(Mutex::new(RecordingProfiler::default()));
    host.set_profiler(Some(Box::new(Shared(log.clone()))));
    let input = SurfaceFrameInput::new(
        root,
        fret_core::layout::ViewportMetrics::new([64.0; 2]),
        1.0,
        0.0,
    );
    let run = |host: &mut HostSession| {
        let (ui, _) = host.surfaces.get_mut(&SurfaceId::ROOT).unwrap();
        let now = ui.clock.instant_at(Duration::ZERO).unwrap();
        ui.with_redraw_epoch(|ui| {
            let frame = RedrawActions {
                profiler: &mut host.profiler,
                services: (&mut host.clipboard).into(),
                commands: &mut Vec::new(),
            }
            .admit(SurfaceId::ROOT, ui, &mut (), &mut host.text, input, now)?;
            finish_surface_frame(
                ui,
                SurfaceId::ROOT,
                input,
                frame,
                &mut host.text,
                &mut (),
                profile_sink(&mut host.profiler),
            )
        })
        .unwrap()
    };
    assert!(run(&mut host).repainted());
    assert_eq!(
        log.lock().unwrap().events(),
        [
            Enter(Flush),
            Exit(Flush),
            Enter(Layout),
            Exit(Layout),
            Enter(Extract),
            Exit(Extract)
        ]
    );
    log.lock().unwrap().clear();
    assert!(!run(&mut host).repainted());
    assert_eq!(
        log.lock().unwrap().events(),
        [Enter(Flush), Exit(Flush), Enter(Layout), Exit(Layout)]
    );
    assert!(host.take_profiler().is_some());
    assert!(host.take_profiler().is_none());
}

#[test]
fn native_redraw_catches_up_real_motion_after_a_pause_and_clamps_sim() {
    use fret_core::ClockDomain;
    use fret_core::layout::ViewportMetrics;

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let start = ui.clock.instant_at(Duration::ZERO).unwrap();
    let mut previous = None;
    let mut clipboard = super::super::super::ClipboardService::default();
    let mut commands = Vec::new();
    let mut actions = RedrawActions {
        profiler: &mut None,
        services: (&mut clipboard).into(),
        commands: &mut commands,
    };
    let mut text = TextLayoutCache::new();
    for now in [start, start + Duration::from_secs(3)] {
        let (real, sim_step) = sample_frame_clock(&mut previous, now);
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([64.0; 2]), 1.0, sim_step);
        ui.with_redraw_epoch(|ui| {
            let frame = actions.admit(SurfaceId::ROOT, ui, &mut (), &mut text, input, real)?;
            finish_surface_frame(
                ui,
                SurfaceId::ROOT,
                input,
                frame,
                &mut text,
                &mut (),
                profile_sink(actions.profiler),
            )
        })
        .unwrap();
    }
    assert_eq!(
        ui.tree.motion_time_in(ClockDomain::Real),
        Duration::from_secs(3)
    );
    assert_eq!(ui.tree.motion_time_in(ClockDomain::Sim).as_secs_f32(), 0.1);
}

#[test]
fn abandoned_redraw_advances_next_native_epoch() {
    use fret_core::{ClockDomain, layout::ViewportMetrics};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let start = ui.clock.instant_at(Duration::ZERO).unwrap();
    let input = SurfaceFrameInput::new(root, ViewportMetrics::new([64.0; 2]), 1.0, 0.0);
    let mut clipboard = super::super::super::ClipboardService::default();
    let mut commands = Vec::new();
    let mut actions = RedrawActions {
        profiler: &mut None,
        services: (&mut clipboard).into(),
        commands: &mut commands,
    };
    let mut text = TextLayoutCache::new();

    for abandon_with_error in [false, true] {
        let pending = ui.join_frame_epoch(None);
        let result = ui.with_redraw_epoch(|ui| {
            let admitted = actions.admit(SurfaceId::ROOT, ui, &mut (), &mut text, input, start)?;
            assert_eq!(admitted.frame_epoch, pending);
            assert_eq!(ui.tree.active_frame_epoch(), Some(pending));
            if abandon_with_error {
                Err(HostError::BackendUnavailable)
            } else {
                Ok(())
            }
        });
        assert_eq!(result.is_err(), abandon_with_error);
        assert_eq!(ui.tree.active_frame_epoch(), None);
        assert_eq!(ui.next_native_frame_epoch(), pending + 1);
    }

    let scratch = ui.tree.push_scratch_str("discarded redraw").unwrap();
    let last = ui.controls.frame_counter();
    ui.with_redraw_epoch(|ui| {
        let frame = actions.admit(
            SurfaceId::ROOT,
            ui,
            &mut (),
            &mut text,
            input,
            start + Duration::from_secs(2),
        )?;
        assert_eq!(ui.controls.frame_counter(), last + 1);
        assert_eq!(ui.tree.resolve_str(&[], scratch), None);
        finish_surface_frame(
            ui,
            SurfaceId::ROOT,
            input,
            frame,
            &mut text,
            &mut (),
            profile_sink(actions.profiler),
        )
    })
    .unwrap();
    assert_eq!(
        ui.tree.motion_time_in(ClockDomain::Real),
        Duration::from_secs(2)
    );
}

#[cfg(feature = "backend-wgpu")]
#[test]
fn gpu_texture_uploads_are_profiled_as_preparation() {
    use crate::session::{SharedGpuConfig, SharedGpuContext};
    use fret_render::{ProfileEvent::*, ProfileSpan::Prepare, RecordingProfiler, TextureId};
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::NOOP;
    descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let config = SharedGpuConfig::new(instance, adapter, device, queue, Default::default());
    let mut gpu = SharedGpuContext::from_shared(&config).unwrap().unwrap();
    let mut uploads = crate::TextureUploads::default();
    uploads.upload_rgba8(TextureId(1), 1, 1, &[255; 4]).unwrap();
    let mut log = RecordingProfiler::default();
    sync_gpu_uploads(&mut gpu, &uploads, Some(&mut log)).unwrap();
    assert_eq!(log.events(), [Enter(Prepare), Exit(Prepare)]);
}

#[cfg(feature = "backend-wgpu")]
#[test]
fn rejected_window_submission_reuploads_glyphs_and_reuses_the_ring() {
    use fret_render::{Color, Icon, IconPath, IconStyle, Rect, UiSurface};
    use fret_wgpu::{StagingRing, WgpuUiRenderer};

    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::NOOP;
    descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
    let adapter =
        pollster::block_on(wgpu::Instance::new(descriptor).request_adapter(&Default::default()))
            .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let mut pass = renderer.create_pass_state();
    let mut staging = StagingRing::new(&device);
    let mut submissions = WindowSubmissions::default();
    let errors = std::sync::Arc::new(DeviceErrorState::default());
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 32,
            height: 32,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0.0, 0.0, 32.0, 32.0),
        Color::BLACK,
        Default::default(),
        1.0,
        Default::default(),
    );
    let icon = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
    list.push_icon(&icon, Rect::new(4.0, 4.0, 24.0, 24.0), Color::WHITE);
    let screen = UiSurface::Offscreen {
        width: 32.0,
        height: 32.0,
        scale_factor: 1.0,
    };
    let fonts = TextLayoutCache::new();
    let mut atlas_bytes = 0;
    for (rejected, expect_upload) in [(true, true), (false, true), (false, false)] {
        let mut scopes = Some(GpuErrorScopes::new(&device));
        let mut encoder = device.create_command_encoder(&Default::default());
        if rejected {
            let buffer = |usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: 4,
                    usage,
                    mapped_at_creation: false,
                })
            };
            let source = buffer(wgpu::BufferUsages::COPY_SRC);
            let destroyed = buffer(wgpu::BufferUsages::COPY_DST);
            encoder.copy_buffer_to_buffer(&source, 0, &destroyed, 0, 4);
            destroyed.destroy();
        }
        let mut log = fret_render::RecordingProfiler::default();
        let result = WindowEncoder {
            encoder,
            scopes: &mut scopes,
            device: &device,
            queue: &queue,
            errors: &errors,
            submissions: &mut submissions,
            staging: &mut staging,
        }
        .submit_ring(
            &mut renderer,
            WindowDraw {
                profiler: Some(&mut log),
                pass: &mut pass,
                texture: &texture,
                clear_color: wgpu::Color::BLACK,
                list: &list,
                screen,
                fonts: &fonts,
                crisp_edges: false,
                text_render_mode: fret_render::TextRenderMode::Auto,
                #[cfg(feature = "devtools")]
                measure_upload: false,
            },
            |frame| {
                let stats = frame.stats();
                assert_eq!(stats.glyph_instances, 1);
                assert_eq!(frame.batch_trace().count(), 1);
                if rejected {
                    atlas_bytes = stats.atlas_upload_bytes;
                    assert!(atlas_bytes > 0);
                }
                assert_eq!(
                    stats.atlas_upload_bytes,
                    if expect_upload { atlas_bytes } else { 0 }
                );
                assert_eq!(frame.reused_prepare(), !expect_upload);
            },
            |_, _| {},
        );
        use fret_render::{ProfileEvent::*, ProfileSpan::*};
        assert_eq!(
            log.events(),
            [Enter(Prepare), Exit(Prepare), Enter(Record), Exit(Record)]
        );
        if rejected {
            assert!(matches!(result, Err(HostError::Gpu(_))));
        } else {
            assert!(result.unwrap().is_some());
        }
        assert!(!errors.is_lost());
    }
    assert!(staging.resident_chunks() <= 1);
}

#[test]
fn native_redraw_schedules_a_core_only_one_shot_deadline() {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let start = ui.clock.instant_at(Duration::ZERO).unwrap();
    ui.tree.sample_frame_time(0);
    let _ = ui.tree.dispatch(
        root,
        InputEvent::GamepadNavigationHold {
            seat: SeatId::PRIMARY,
            direction: Some(NavDirection::Right),
        },
        Default::default(),
    );
    let _ = ui.tree.tick_animations(0.0);
    let due = start + GamepadRepeatSettings::default().initial_delay;

    assert_eq!(ui.control_timer_deadline(start), None);
    assert_eq!(ui.next_deadline(start), Some(due));
    assert_eq!(control_timer_redraw([&ui], start), (false, Some(due)));
    assert_eq!(control_timer_redraw([&ui], due), (true, None));
}

#[test]
fn overlay_modal_restores_previous_document_b_instead_of_empty_overlay_or_document_a() {
    const DOC_A: SurfaceId = SurfaceId::ROOT;
    const DOC_B: SurfaceId = SurfaceId(2);
    const OVERLAY: SurfaceId = SurfaceId(3);

    let all_panes = [DOC_A, DOC_B, OVERLAY];
    let mut return_surface = None;

    // 1. User focuses Document B, then an overlay modal claims dock focus.
    update_overlay_modal_return_surface(
        &mut return_surface,
        Some(OVERLAY),
        true,
        Some(DOC_B),
        Some(OVERLAY),
    );
    assert_eq!(return_surface, Some(DOC_B));

    // 2. Subsequent redraw while the overlay modal is still open preserves Document B.
    update_overlay_modal_return_surface(
        &mut return_surface,
        Some(OVERLAY),
        true,
        Some(OVERLAY),
        Some(OVERLAY),
    );
    assert_eq!(return_surface, Some(DOC_B));
    let during_modal = resolve_dock_focus_target(
        Some(OVERLAY),
        None,
        Some(OVERLAY),
        Some(OVERLAY),
        false,
        &mut return_surface,
        |s| all_panes.contains(&s),
        |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
    );
    assert_eq!(during_modal, Some(OVERLAY));
    assert_eq!(return_surface, Some(DOC_B));

    // 3. Closing the overlay modal restores Document B (not empty overlay or Document A).
    let after_close = resolve_dock_focus_target(
        None,
        None,
        Some(OVERLAY),
        Some(OVERLAY),
        false,
        &mut return_surface,
        |s| all_panes.contains(&s),
        |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
    );
    assert_eq!(after_close, Some(DOC_B));
    assert_eq!(return_surface, None);

    // 4. If Document B closed while the overlay modal was open, fall back to Document A.
    return_surface = Some(DOC_B);
    let remaining = [DOC_A, OVERLAY];
    let fallback = resolve_dock_focus_target(
        None,
        None,
        Some(OVERLAY),
        Some(OVERLAY),
        false,
        &mut return_surface,
        |s| remaining.contains(&s),
        |exclude| remaining.into_iter().find(|&s| Some(s) != exclude),
    );
    assert_eq!(fallback, Some(DOC_A));
    assert_eq!(return_surface, None);

    // 5. Explicit pending focus overrides and clears return_surface.
    return_surface = Some(DOC_B);
    let explicit = resolve_dock_focus_target(
        None,
        Some(DOC_A),
        Some(OVERLAY),
        Some(OVERLAY),
        false,
        &mut return_surface,
        |s| all_panes.contains(&s),
        |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
    );
    assert_eq!(explicit, Some(DOC_A));
    assert_eq!(return_surface, None);

    // 6. Active overlay menu holds focus on the overlay without consuming return_surface.
    return_surface = Some(DOC_B);
    let while_menu = resolve_dock_focus_target(
        None,
        None,
        Some(OVERLAY),
        Some(OVERLAY),
        true,
        &mut return_surface,
        |s| all_panes.contains(&s),
        |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
    );
    assert_eq!(while_menu, Some(OVERLAY));
    assert_eq!(return_surface, Some(DOC_B));

    // 7. Non-modal focus on the overlay with no saved return surface stays on overlay.
    return_surface = None;
    let non_modal = resolve_dock_focus_target(
        None,
        None,
        Some(OVERLAY),
        Some(OVERLAY),
        false,
        &mut return_surface,
        |s| all_panes.contains(&s),
        |exclude| all_panes.into_iter().find(|&s| Some(s) != exclude),
    );
    assert_eq!(non_modal, Some(OVERLAY));
}
