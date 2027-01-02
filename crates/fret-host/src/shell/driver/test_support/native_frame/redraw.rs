#[cfg(feature = "backend-cpu")]
use fret_core::layout::Length;
use fret_core::layout::ViewportMetrics;
use fret_core::text::TextLayoutCache;
use fret_core::{InputEvent, InputResponse, PointerId, UiTree};
#[cfg(feature = "backend-cpu")]
use fret_core::{NodeKind, NodeStyle};
use fret_data::frame::SurfaceFrameInput;
use fret_render::DrawCmd;

use super::super::{RedrawActions, redraw_after_frame};
use super::helpers::{
    CONTENT, ExternalWidget, MountedApp, OVERLAY, SURFACE, external_widget, mount_controls,
};
use crate::driver_core::redraw_after_input;
#[cfg(feature = "backend-cpu")]
use crate::session::HostApp;
use crate::session::{ClipboardService, HostedSurface, RedrawPolicy, driver::drain_actions};

#[test]
fn moved_reports_signed_outer_pixels_and_native_dpi_independent_of_zoom() {
    use crate::{
        HostWindowId,
        session::{SurfaceCoordinates, driver::input::notify_window_moved},
    };
    use winit::{dpi::PhysicalPosition, event::WindowEvent};

    #[derive(Default)]
    struct App(Option<(HostWindowId, [i32; 2], f32)>);
    impl crate::session::HostApp for App {
        fn on_window_moved(&mut self, id: HostWindowId, position: [i32; 2], scale: f32) {
            assert!(self.0.replace((id, position, scale)).is_none());
        }
    }
    let mut app = App::default();
    let event = WindowEvent::Moved(PhysicalPosition::new(-1927, 311));
    let WindowEvent::Moved(position) = event else {
        unreachable!()
    };
    notify_window_moved(
        &mut app,
        HostWindowId(9),
        position,
        SurfaceCoordinates::new([800, 600], 1.25, 2.0),
    );
    assert_eq!(app.0, Some((HostWindowId(9), [-1927, 311], 1.25)));
}

#[cfg(feature = "backend-wgpu")]
#[test]
fn startup_trace_counts_only_cold_modules_and_pipelines_on_the_composition_target() {
    use crate::session::native_backend_tests::GPU;
    use fret_render::{Color, DrawList, Icon, IconPath, IconStyle, Rect, UiSurface};
    use fret_wgpu::{FrameRingUpload, PassTargetKey, PrepareConfig, StagingRing, WgpuUiRenderer};
    let gpu = GPU.shared_noop_gpu();
    let device = &gpu.device;
    let mut renderer = WgpuUiRenderer::new(device, &gpu.adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Bgra8Unorm);
    let surface = UiSurface::Offscreen {
        width: 64.,
        height: 64.,
        scale_factor: 1.,
    };
    let mut list = DrawList::new();
    list.push_quad(
        Rect::new(0., 0., 64., 64.),
        Color::BLACK,
        Default::default(),
        1.,
        Default::default(),
    );
    let icon = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
    list.push_icon(&icon, Rect::new(8., 8., 12., 12.), Color::WHITE);
    for expected in [2, 0] {
        let trace = crate::session::StartupTrace::enabled(true).unwrap();
        trace.identify_gpu(&gpu.adapter);
        let mut pass = renderer
            .create_sdr_surface_pass_state(target.color_format(), [64; 2], true)
            .unwrap();
        let composition = pass.sdr_surface_format().unwrap();
        assert!(composition.has_srgb_suffix());
        let mut ring = StagingRing::new(device);
        ring.begin_frame().unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        let token = renderer
            .prepare_ring(
                &mut pass,
                &list,
                target,
                surface,
                FrameRingUpload::new(&mut encoder, &mut ring),
                PrepareConfig::new().with_startup_observer(trace.as_ref()),
            )
            .unwrap();
        let p = trace.phases();
        assert!(p.prepare_stack.is_empty());
        let adapter = gpu.adapter.get_info();
        assert_eq!(p.backend, Some(format!("{:?}", adapter.backend)));
        assert_eq!(p.adapter, Some(adapter.name));
        assert_eq!(p.target_format, Some(format!("{composition:?}")));
        assert_eq!(
            (p.shader_module_count, p.pipeline_count),
            (expected, expected)
        );
        assert_eq!(p.compiled.len(), expected);
        assert!(p.pipeline_work >= p.pipeline_wall);
        assert!(p.pipeline_start.is_none());
        if expected != 0 {
            use fret_wgpu::{GpuStartupObserver, debug_labels};
            let mut events = p.compiled.clone();
            events.sort_by_key(|info| info.label());
            let glyph = events[0];
            let quad = events[1];
            assert_eq!(glyph.label(), debug_labels::PIPELINE_SIMPLE_GLYPH);
            assert_eq!(quad.label(), debug_labels::PIPELINE_SIMPLE_QUAD);
            for info in events {
                assert_eq!(info.vertex_entry(), "vs_main");
                assert_eq!(info.fragment_entry(), "fs_simple");
                assert_eq!(info.target().color_format(), composition);
            }
            drop(p);
            // Force crossing intervals. A shared LIFO would finish the quad first.
            let trace = crate::session::StartupTrace::enabled(true).unwrap();
            trace.pipeline_started(glyph);
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    trace.pipeline_started(quad);
                    barrier.wait();
                    barrier.wait();
                    trace.prepare_finished();
                });
                barrier.wait();
                trace.prepare_finished();
                barrier.wait();
            });
            let p = trace.phases();
            assert_eq!(p.compiled, [glyph, quad]);
            assert!(p.prepare_stack.is_empty() && p.pipeline_start.is_none());
            assert_eq!(p.pipeline_count, 2);
            assert!(p.pipeline_work >= p.pipeline_wall);
        }
        drop(token);
        ring.abort_frame();
    }
}

