//! Window recording, validated GPU submission and presentation.

use super::frame::begin_window_frame;
use super::recovery::acquire_window_texture;
use super::*;
#[cfg(feature = "vello")]
use crate::session::gpu::VectorFrame;
use crate::session::window::{SurfaceSchedule, WindowGpu};
use fret_wgpu::{
    FrameRingUpload, PassTargetKey, RenderError, StagingError, StagingUploadToken, UiPassState,
    debug_labels::{self, EncoderDebugGroup},
};

#[cfg(feature = "backend-wgpu")]
pub(super) fn sync_gpu_uploads(
    gpu: &mut crate::session::SharedGpuContext,
    uploads: &crate::TextureUploads,
    profiler: Option<&mut dyn ProfilerSink>,
) -> Result<(), HostError> {
    let _prepare = ProfileGuard::new(profiler, ProfileSpan::Prepare);
    let observer = gpu.submissions.startup_observer().cloned();
    with_upload_span(observer.as_deref(), || gpu.sync_uploads(uploads))?;
    Ok(())
}

fn with_upload_span<T>(
    observer: Option<&dyn fret_wgpu::GpuStartupObserver>,
    upload: impl FnOnce() -> T,
) -> T {
    let _span = fret_wgpu::prepare_span(observer, fret_wgpu::PrepareStage::Upload);
    upload()
}

#[test]
fn upload_unwind_balances_startup_trace() {
    let trace = crate::session::StartupTrace::enabled(true).unwrap();
    assert!(
        std::panic::catch_unwind(|| with_upload_span(Some(trace.as_ref()), || {
            assert_eq!(trace.phases().prepare_stack.len(), 1);
            panic!("upload failed");
        }))
        .is_err()
    );
    assert!(trace.phases().prepare_stack.is_empty());
}

#[cfg(feature = "backend-wgpu")]
pub(super) fn validate_submission(
    errors: &DeviceErrorState,
    validate: impl FnOnce() -> Option<HostError>,
) -> Result<bool, HostError> {
    let Some(error) = errors.if_live(validate) else {
        return Ok(false);
    };
    if errors.is_lost() {
        return Ok(false);
    }
    error.map_or(Ok(true), Err)
}

#[cfg(feature = "backend-wgpu")]
pub(super) struct WindowEncoder<'a> {
    pub(super) encoder: wgpu::CommandEncoder,
    pub(super) scopes: &'a mut Option<GpuErrorScopes>,
    pub(super) device: &'a wgpu::Device,
    pub(super) queue: &'a wgpu::Queue,
    pub(super) errors: &'a std::sync::Arc<DeviceErrorState>,
    pub(super) submissions: &'a mut WindowSubmissions,
    pub(super) staging: &'a mut fret_wgpu::StagingRing,
}

#[cfg(feature = "backend-wgpu")]
pub(super) struct WindowDraw<'a> {
    pub(super) profiler: Option<&'a mut dyn ProfilerSink>,
    pub(super) pass: &'a mut UiPassState,
    pub(super) texture: &'a wgpu::Texture,
    pub(super) clear_color: wgpu::Color,
    pub(super) list: &'a DrawList,
    pub(super) screen: fret_render::UiSurface,
    pub(super) fonts: &'a TextLayoutCache,
    pub(super) crisp_edges: bool,
    pub(super) text_render_mode: fret_render::TextRenderMode,
    #[cfg(feature = "devtools")]
    pub(super) measure_upload: bool,
}

#[cfg(feature = "backend-wgpu")]
pub(super) struct SubmittedWindow {
    #[cfg(feature = "devtools")]
    upload: Duration,
    #[cfg(feature = "devtools")]
    prepare: Option<Result<(), fret_devtools::RendererPrepareFallback>>,
}

#[cfg(feature = "backend-wgpu")]
pub(super) fn recorded_frame(
    pass: &UiPassState,
    schedule: &mut SurfaceSchedule,
    continuous: &mut bool,
) -> FrameStats {
    *continuous |= schedule.defer_glyphs(pass.glyph_atlas_pressure(), Instant::now());
    pass.last_stats()
}

