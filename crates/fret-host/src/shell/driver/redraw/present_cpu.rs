//! Software window and dock presentation, damage and simulation pacing.

use super::*;

#[cfg(feature = "backend-cpu")]
pub(super) fn cpu_frame_damage(
    ui: &HostedSurface,
    result: SurfaceFrameResult,
    force: bool,
) -> DamageRegion {
    if force {
        DamageRegion::FULL
    } else if result.repainted() {
        ui.paint_cache.damage_region()
    } else {
        DamageRegion::EMPTY
    }
}

#[cfg(feature = "backend-cpu")]
fn schedule_cpu_sim(window: &mut NativeWindow, continuous: bool) {
    // A retained software frame can have no pixel damage, so it cannot rely on
    // the presentation backend to pace the next step.
    window.sim_frame_at = continuous
        .then(|| window.frame.unwrap_or_else(Instant::now) + Duration::from_nanos(16_666_667));
}

impl<A: HostApp> Driver<A> {
    #[cfg(feature = "backend-cpu")]
    pub(super) fn redraw_cpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        admitted: Option<AdmittedWindowFrame>,
        commands: &mut Vec<HostCommand>,
        #[cfg(feature = "devtools")] latency: FrameLatency,
    ) -> Result<(), HostError> {
        if id == HostWindowId::PRIMARY && self.session.dock.is_some() {
            return self.redraw_dock_cpu(
                event_loop,
                commands,
                #[cfg(feature = "devtools")]
                latency,
            );
        }
        let host = &mut self.session;
        let (Some(window), Some(cpu)) = (
            live_window(&mut host.windows, id),
            host.rendering.cpu.as_mut(),
        ) else {
            return Ok(());
        };
        window.sim_frame_at = None;
        let size = window.coordinates.pixels;
        let clear_color = window.options.clear_color;
        let Some(AdmittedWindowFrame {
            surface,
            mut input,
            clock,
        }) = admitted
        else {
            let frame = PresentFrame {
                list: &DrawList::new(),
                size,
                scale_factor: window.coordinates.scale() as f32,
                damage: DamageRegion::EMPTY,
                fonts: &host.text,
            };
            window
                .cpu
                .as_mut()
                .ok_or(HostError::WindowUnavailable(id))?
                .present(cpu, None, clear_color, frame, || true)?;
            window.reveal();
            return Ok(());
        };
        let (ui, _) = host
            .surfaces
            .get_mut(&surface)
            .ok_or(HostError::MissingSurface(surface))?;
        #[cfg(feature = "devtools")]
        ui.inspector.clear_batches(&mut ui.tree, ui.root);
        let revision = ui.store.value_revision();
        let FrameRequests { redraw, siblings } =
            self.app
                .before_cpu_frame(surface, ui, cpu, input, &mut host.text);
        ui.request_publication_after(revision);
        if !window.popup_frame_is_current(ui) {
            return Ok(());
        }
        ui.paint_cache.enable_damage_tracking();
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
        #[cfg(feature = "devtools")]
        let upload_start = ui.inspector.measure();
        cpu.sync_uploads(&host.rendering.uploads)?;
        cpu.renderer.set_crisp_edges(host.config.crisp_edges);
        cpu.renderer
            .glyph_cache_mut()
            .set_text_render_mode(host.config.text_render_mode);
        #[cfg(feature = "devtools")]
        let upload = upload_start.map_or(Duration::ZERO, |start| start.elapsed());
        let frame = PresentFrame {
            list: &ui.list,
            size,
            scale_factor: input.scale_factor(),
            damage: cpu_frame_damage(ui, result, input.force_extract || window.pending.is_some()),
            fonts: &host.text,
        };
        let stats = match window
            .cpu
            .as_mut()
            .ok_or(HostError::WindowUnavailable(id))?
            .present(
                cpu,
                Some(ui.paint_identity(surface)),
                clear_color,
                frame,
                || true,
            ) {
            Ok(stats) => stats,
            Err(error) => return self.recover_popup_presentation(event_loop, id, error.into()),
        };
        if stats.is_some() {
            window.texture_revision = host.rendering.uploads.revision();
            let presented_at = Instant::now();
            host.driver.note_presented(presented_at, id, surface);
            #[cfg(feature = "devtools")]
            {
                fret_devtools::DevTools::publish_renderer_stats(&ui.tree, ui.root, None);
                ui.inspector.record_presented(
                    upload,
                    presented_at.saturating_duration_since(latency.started),
                    latency.budget,
                    None,
                );
            }
        } else {
            #[cfg(feature = "devtools")]
            ui.inspector.complete_frame(Some(upload));
        }
        schedule_cpu_sim(
            window,
            host.driver
                .continues(surface, false, self.app.sim_clock_active(surface)),
        );
        if redraw_after_frame(ui, redraw, result) {
            window.request_redraw();
        }
        self.finish_window_frame(
            event_loop,
            id,
            surface,
            siblings,
            PresentedStats::cpu(stats),
        );
        Ok(())
    }

    #[cfg(feature = "backend-cpu")]
    fn redraw_dock_cpu(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        commands: &mut Vec<HostCommand>,
        #[cfg(feature = "devtools")] latency: FrameLatency,
    ) -> Result<(), HostError> {
        self.redraw_dock(event_loop, |host, app, display, siblings| {
            let window = host
                .windows
                .get_mut(&HostWindowId::PRIMARY)
                .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?;
            let dock = host.dock.as_mut().ok_or(HostError::Dock)?;
            let cpu = host
                .rendering
                .cpu
                .as_mut()
                .ok_or(HostError::BackendUnavailable)?;
            window.sim_frame_at = None;
            let mut continuous = false;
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
                    Ok(app.before_cpu_frame(surface, ui, cpu, input, text))
                },
            )?;
            #[cfg(feature = "devtools")]
            let upload_start = Instant::now();
            cpu.sync_uploads(&host.rendering.uploads)?;
            cpu.renderer.set_crisp_edges(host.config.crisp_edges);
            cpu.renderer
                .glyph_cache_mut()
                .set_text_render_mode(host.config.text_render_mode);
            #[cfg(feature = "devtools")]
            let upload = upload_start.elapsed();
            let mut damage = dock.cpu_damage.finish(window.coordinates.mapping());
            if host
                .rendering
                .uploads
                .has_updates_for(&dock.list, window.texture_revision)
                || !damage.is_empty()
                    && dock
                        .list
                        .commands()
                        .iter()
                        .any(|cmd| matches!(cmd, fret_render::DrawCmd::BackdropBlur { .. }))
            {
                damage = DamageRegion::FULL;
            }
            let frame = PresentFrame {
                list: &dock.list,
                size: window.coordinates.pixels,
                scale_factor: window.coordinates.scale() as f32,
                damage,
                fonts: &host.text,
            };
            let window_cpu = window
                .cpu
                .as_mut()
                .ok_or(HostError::WindowUnavailable(HostWindowId::PRIMARY))?;
            let stats =
                window_cpu.present(cpu, None, window.options.clear_color, frame, || true)?;
            if stats.is_none() && window_cpu.has_pending_present() {
                composed.abort(&mut dock.staged_panes);
                return Ok(None);
            }
            dock.cpu_damage.commit();
            schedule_cpu_sim(window, continuous);
            if stats.is_some() {
                window.texture_revision = host.rendering.uploads.revision();
                let presented_at = Instant::now();
                host.driver.note_presented(
                    presented_at,
                    HostWindowId::PRIMARY,
                    window.active.unwrap_or(SurfaceId::ROOT),
                );
                #[cfg(feature = "devtools")]
                for pane in display.all_panes() {
                    if let Some((ui, _)) = host
                        .surfaces
                        .get_mut(&display.surface_id(dock, pane.item()))
                    {
                        fret_devtools::DevTools::publish_renderer_stats(&ui.tree, ui.root, None);
                        ui.inspector.record_presented(
                            upload,
                            presented_at.saturating_duration_since(latency.started),
                            latency.budget,
                            None,
                        );
                    }
                }
            }
            Ok(Some((PresentedFrame::Cpu(stats), composed)))
        })
    }
}