#[cfg(feature = "backend-wgpu")]
#[test]
fn static_gpu_redraw_publishes_recorded_stats_until_glyphs_settle() {
    use super::super::recorded_frame;
    use crate::session::native_backend_tests::{GPU, gpu_pool::GpuContext};
    use fret_render::{
        BlendMode, Color, Corners, DrawList, Icon, IconPath, IconStyle, Rect, UiSurface,
    };
    use fret_wgpu::{BackdropSource, PassTargetKey, UiRenderPass, WgpuUiRenderer};

    let GpuContext {
        adapter,
        device,
        queue,
        ..
    } = GPU.shared_noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    renderer.set_max_new_glyphs_per_frame(1.try_into().unwrap());
    let mut pass_state = renderer.create_pass_state();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let target = PassTargetKey::new(format);
    let surface = UiSurface::Offscreen {
        width: 64.0,
        height: 64.0,
        scale_factor: 1.0,
    };
    let color = device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
        .create_view(&Default::default());

    let bounds = Rect::new(4.0, 4.0, 56.0, 56.0);
    let mut list = DrawList::new();
    list.push_quad(
        bounds,
        Color::WHITE,
        Default::default(),
        1.0,
        Default::default(),
    );
    list.push(DrawCmd::PushLayer {
        opacity: 0.75,
        blend_mode: BlendMode::SrcOver,
        bounds,
        effect: None,
    });
    let icon = Icon::new([IconPath::new("M0 0H24V24H0Z", IconStyle::Fill)]);
    list.push_icon(&icon, Rect::new(8.0, 8.0, 12.0, 12.0), Color::WHITE);
    list.push_icon(&icon, Rect::new(28.0, 8.0, 16.0, 16.0), Color::WHITE);
    list.push(DrawCmd::PopLayer);
    list.push(DrawCmd::BackdropBlur {
        bounds,
        corners: Corners::default(),
        radius: 4.0,
        opacity: 1.0,
        saturation: 1.0,
    });

    for (glyphs, expect_redraw) in [(1, true), (2, false)] {
        let prepared = renderer
            .prepare(&mut pass_state, &queue, &list, target, surface)
            .unwrap();
        assert_eq!(prepared.glyph_instances, glyphs);
        assert_eq!(
            (
                prepared.layer_pass_count,
                prepared.filter_pass_count,
                prepared.backdrop_copy_bytes
            ),
            (0, 0, 0)
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer
            .prepare_layers(
                &mut pass_state,
                &mut encoder,
                [64; 2],
                BackdropSource::Clear(wgpu::Color::TRANSPARENT),
            )
            .unwrap();
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &color,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            renderer
                .render_screen(&pass_state, &mut UiRenderPass::new(&mut pass, [64; 2]))
                .unwrap();
        }
        queue.submit([encoder.finish()]);
        let mut redraw = false;
        let stats = recorded_frame(&pass_state, &mut Default::default(), &mut redraw);
        assert_eq!(redraw, expect_redraw);
        assert_eq!((stats.layer_pass_count, stats.filter_pass_count), (2, 2));
        assert!(stats.backdrop_copy_bytes > 0);
        assert!(stats.peak_offscreen_attachment_bytes >= 64 * 64 * 4);
    }
}