#[cfg(all(feature = "backend-wgpu", feature = "devtools"))]
fn renderer_stats_snapshot(stats: FrameStats) -> fret_devtools::RendererStatsSnapshot {
    use fret_wgpu::BatchBreakReason;

    let instances = [
        stats.quad_instances,
        stats.glyph_instances,
        stats.sprite_instances,
        stats.external_textures,
        stats.custom_materials,
    ]
    .into_iter()
    .map(u64::from)
    .sum();
    let batch_breaks = [
        BatchBreakReason::PipelineKind,
        BatchBreakReason::TextureOrAtlasPage,
        BatchBreakReason::OverlapOrder,
        BatchBreakReason::TransformChange,
        BatchBreakReason::Barrier,
        BatchBreakReason::HardwareScissor,
    ]
    .into_iter()
    .map(|reason| u64::from(stats.batch_breaks.count(reason)))
    .sum();
    fret_devtools::RendererStatsSnapshot::default().with(|snapshot| {
        snapshot.instances = instances;
        snapshot.draw_calls = stats.draw_calls;
        snapshot.batch_breaks = batch_breaks;
        snapshot.viewport_pixels = stats.viewport_pixels;
        snapshot.estimated_shaded_pixels = stats.estimated_shaded_pixels;
        snapshot.estimated_overdraw_thousandths = stats.estimated_overdraw_thousandths;
        snapshot.pass_pixel_traffic = stats.pass_pixel_traffic;
        snapshot.glyph_atlas_pages = stats.atlas_pages;
        snapshot.glyph_atlas_bytes = stats.atlas_bytes;
        snapshot.peak_offscreen_attachment_bytes = stats.peak_offscreen_attachment_bytes;
        snapshot.layer_attachment_bytes = stats.layer_attachment_bytes;
        snapshot.backdrop_attachment_bytes = stats.backdrop_attachment_bytes;
        snapshot.peak_vram_estimate_bytes = stats.peak_vram_estimate_bytes;
        snapshot.backdrop_copy_bytes = stats.backdrop_copy_bytes;
        snapshot.deferred_glyph_rasters = stats.deferred_glyph_rasters;
        snapshot.glyph_evictions = stats.glyph_evictions;
        snapshot.reclaimed_atlas_tiles = stats.reclaimed_tiles;
        snapshot.custom_materials = stats.custom_materials;
    })
}

