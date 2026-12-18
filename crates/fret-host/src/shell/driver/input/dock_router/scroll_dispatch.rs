use super::*;

impl<A: HostApp> Driver<A> {
    pub(super) fn route_scroll_impl(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        device: InputDeviceId,
        (phase, motion): (Mouse, ScrollMotion),
        point: [f32; 2],
        now: Instant,
    ) {
        self.retire_blocked_scrolls(event_loop, now);
        let overlay_excluded = self.session.modal_input_lock().is_some_and(|lock| {
            self.session
                .overlay_surface()
                .is_some_and(|overlay_surface| {
                    lock.blocks_target(&self.session, id, Some(overlay_surface))
                })
        });
        let host = &mut self.session;
        let native = &mut host.drag.native;
        let key = (device, PointerId::Mouse);
        let Some(window) = live_window(&mut host.windows, id) else {
            return;
        };
        let dock = host.dock.as_ref().filter(|_| id == HostWindowId::PRIMARY);
        let previous_source = window.trackpad.source(key);
        let current_surface = if let Some(dock) = dock {
            dock.primary_surface_hit(&host.surfaces, key, point, |_| !overlay_excluded)
                .map(|(surface, _)| surface)
        } else {
            window.active
        };
        let owner_surface = if matches!(phase, Mouse::TrackpadScroll(.., ScrollPhase::Ended))
            && let Some(dock) = dock
        {
            dock.scroll
                .ended_surface(key, current_surface, |item| dock.surface(item))
        } else {
            current_surface
        };
        let surfaces = &host.surfaces;
        let scroll = window.trackpad.sample(
            native,
            key,
            phase,
            point,
            owner_surface,
            now,
            motion,
            |surface| {
                surface
                    .and_then(|surface| surfaces.get(&surface))
                    .is_some_and(|(ui, _)| {
                        previous_source.is_some_and(|source| {
                            ui.tree.scroll_session_state(ui.root, source)
                                == Some(ScrollSessionState::RetiredTail)
                        })
                    })
            },
        );
        let non_dock = dock.is_none();
        if let Some(scroll) = scroll {
            if non_dock
                && scroll.sample.phase == ScrollPhase::Started
                && let Some(source) = previous_source
                && let Some(surface) = owner_surface
            {
                let cancel = NativeScroll::cancel(source, scroll.sample.time_ns);
                self.dispatch_surface_input_at(
                    event_loop,
                    id,
                    surface,
                    cancel.event().into(),
                    InputStamp::Scroll(cancel),
                    now,
                );
            }
            self.dispatch_native_sample_at(
                event_loop,
                id,
                scroll.event().into(),
                InputStamp::Scroll(scroll),
                now,
            );
        }
    }
    pub(super) fn cancel_dock_scroll_at_impl(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: Option<SurfaceId>,
        now: Instant,
    ) {
        let Some(dock) = &mut self.session.dock else {
            return;
        };
        let cancelled: Vec<_> = if let Some(surface) = surface {
            let Some(item) = dock.bound_item(surface) else {
                return;
            };
            dock.scroll.retire(|receiver| {
                matches!(receiver, ScrollReceiver::Pane(capture) if capture.placement.item == item)
            })
        } else {
            dock.scroll
                .sequences
                .drain()
                .map(|(_, stream)| stream)
                .collect()
        };
        self.retire_dock_scroll_streams(event_loop, cancelled, now);
    }

    fn retire_dock_scroll_streams(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        streams: Vec<DockScrollStream>,
        now: Instant,
    ) {
        let time_ns = self.session.drag.native.time_ns(now);
        if let Some(window) = self.session.windows.get_mut(&HostWindowId::PRIMARY) {
            for stream in &streams {
                window.trackpad.retire_source(stream.source, now);
            }
        }
        for stream in streams {
            self.end_dock_scroll_stream(event_loop, stream, time_ns, false, now);
        }
    }

    pub(super) fn retire_blocked_scrolls_impl(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        now: Instant,
    ) {
        let host = &mut self.session;
        let modal = host.modal_input_lock();
        let blocked: Vec<_> = host
            .windows
            .keys()
            .copied()
            .filter(|&id| host.modal_window_blocked(id, modal))
            .collect();
        let block_all = blocked.contains(&HostWindowId::PRIMARY);
        let retired = host.dock.as_mut().map_or_else(Vec::new, |dock| {
            let modal_item = modal
                .and_then(|lock| lock.pane)
                .and_then(|surface| dock.bound_item(surface));
            dock.scroll.retire(|receiver| {
                block_all || modal_item.is_some_and(|modal| {
                    !matches!(receiver, ScrollReceiver::Pane(capture) if capture.placement.item == modal)
                })
            })
        });
        let time_ns = host.drag.native.time_ns(now);
        for id in blocked {
            let docked = id == HostWindowId::PRIMARY && self.session.dock.is_some();
            let Some(window) = live_window(&mut self.session.windows, id) else {
                continue;
            };
            let sources = window.trackpad.retire(now);
            if !docked && let Some(surface) = window.active {
                for source in sources {
                    let cancel = NativeScroll::cancel(source, time_ns);
                    self.dispatch_surface_input_at(
                        event_loop,
                        id,
                        surface,
                        cancel.event().into(),
                        InputStamp::Scroll(cancel),
                        now,
                    );
                }
            }
        }
        self.retire_dock_scroll_streams(event_loop, retired, now);
    }

    pub(super) fn expire_dock_scroll_impl(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        now: Instant,
    ) {
        let Some(dock) = &mut self.session.dock else {
            return;
        };
        let time_ns = self.session.drag.native.time_ns(now);
        let expired: Vec<_> = dock
            .scroll
            .sequences
            .extract_if(|_, stream| {
                stream
                    .await_until_ns
                    .is_some_and(|deadline| time_ns >= deadline)
            })
            .map(|(_, stream)| stream)
            .collect();
        for stream in expired {
            self.end_dock_scroll_stream(event_loop, stream, time_ns, true, now);
        }
    }

    pub(in crate::session::driver) fn end_dock_scroll_stream(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        stream: DockScrollStream,
        time_ns: u64,
        finished: bool,
        now: Instant,
    ) {
        let id = HostWindowId::PRIMARY;
        let source = stream.source;
        if let ScrollReceiver::Pane(capture) = stream.receiver
            && !finished
            && let Some(dock) = &self.session.dock
        {
            let surface = dock.surface(capture.placement.item);
            let scroll = NativeScroll {
                sample: ScrollSample {
                    source,
                    phase: ScrollPhase::Cancelled,
                    delta: [0.0; 2],
                    point: capture.local,
                    time_ns,
                },
                modifiers: Modifiers::default(),
                state: Some(ScrollSessionState::Direct),
            };
            self.dispatch_surface_input_at(
                event_loop,
                id,
                surface,
                scroll.event().into(),
                InputStamp::Scroll(scroll),
                now,
            );
        }
    }
}