#[test]
fn redraw_admits_one_batch_and_flushes_diagnostics_in_stage_order() {
    use fret_core::{FrameDiagnosticRecord, FrameDiagnosticSink, FrameStage, TreeId};
    use std::sync::{Arc, Mutex};

    type StageBatch = (u64, FrameStage, Vec<FrameDiagnosticRecord>);
    #[derive(Default)]
    struct Sink(Mutex<Vec<StageBatch>>);

    impl FrameDiagnosticSink for Sink {
        fn on_stage_boundary(
            &self,
            _: TreeId,
            epoch: u64,
            stage: FrameStage,
            records: &[FrameDiagnosticRecord],
        ) {
            self.0
                .lock()
                .unwrap()
                .push((epoch, stage, records.to_vec()));
        }
    }

    let (mut ui, mut app, input) = mount_controls("@fret(1)\nexport component Main() { frame }");
    let sink = Arc::new(Sink::default());
    ui.tree.set_diagnostic_sink(Some(sink.clone()));
    let _ = ui
        .tree
        .dispatch(ui.root, InputEvent::WindowFocus(true), Default::default());
    let epoch = ui.next_native_frame_epoch();
    let mut text = TextLayoutCache::new();
    ui.with_redraw_epoch(|ui| {
        let clock = RedrawActions {
            profiler: &mut None,
            services: (&mut ClipboardService::default()).into(),
            commands: &mut Vec::new(),
        }
        .admit(
            SURFACE,
            ui,
            &mut app,
            &mut text,
            input,
            std::time::Instant::now(),
        )?;
        ui.finish_app_frame(SURFACE, input, clock, &mut text, &mut app, None)
    })
    .unwrap();
    let batches = sink.0.lock().unwrap();
    assert_eq!(
        batches
            .iter()
            .map(|(epoch, stage, _)| (*epoch, *stage))
            .collect::<Vec<_>>(),
        [
            (epoch, FrameStage::InputArbitration),
            (epoch, FrameStage::Publication),
            (epoch, FrameStage::LayoutAndMotion),
            (epoch, FrameStage::ProjectionAndPresent),
        ]
    );
    assert!(matches!(
        batches[0].2.as_slice(),
        [FrameDiagnosticRecord::RoutingVerdict { .. }]
    ));
    assert!(matches!(
        batches[1].2.as_slice(),
        [FrameDiagnosticRecord::PublicationBatch {
            committed: true,
            ..
        }]
    ));
}