#[cfg(feature = "backend-wgpu")]
impl WindowEncoder<'_> {
    fn record_and_submit(
        self,
        renderer: &mut fret_wgpu::WgpuUiRenderer,
        #[cfg(feature = "vello")] prepass: fret_wgpu::VelloPrepass<'_>,
        draw: WindowDraw<'_>,
        trace: impl FnOnce(&StagingUploadToken<'_>),
        slots: impl for<'pass> FnMut(fret_wgpu::RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<Option<SubmittedWindow>, HostError> {
        let submit = |renderer: &mut fret_wgpu::WgpuUiRenderer| {
            self.submit_ring(renderer, draw, trace, slots)
        };
        #[cfg(feature = "vello")]
        return renderer.submit_ring_with_vello(prepass, submit);
        #[cfg(not(feature = "vello"))]
        submit(renderer).map(|result| result.map(|(_, frame)| frame))
    }

    pub(super) fn submit_ring(
        self,
        renderer: &mut fret_wgpu::WgpuUiRenderer,
        draw: WindowDraw<'_>,
        trace: impl FnOnce(&StagingUploadToken<'_>),
        slots: impl for<'pass> FnMut(fret_wgpu::RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<Option<(fret_wgpu::SubmissionReceipt, SubmittedWindow)>, HostError> {
        let Self {
            mut encoder,
            scopes,
            device,
            queue,
            errors,
            submissions,
            staging,
        } = self;
        let WindowDraw {
            profiler,
            pass,
            texture,
            clear_color,
            list,
            screen,
            fonts,
            crisp_edges,
            text_render_mode,
            #[cfg(feature = "devtools")]
            measure_upload,
        } = draw;
        let result = (|| {
            #[cfg(feature = "devtools")]
            let upload_started = measure_upload.then(Instant::now);
            let mut phase = ProfileGuard::new(profiler, ProfileSpan::Prepare);
            staging.begin_frame().map_err(RenderError::from)?;
            pass.use_host_surface_debug_labels();
            let staged = {
                let mut frame_encoder =
                    EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_UPLOAD);
                let mut config = fret_wgpu::PrepareConfig::new()
                    .with_fonts(fonts)
                    .with_attachment_extent([texture.width(), texture.height()])
                    .with_crisp_edges(crisp_edges)
                    .with_text_render_mode(text_render_mode);
                if let Some(trace) = submissions.startup_observer() {
                    config = config.with_shared_startup_observer(trace);
                }
                renderer.prepare_ring(
                    pass,
                    list,
                    PassTargetKey::new(texture.format()),
                    screen,
                    FrameRingUpload::new(&mut frame_encoder, staging),
                    config,
                )?
            };
            #[cfg(feature = "devtools")]
            let upload = upload_started.map_or(Duration::ZERO, |started| started.elapsed());
            #[cfg(feature = "devtools")]
            let prepare = staged
                .prepare_reuse_outcome()
                .map(crate::session::inspector::renderer_prepare_attribution);
            trace(&staged);
            let index =
                staged.submit_with_recording(|renderer, state| -> Result<_, HostError> {
                    phase.transition(ProfileSpan::Record);
                    let layers = {
                        let mut frame_encoder =
                            EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_FRAME);
                        WindowGpu::record_staged(
                            renderer,
                            state,
                            FrameRingUpload::new(&mut frame_encoder, staging),
                            texture,
                            clear_color,
                            slots,
                        )?
                    };
                    drop(phase);
                    let index =
                        submit_encoder(submissions, (device, queue), errors, scopes, encoder)?;
                    if let Some(index) = &index {
                        layers.submitted(index);
                    }
                    Ok(index)
                })?;
            Ok(index.map(|index| {
                (
                    index,
                    SubmittedWindow {
                        #[cfg(feature = "devtools")]
                        upload,
                        #[cfg(feature = "devtools")]
                        prepare,
                    },
                )
            }))
        })();
        // The encoder and all unacknowledged tokens are dropped before recycling.
        if !matches!(result, Ok(Some(_))) {
            staging.abort_unsubmitted();
        }
        if matches!(
            result,
            Err(HostError::Render(RenderError::Staging(
                StagingError::DeviceLost
            )))
        ) || !errors.is_lost() && staging.recall().is_err()
        {
            errors.request_recovery("staging ring device lost");
        }
        if errors.is_lost() {
            staging.mark_device_lost();
            return Ok(None);
        }
        result
    }
}

#[cfg(feature = "backend-wgpu")]
fn submit_encoder(
    submissions: &mut WindowSubmissions,
    (device, queue): (&wgpu::Device, &wgpu::Queue),
    errors: &std::sync::Arc<DeviceErrorState>,
    scopes: &mut Option<GpuErrorScopes>,
    encoder: wgpu::CommandEncoder,
) -> Result<Option<fret_wgpu::SubmissionReceipt>, HostError> {
    let Some(command_buffer) = errors.if_live(|| encoder.finish()) else {
        return Ok(None);
    };
    if !validate_encoding(errors, scopes)? {
        return Ok(None);
    }
    let scopes = GpuErrorScopes::new(device);
    let receipt = submissions.submit(queue, command_buffer);
    let accepted = validate_scopes(errors, scopes)?;
    let has_native_index =
        receipt.index().is_some() || device.adapter_info().backend == wgpu::Backend::BrowserWebGpu;
    // Check error scopes and require a submission index on non-WebGPU backends
    // (a lost native device bypasses error scopes and returns None).
    Ok((accepted && has_native_index).then_some(receipt))
}