#[test]
fn a_post_publication_frame_write_requests_the_next_on_demand_frame() {
    let (mut ui, mut app, input) = mount_controls(
        r#"@fret(1)
export component Main() {
    state ready: Bool = false

    col {
        if ready { frame(key: "ready") }
    }
}"#,
    );
    let path = app.0.local_path(app.0.root_instance(), "ready").unwrap();
    let mut text = TextLayoutCache::new();
    let mut clipboard = ClipboardService::default();
    let mut actions = RedrawActions {
        profiler: &mut None,
        services: (&mut clipboard).into(),
        commands: &mut Vec::new(),
    };
    for update in [true, false] {
        let result = ui
            .with_redraw_epoch(|ui| {
                let clock = actions.admit(
                    SURFACE,
                    ui,
                    &mut app,
                    &mut text,
                    input,
                    std::time::Instant::now(),
                )?;
                let revision = ui.store.value_revision();
                if update {
                    assert!(ui.store.set(path, true.into()));
                }
                ui.request_publication_after(revision);
                ui.finish_app_frame(SURFACE, input, clock, &mut text, &mut app, None)
            })
            .unwrap();
        assert_eq!(ui.tree.find_by_key(ui.root, "ready").is_some(), !update);
        assert_eq!(
            redraw_after_frame(&mut ui, RedrawPolicy::OnDemand, result),
            update
        );
    }
}

#[test]
fn on_demand_redraw_keeps_toast_timers_running_until_expiration() {
    use super::super::control_timer_redraw;
    use fret_core::WakeDemand;
    use std::time::Duration;

    let source = r#"
        @fret(1)

        export component Main() {
            toast_viewport &toasts(key: "toasts") {
                frame(w: 100dp, h: 20dp) @wire(headless::ToastViewport::Item) as part item {
                    text("") @wire(headless::ToastViewport::Message) as part message
                }
            }
        }
        "#;
    let (mut ui, mut app, input) = mount_controls(source);
    let mut text = TextLayoutCache::new();
    let viewport = ui.tree.find_by_key(ui.root, "toasts").unwrap();
    let viewport = ui.controls.control(viewport).unwrap();
    let start = 8_000_000_000;
    let step = |ui: &mut HostedSurface, app: &mut MountedApp, text: &mut TextLayoutCache, now| {
        let mut input = input;
        input.delta_seconds = 0.001;
        ui.with_redraw_epoch(|ui| {
            let clock = RedrawActions {
                profiler: &mut None,
                services: (&mut crate::session::ClipboardService::default()).into(),
                commands: &mut Vec::new(),
            }
            .admit(SURFACE, ui, app, text, input, now)?;
            ui.finish_app_frame(SURFACE, input, clock, text, app, None)
        })
        .unwrap()
    };
    let epoch = ui.clock.instant_at(Duration::ZERO).unwrap();
    step(
        &mut ui,
        &mut app,
        &mut text,
        epoch + Duration::from_nanos(start),
    );
    let toast = fret_base::Toast::new("Saved").with_timeout(Duration::from_millis(120));
    assert!(
        ui.controls
            .push_toast(&mut ui.tree, viewport, toast)
            .is_some()
    );
    let deadline = start + 120_000_000;
    let due = epoch + Duration::from_nanos(deadline);
    let before = due - Duration::from_nanos(1);
    let (mut later, mut later_app, _) = mount_controls(source);
    later.clock = crate::driver_core::SurfaceClock::new(epoch + Duration::from_secs(1));
    step(
        &mut later,
        &mut later_app,
        &mut text,
        epoch + Duration::from_nanos(start),
    );
    let later_viewport = later.tree.find_by_key(later.root, "toasts").unwrap();
    let later_viewport = later.controls.control(later_viewport).unwrap();
    let later_timeout = Duration::from_millis(240);
    assert!(
        later
            .controls
            .push_toast(
                &mut later.tree,
                later_viewport,
                fret_base::Toast::new("Later").with_timeout(later_timeout)
            )
            .is_some()
    );
    let _ = ui.tree.take_anim_frame_request();
    let result = step(&mut ui, &mut app, &mut text, before);
    assert!(!result.motion_busy());
    assert!(!redraw_after_frame(&mut ui, RedrawPolicy::OnDemand, result));
    assert_eq!(ui.controls.toast_presentations(viewport).count(), 1);
    assert_eq!(
        ui.wake_demand(deadline - 1).demand(),
        WakeDemand::OneShotDeadline {
            deadline_ns: deadline
        },
    );
    assert_eq!(ui.next_deadline(before), Some(due));
    assert_eq!(control_timer_redraw([&ui], before), (false, Some(due)));
    assert_eq!(
        control_timer_redraw([&later, &ui], before),
        (false, Some(due))
    );
    assert_eq!(control_timer_redraw([&ui], due), (true, None));

    let result = step(&mut ui, &mut app, &mut text, due);
    assert!(!result.motion_busy());
    assert_eq!(ui.controls.toast_presentations(viewport).count(), 0);
    assert_eq!(ui.wake_demand(deadline).demand(), WakeDemand::Parked);
    assert_eq!(control_timer_redraw([&ui], due), (false, None));
    assert_eq!(
        control_timer_redraw([&later, &ui], due),
        (
            false,
            Some(epoch + Duration::from_nanos(start) + later_timeout)
        )
    );
    assert!(!redraw_after_frame(&mut ui, RedrawPolicy::OnDemand, result));
}

#[cfg(feature = "backend-cpu")]
#[test]
fn cpu_damage_uses_only_the_current_retained_frame() {
    use fret_render::Color;

    struct App;
    impl HostApp for App {}

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let tile = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(20.0);
                style.height = Length::Px(16.0);
                style.background = Color::WHITE;
            }),
        )
        .unwrap();
    let input = SurfaceFrameInput::new(root, ViewportMetrics::new([800.0, 600.0]), 1.0, 0.0);
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut text = TextLayoutCache::new();
    ui.paint_cache.enable_damage_tracking();
    let step = |ui: &mut HostedSurface, text: &mut TextLayoutCache| {
        ui.step_with_app(SURFACE, input, text, &mut App).unwrap()
    };

    let first = step(&mut ui, &mut text);
    assert!(super::super::cpu_frame_damage(&ui, first, false).is_full());
    let idle = step(&mut ui, &mut text);
    assert!(!idle.repainted());
    assert!(super::super::cpu_frame_damage(&ui, idle, false).is_empty());
    assert!(super::super::cpu_frame_damage(&ui, idle, true).is_full());

    ui.tree
        .node_mut(tile)
        .unwrap()
        .set_background(Color::BLACK)
        .unwrap();
    let changed = step(&mut ui, &mut text);
    let damage = super::super::cpu_frame_damage(&ui, changed, false);
    assert!(!damage.is_empty());
    assert!(damage.area() < 4_800.0);
    let idle = step(&mut ui, &mut text);
    assert!(super::super::cpu_frame_damage(&ui, idle, false).is_empty());
}

#[cfg(feature = "backend-cpu")]
#[test]
fn cpu_presenter_repaints_an_unchanged_root_when_returning_to_it() {
    use crate::cpu::{HeadlessCpuPresenter, PresentFrame};
    use fret_render::Color;

    struct App;
    impl HostApp for App {}

    let size = [16, 8];
    let mut tree = UiTree::new();
    let [root_a, root_b] = [Color::WHITE, Color::BLACK].map(|background| {
        tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(size[0] as f32);
                style.height = Length::Px(size[1] as f32);
                style.background = background;
            }),
        )
    });
    let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root_a);
    let mut text = TextLayoutCache::new();
    let mut extracted = None;
    let mut presenter = HeadlessCpuPresenter::default();
    ui.paint_cache.enable_damage_tracking();

    for (index, (root, expected)) in [
        (root_a, [255; 4]),
        (root_b, [0, 0, 0, 255]),
        (root_a, [255; 4]),
        (root_a, [255; 4]),
    ]
    .into_iter()
    .enumerate()
    {
        ui.root = root;
        let mut input =
            SurfaceFrameInput::new(root, ViewportMetrics::new(size.map(|n| n as f32)), 1.0, 0.0);
        let clock = RedrawActions {
            profiler: &mut None,
            services: (&mut ClipboardService::default()).into(),
            commands: &mut Vec::new(),
        }
        .admit(
            SURFACE,
            &mut ui,
            &mut App,
            &mut text,
            input,
            std::time::Instant::now(),
        )
        .unwrap();
        let result = super::super::step_surface_frame(
            &mut extracted,
            SURFACE,
            &mut ui,
            &mut App,
            &mut text,
            (&mut input, clock),
            None,
        )
        .unwrap();
        if index == 2 {
            assert!(result.repainted());
            assert!(ui.paint_cache.damage_region().is_empty());
        }
        let stats = presenter.present(PresentFrame {
            list: ui.draw_list(),
            size,
            scale_factor: 1.0,
            damage: super::super::cpu_frame_damage(&ui, result, input.force_extract),
            fonts: &text,
        });
        assert_eq!(
            stats.pixels_touched,
            if index < 3 {
                (size[0] * size[1]) as usize
            } else {
                0
            },
            "frame {index}"
        );
        for (pixel_index, &pixel) in presenter.pixels().as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(pixel, expected, "frame {index}, pixel {pixel_index}");
        }
    }
}