#[cfg(feature = "backend-wgpu")]
fn validate_encoding(
    errors: &std::sync::Arc<DeviceErrorState>,
    scopes: &mut Option<GpuErrorScopes>,
) -> Result<bool, HostError> {
    match scopes.take() {
        Some(scopes) => validate_scopes(errors, scopes),
        None => Ok(!errors.is_lost()),
    }
}

#[cfg(feature = "backend-wgpu")]
pub(super) fn validate_scopes(
    errors: &std::sync::Arc<DeviceErrorState>,
    scopes: GpuErrorScopes,
) -> Result<bool, HostError> {
    // Release the scopes in stack order even when loss suppresses the result.
    let error = scopes.resolve();
    validate_submission(errors, || match error {
        Some(wgpu::Error::OutOfMemory { .. }) => {
            errors.request_recovery("out of memory while encoding or submitting a window frame");
            None
        }
        error => error.map(gpu_error),
    })
}

impl<A: HostApp> Driver<A> {
    #[cfg(feature = "backend-wgpu")]
    pub(super) fn redraw_gpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        (mut admitted, deferred): (Option<AdmittedWindowFrame>, Option<SurfaceId>),
        commands: &mut Vec<HostCommand>,
        #[cfg(feature = "devtools")] latency: Option<FrameLatency>,
    ) -> Result<(), HostError> {
        let host = &mut self.session;
        let (Some(window), Some(gpu)) = (
            live_window(&mut host.windows, id),
            host.rendering.gpu.as_mut(),
        ) else {
            return Ok(());
        };
        let pixels = window.coordinates.pixels;
        if window.gpu.is_none() {
            let size = window.window.surface_size();
            if size.width == 0 || size.height == 0 {
                return Ok(());
            }
            let instance = host
                .rendering
                .instance
                .as_ref()
                .ok_or(HostError::BackendUnavailable)?;
            let surface = match crate::surface::create_surface(instance, window.window.clone()) {
                Ok(surface) => surface,
                Err(error) => return self.recover_popup_presentation(event_loop, id, error.into()),
            };
            let result =
                WindowGpu::new_with_policy(surface, gpu, size.into(), window.swapchain_policy());
            let configured = window.surface_schedule.finish_configuration(
                result,
                &mut window.gpu,
                Instant::now(),
            );
            let graphics = match configured {
                Ok(Some(graphics)) => graphics,
                Ok(None) => return Ok(()),
                Err(error) => return self.recover_popup_presentation(event_loop, id, error),
            };
            window.install_gpu(graphics, size);
        }
        match window.configure_surface(gpu, Instant::now()) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(error) => return self.recover_popup_presentation(event_loop, id, error),
        }
        let Some((frame, scopes)) = acquire_window_texture(window, gpu)? else {
            return Ok(());
        };
        let errors = gpu.errors.clone();
        let mut scopes = Some(scopes);
        let admitted = if let Some(surface) = deferred {
            match host
                .surfaces
                .get_mut(&surface)
                .ok_or(HostError::MissingSurface(surface))
            {
                Ok((ui, _)) => begin_window_frame(
                    window,
                    surface,
                    ui,
                    &mut self.app,
                    &mut host.text,
                    &mut RedrawActions {
                        profiler: &mut host.profiler,
                        services: (
                            &mut host.clipboard,
                            &mut host.on_action,
                            &mut host.rendering.uploads,
                        )
                            .into(),
                        commands,
                    },
                )
                .map(|(input, clock)| {
                    Some(AdmittedWindowFrame {
                        surface,
                        input,
                        clock,
                    })
                }),
                Err(error) => Err(error),
            }
        } else {
            if pixels != window.coordinates.pixels
                && let Some(admitted) = &mut admitted
                && let Some((ui, _)) = host.surfaces.get(&admitted.surface)
            {
                admitted.input = window.frame_input(ui, admitted.clock.dt_seconds);
            }
            Ok(admitted)
        };
        let result = match admitted {
            Ok(admitted) if id == HostWindowId::PRIMARY && host.dock.is_some() => {
                let _ = admitted;
                self.redraw_dock_wgpu(
                    event_loop,
                    frame,
                    &mut scopes,
                    commands,
                    #[cfg(feature = "devtools")]
                    latency,
                )
            }
            Ok(admitted) => self.redraw_wgpu(
                event_loop,
                id,
                admitted,
                frame,
                &mut scopes,
                #[cfg(feature = "devtools")]
                latency,
            ),
            Err(error) => {
                // Discard the unpresented texture before popping the frame's GPU error scopes.
                drop(frame);
                Err(error)
            }
        };
        // A renderer or application error can discard the encoder before submission.
        if !validate_encoding(&errors, &mut scopes)? {
            return Ok(());
        }
        result
    }

    #[cfg(feature = "backend-wgpu")]
    fn redraw_wgpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        admitted: Option<AdmittedWindowFrame>,
        frame: wgpu::SurfaceTexture,
        scopes: &mut Option<GpuErrorScopes>,
        #[cfg(feature = "devtools")] latency: Option<FrameLatency>,
    ) -> Result<(), HostError> {
        let host = &mut self.session;
        let (Some(window), Some(gpu)) = (
            live_window(&mut host.windows, id),
            host.rendering.gpu.as_mut(),
        ) else {
            return Ok(());
        };
        let Some(AdmittedWindowFrame {
            surface,
            mut input,
            clock,
        }) = admitted
        else {
            if let Some(clear_color) = window.gpu.as_ref().map(|graphics| graphics.clear_color)
                && present_clear(window, gpu, frame, clear_color, scopes)?
            {
                window.clear_compositor_layers(id, &mut self.app);
            }
            return Ok(());
        };
        let (ui, _) = host
            .surfaces
            .get_mut(&surface)
            .ok_or(HostError::MissingSurface(surface))?;
        let screen = input.render_surface();
        let mut encoder = gpu
            .device
            .create_command_encoder(&debug_labels::encoder_descriptor(
                debug_labels::ENCODER_HOST_FRAME,
            ));
        let mut frame_encoder =
            EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_FRAME);
        let revision = ui.store.value_revision();
        let target = window
            .gpu
            .as_ref()
            .ok_or(HostError::WindowUnavailable(id))?
            .composition_target();
        self.app.prepare_gpu_target(surface, gpu, target);
        let FrameRequests { redraw, siblings } =
            self.app
                .before_frame(surface, ui, gpu, &mut frame_encoder, input, &mut host.text);
        if gpu.errors.is_lost() {
            return Ok(());
        }
        #[cfg(feature = "vello")]
        let mut prepass = host
            .rendering
            .vectors
            .get_or_insert_with(|| fret_wgpu::VelloLayerRenderer::new(&gpu.device, &gpu.queue))
            .begin_prepass();
        #[cfg(feature = "vello")]
        {
            let vector = VectorFrame::new(&mut prepass, &mut frame_encoder, screen);
            let vector = match scopes.as_mut() {
                Some(scopes) => vector.with_validation(&gpu.device, &mut scopes.validation),
                None => vector,
            };
            self.app.vector_frame(surface, ui, vector)?;
        }
        drop(frame_encoder);
        ui.request_publication_after(revision);
        if !window.popup_frame_is_current(ui) {
            return Ok(());
        }
        #[cfg(feature = "devtools")]
        let upload_start = ui.inspector.measure();
        sync_gpu_uploads(
            gpu,
            &host.rendering.uploads,
            profile_sink(&mut host.profiler),
        )?;
        #[cfg(feature = "devtools")]
        let upload = upload_start.map_or(Duration::ZERO, |start| start.elapsed());
        let result = step_window_frame(
            window,
            surface,
            ui,
            &mut self.app,
            &mut host.text,
            (&mut input, clock),
            profile_sink(&mut host.profiler),
        )?;
        if !window.popup_layout_is_current(ui) {
            return Ok(());
        }
        let graphics = window
            .gpu
            .as_mut()
            .ok_or(HostError::WindowUnavailable(id))?;
        let target = PassTargetKey::new(graphics.config.format);
        #[cfg(feature = "devtools")]
        let inspector_trace = ui.inspector_wants_batch_trace();
        #[cfg(not(feature = "devtools"))]
        let inspector_trace = false;
        let app_trace = self.app.wants_batch_trace(surface);
        window.batch_candidate.clear();
        let mut continuous =
            host.driver
                .continues(surface, false, self.app.sim_clock_active(surface));
        window.compositor_frame.placements.clear();
        let paper_white = graphics.paper_white;
        let Some(submitted) = (WindowEncoder {
            encoder,
            scopes,
            device: &gpu.device,
            queue: &gpu.queue,
            errors: &gpu.errors,
            submissions: &mut gpu.submissions,
            staging: &mut gpu.staging,
        })
        .record_and_submit(
            &mut gpu.renderer,
            #[cfg(feature = "vello")]
            prepass,
            WindowDraw {
                profiler: profile_sink(&mut host.profiler),
                pass: &mut graphics.pass,
                texture: &frame.texture,
                clear_color: graphics.clear_color,
                list: &ui.list,
                screen,
                fonts: &host.text,
                crisp_edges: window.options.crisp_edges,
                text_render_mode: window.options.text_render_mode,
                #[cfg(feature = "devtools")]
                measure_upload: ui.inspector.captures_perf(),
            },
            |staged| {
                if app_trace {
                    window.batch_candidate.extend(staged.batch_trace());
                } else if inspector_trace {
                    window
                        .batch_candidate
                        .extend(staged.batch_trace().take(512));
                }
            },
            host.rendering.slots.same_pass_callback(
                |id| Some((surface, id)),
                target,
                paper_white,
                (&gpu.device, &gpu.queue),
                &mut window.compositor_frame.placements,
                |surface| continuous |= host.driver.continues(surface, true, false),
            ),
        )?
        else {
            return Ok(());
        };
        #[cfg(not(feature = "devtools"))]
        let _ = submitted;
        let stats = recorded_frame(
            &graphics.pass,
            &mut window.surface_schedule,
            &mut continuous,
        );
        if gpu.errors.is_lost() {
            return Ok(());
        }
        window.window.pre_present_notify();
        gpu.queue.present(frame);
        if let Some(trace) = &host.driver.startup {
            trace.phases().cache_attached = gpu.renderer.pipeline_cache().is_some();
        }
        gpu.submissions.note_presented();
        window.texture_revision = host.rendering.uploads.revision();
        let presented_at = Instant::now();
        host.driver.note_presented(presented_at, id, surface);
        ui.frame_stats = stats;
        if app_trace {
            self.app
                .batch_trace(surface, &mut window.batch_candidate.iter().cloned());
        }
        #[cfg(feature = "devtools")]
        {
            fret_devtools::DevTools::publish_renderer_stats(
                &ui.tree,
                ui.root,
                Some(renderer_stats_snapshot(stats)),
            );
            if inspector_trace {
                ui.inspector
                    .publish_batches(&mut ui.tree, ui.root, &window.batch_candidate);
            }
            ui.inspector.record_presented(
                upload + submitted.upload,
                latency.map_or(Duration::ZERO, |latency| {
                    presented_at.saturating_duration_since(latency.started)
                }),
                latency.map_or(Duration::ZERO, |latency| latency.budget),
                submitted.prepare,
            );
        }
        if redraw_after_frame(ui, redraw, result) || continuous {
            window.request_redraw();
        }
        self.finish_window_frame(
            event_loop,
            id,
            surface,
            siblings,
            PresentedStats::wgpu(stats),
        );
        Ok(())
    }

    #[cfg(feature = "backend-wgpu")]
    fn redraw_dock_wgpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        frame: wgpu::SurfaceTexture,
        scopes: &mut Option<GpuErrorScopes>,
        commands: &mut Vec<HostCommand>,
        #[cfg(feature = "devtools")] latency: Option<FrameLatency>,
    ) -> Result<(), HostError> {
        self.redraw_dock(event_loop, |host, app, display, siblings| {
            let window = host
                .windows
                .get_mut(&HostWindowId::PRIMARY)
                .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?;
            let dock = host.dock.as_mut().ok_or(HostError::Dock)?;
            let gpu = host
                .rendering
                .gpu
                .as_mut()
                .ok_or(HostError::BackendUnavailable)?;
            let screen = window.coordinates.surface();
            let mut encoder = gpu
                .device
                .create_command_encoder(&debug_labels::encoder_descriptor(
                    debug_labels::ENCODER_HOST_FRAME,
                ));
            let mut frame_encoder =
                EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_FRAME);
            #[cfg(feature = "vello")]
            let mut prepass = host
                .rendering
                .vectors
                .get_or_insert_with(|| fret_wgpu::VelloLayerRenderer::new(&gpu.device, &gpu.queue))
                .begin_prepass();
            let mut continuous = false;
            let target = window
                .gpu
                .as_ref()
                .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?
                .composition_target();
            let composed = compose_dock(
                dock,
                display,
                window,
                (&mut host.surfaces, app),
                (
                    &mut host.text,
                    &mut RedrawActions {
                        profiler: &mut host.profiler,
                        services: (
                            &mut host.clipboard,
                            &mut host.on_action,
                            &mut host.rendering.uploads,
                        )
                            .into(),
                        commands,
                    },
                    siblings,
                ),
                |app, surface, ui, input, text| {
                    continuous |=
                        host.driver
                            .continues(surface, false, app.sim_clock_active(surface));
                    app.prepare_gpu_target(surface, gpu, target);
                    let requests =
                        app.before_frame(surface, ui, gpu, &mut frame_encoder, input, text);
                    #[cfg(feature = "vello")]
                    {
                        let vector = VectorFrame::new(
                            &mut prepass,
                            &mut frame_encoder,
                            input.render_surface(),
                        );
                        let vector = match scopes.as_mut() {
                            Some(scopes) => {
                                vector.with_validation(&gpu.device, &mut scopes.validation)
                            }
                            None => vector,
                        };
                        app.vector_frame(surface, ui, vector)?;
                    }
                    Ok(requests)
                },
            )?;
            drop(frame_encoder);
            if gpu.errors.is_lost() {
                return Ok(None);
            }
            #[cfg(feature = "devtools")]
            let any_captures_perf = display.all_panes().any(|pane| {
                host.surfaces
                    .get(&display.surface_id(dock, pane.item()))
                    .is_some_and(|(ui, _)| ui.inspector.captures_perf())
            });
            #[cfg(feature = "devtools")]
            let any_inspector_trace = display.all_panes().any(|pane| {
                host.surfaces
                    .get(&display.surface_id(dock, pane.item()))
                    .is_some_and(|(ui, _)| ui.inspector_wants_batch_trace())
            });
            #[cfg(feature = "devtools")]
            let upload_start = any_captures_perf.then(Instant::now);
            sync_gpu_uploads(
                gpu,
                &host.rendering.uploads,
                profile_sink(&mut host.profiler),
            )?;
            #[cfg(feature = "devtools")]
            let upload = upload_start.map_or(Duration::ZERO, |start| start.elapsed());
            let graphics = window
                .gpu
                .as_mut()
                .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?;
            let target = PassTargetKey::new(graphics.config.format);
            window.batch_candidate.clear();
            window.compositor_frame.placements.clear();
            let paper_white = graphics.paper_white;
            let Some(submitted) = (WindowEncoder {
                encoder,
                scopes,
                device: &gpu.device,
                queue: &gpu.queue,
                errors: &gpu.errors,
                submissions: &mut gpu.submissions,
                staging: &mut gpu.staging,
            })
            .record_and_submit(
                &mut gpu.renderer,
                #[cfg(feature = "vello")]
                prepass,
                WindowDraw {
                    profiler: profile_sink(&mut host.profiler),
                    pass: &mut graphics.pass,
                    texture: &frame.texture,
                    clear_color: graphics.clear_color,
                    list: &dock.list,
                    screen,
                    fonts: &host.text,
                    crisp_edges: window.options.crisp_edges,
                    text_render_mode: window.options.text_render_mode,
                    #[cfg(feature = "devtools")]
                    measure_upload: any_captures_perf,
                },
                |staged| {
                    #[cfg(feature = "devtools")]
                    if any_inspector_trace {
                        window
                            .batch_candidate
                            .extend(staged.batch_trace().take(512));
                    }
                    #[cfg(not(feature = "devtools"))]
                    let _ = staged;
                },
                host.rendering.slots.same_pass_callback(
                    |id| dock.slot_placements.get(id as usize).copied(),
                    target,
                    paper_white,
                    (&gpu.device, &gpu.queue),
                    &mut window.compositor_frame.placements,
                    |surface| continuous |= host.driver.continues(surface, true, false),
                ),
            )?
            else {
                return Ok(None);
            };
            #[cfg(not(feature = "devtools"))]
            let _ = submitted;
            let stats = recorded_frame(
                &graphics.pass,
                &mut window.surface_schedule,
                &mut continuous,
            );
            if gpu.errors.is_lost() {
                return Ok(None);
            }
            window.window.pre_present_notify();
            gpu.queue.present(frame);
            if let Some(trace) = &host.driver.startup {
                trace.phases().cache_attached = gpu.renderer.pipeline_cache().is_some();
            }
            gpu.submissions.note_presented();
            window.texture_revision = host.rendering.uploads.revision();
            let presented_at = Instant::now();
            host.driver.note_presented(
                presented_at,
                HostWindowId::PRIMARY,
                window.active.unwrap_or(SurfaceId::ROOT),
            );
            #[cfg(feature = "devtools")]
            {
                let renderer_stats = Some(renderer_stats_snapshot(stats));
                for pane in display.all_panes() {
                    if let Some((ui, _)) = host
                        .surfaces
                        .get_mut(&display.surface_id(dock, pane.item()))
                    {
                        fret_devtools::DevTools::publish_renderer_stats(
                            &ui.tree,
                            ui.root,
                            renderer_stats,
                        );
                        if ui.inspector_wants_batch_trace() {
                            let origin = [pane.layout_bounds().x, pane.layout_bounds().y];
                            ui.inspector.publish_pane_batches(
                                &mut ui.tree,
                                ui.root,
                                pane.clip(),
                                origin,
                                &window.batch_candidate,
                            );
                        }
                        ui.inspector.record_presented(
                            upload + submitted.upload,
                            latency.map_or(Duration::ZERO, |latency| {
                                presented_at.saturating_duration_since(latency.started)
                            }),
                            latency.map_or(Duration::ZERO, |latency| latency.budget),
                            submitted.prepare,
                        );
                    }
                }
            }
            if continuous {
                window.request_redraw();
            }
            Ok(Some((PresentedFrame::wgpu(host, stats), composed)))
        })
    }
}

#[cfg(feature = "backend-wgpu")]
fn present_clear(
    window: &crate::session::window::NativeWindow,
    gpu: &mut crate::session::SharedGpuContext,
    frame: wgpu::SurfaceTexture,
    clear_color: wgpu::Color,
    scopes: &mut Option<GpuErrorScopes>,
) -> Result<bool, HostError> {
    let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(debug_labels::VIEW_HOST_SURFACE),
        ..Default::default()
    });
    let mut encoder = gpu
        .device
        .create_command_encoder(&debug_labels::encoder_descriptor(
            debug_labels::ENCODER_HOST_FRAME,
        ));
    let mut frame_encoder = EncoderDebugGroup::new(&mut encoder, debug_labels::GROUP_HOST_FRAME);
    drop(
        frame_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(debug_labels::PASS_HOST_CLEAR),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear_color),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }),
    );
    drop(frame_encoder);
    if submit_encoder(
        &mut gpu.submissions,
        (&gpu.device, &gpu.queue),
        &gpu.errors,
        scopes,
        encoder,
    )?
    .is_none()
        || !gpu.recall_staging()
    {
        return Ok(false);
    }
    window.window.pre_present_notify();
    gpu.queue.present(frame);
    Ok(true)
}