fn overlay_payload(ui: &HostedSurface) -> &[u8] {
    let list = ui.draw_list();
    let [
        DrawCmd::CustomMaterial {
            material: CONTENT, ..
        },
        DrawCmd::CustomMaterial {
            material: OVERLAY,
            payload,
            ..
        },
    ] = list.commands()
    else {
        panic!(
            "external overlay must paint after the retained child: {:?}",
            list.commands()
        );
    };
    list.material_payload(*payload).unwrap()
}

#[test]
fn embedded_default_frame_paints_the_retained_scrollbar_and_the_host_overlay() {
    use fret_base::CONTROL_TAGS;
    use fret_data::{DataStore, parse_blueprint, patch::MountOptions};
    use fret_render::Color;

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = parse_blueprint(
        r#"
        @fret(1)

        export component Main() {
            scroll_bar &area(w: 120dp, h: 100dp, visibility: .always, min_thumb_length: 48) {
                scroll_view(w: 120dp, h: 100dp, focusable: false) @wire(headless::ScrollBar::Viewport) as part viewport {
                    frame(w: 120dp, h: 400dp)
                }
                frame(w: 7dp, h: 100dp) @wire(headless::ScrollBar::Track) as part track {
                    frame(w: 7dp, bg: #ffffff) @wire(headless::ScrollBar::Thumb) as part thumb
                }
            }
        }
        "#,
    )
    .unwrap()
    .compile(CONTROL_TAGS)
    .unwrap()
    .mount(
        &mut tree,
        &mut store,
        "Main",
        MountOptions::default().with(|options| options.track_changes = true),
    )
    .unwrap();
    let root = mount.root();
    let mut ui = HostedSurface::new(tree, store, Default::default(), root);
    let mut text = TextLayoutCache::new();
    ui.controls
        .attach(&mut ui.tree, &mut ui.store, &mount)
        .unwrap();
    let mut app = ExternalWidget {
        id: root,
        payload: 42,
        resolve_cursor: Box::new(|_, _| None),
    };
    let mut input = SurfaceFrameInput::new(root, ViewportMetrics::new([120.0, 100.0]), 1.0, 0.0);
    assert!(
        ui.step_with_overlay(input, &mut text, [&mut mount], &mut app)
            .unwrap()
            .repainted()
    );

    let assert_paint = |ui: &HostedSurface, expected_payload| {
        let commands = ui.draw_list().commands();
        let scrollbar = commands
            .iter()
            .position(|cmd| {
                matches!(cmd,
                    DrawCmd::SdfQuad { bounds, fill, .. }
                        if *fill == Color::WHITE && bounds.width == 7.0 && bounds.height == 48.0
                )
            })
            .expect("built-in thumb in the embedded draw list");
        let DrawCmd::CustomMaterial {
            material: OVERLAY,
            payload,
            ..
        } = commands.last().unwrap()
        else {
            panic!("host overlay must follow the retained scrollbar");
        };
        assert!(scrollbar + 1 < commands.len());
        assert_eq!(
            ui.draw_list().material_payload(*payload),
            Some(&[expected_payload][..])
        );
    };
    assert_paint(&ui, 42);
    app.payload = 43;
    input.force_extract = true;
    assert!(
        ui.step_with_app(SURFACE, input, &mut text, &mut app)
            .unwrap()
            .repainted()
    );
    assert_paint(&ui, 43);
}

#[test]
fn external_widget_requests_one_on_demand_repaint_from_input_and_from_a_frame() {
    let (mut ui, mut app, input) = external_widget();
    let mut text = TextLayoutCache::new();
    let result = ui
        .step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert!(result.repainted());
    assert_eq!(overlay_payload(&ui), &[0]);
    assert!(!redraw_after_frame(&mut ui, RedrawPolicy::OnDemand, result));

    let event = InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: [10.0, 10.0],
        delta: [1.0, 0.0],
    };
    assert!(
        drain_actions(
            &mut app,
            &mut ClipboardService::default(),
            (crate::HostWindowId::PRIMARY, SURFACE),
            &mut ui,
            Some(&event),
            &mut InputResponse::default(),
            &mut text,
        )
        .is_empty()
    );
    assert!(!ui.tree.has_dirty_visuals());
    assert!(redraw_after_input(&ui.tree, false));

    assert!(ui.tree.take_anim_frame_request());
    let result = ui
        .step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert!(result.repainted());
    assert_eq!(overlay_payload(&ui), &[1]);
    assert!(!redraw_after_frame(&mut ui, RedrawPolicy::OnDemand, result));

    app.payload = 2;
    ui.tree.request_anim_frame(ui.root);
    let result = ui
        .step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert!(!result.repainted());
    assert_eq!(overlay_payload(&ui), &[1]);
    assert!(redraw_after_frame(&mut ui, RedrawPolicy::OnDemand, result));
    let result = ui
        .step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert!(result.repainted());
    assert_eq!(overlay_payload(&ui), &[2]);
    assert!(!redraw_after_frame(&mut ui, RedrawPolicy::OnDemand, result));
    assert!(!redraw_after_input(&ui.tree, false));
}

#[test]
fn on_demand_resize_paints_settled_layout_bindings() {
    use fret_data::{DataStore, blueprint::parse_blueprint, patch::mount_blueprint};

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mounted = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(
            r#"@fret(1)
export component Main() {
    text &size($view.w < 150dp ? "narrow" : "wide", key: "size", w: 100vw)
}"#,
        )
        .unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let root = mounted.root();
    let label = tree.find_by_key(root, "size").unwrap();
    let mut ui = HostedSurface::new(tree, store, Default::default(), root);
    let mut text = TextLayoutCache::new();
    assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
    let mut app = MountedApp(mounted);

    for (width, text_value) in [(100.0, "narrow"), (200.0, "wide")] {
        let input = SurfaceFrameInput::new(root, ViewportMetrics::new([width, 30.0]), 1.0, 0.0);
        let result = ui
            .step_with_app(SURFACE, input, &mut text, &mut app)
            .unwrap();
        assert!(!ui.tree.has_active_animations());
        assert!(result.repainted());
        assert_eq!(ui.tree.text_content(label).unwrap().as_str(), text_value);
        let result = ui
            .step_with_app(SURFACE, input, &mut text, &mut app)
            .unwrap();
        assert!(!redraw_after_frame(&mut ui, RedrawPolicy::OnDemand, result));
    }
}

#[test]
fn shared_updates_wake_only_unshadowed_panes() {
    use super::super::control_timer_redraw;
    use fret_data::SharedReadStore;

    let (mut ui, _, _) = mount_controls("@fret(1)\nexport component Main() { col {} }");
    let publisher = SharedReadStore::new();
    ui.store.set_fallback(Some(&publisher));
    let path = ui.store.path("document");
    let now = std::time::Instant::now();
    assert!(publisher.set("document", 1_i64.into()));
    assert_eq!(control_timer_redraw([&ui], now), (true, None));
    assert_eq!(ui.store.sync_fallback(), 1);
    assert!(ui.store.set(path, 2_i64.into()));
    assert!(publisher.set("document", 3_i64.into()));
    assert_eq!(control_timer_redraw([&ui], now), (false, None));
}
