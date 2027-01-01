use std::collections::HashMap;
use std::time::Instant;

use dockspace::ItemId;
use fret_core::input::{
    InputDeviceId, PointerPhase as Mouse, ScrollPhase, ScrollSessionState, ScrollSourceId,
};
use fret_dockspace::PaneCapture;
use winit::event_loop::ActiveEventLoop;

use super::super::Driver;
use crate::session::HostApp;
use crate::session::input::{MOMENTUM_HANDOFF_WINDOW, NativeScroll, ScrollMotion};
use crate::{HostWindowId, SurfaceId};

#[derive(Clone, Copy)]
pub(in crate::session::driver) enum ScrollReceiver {
    Pane(PaneCapture),
    Dock,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(in crate::session::driver) enum DockGestureKind {
    Pinch,
    Rotate,
}

#[derive(Clone, Copy)]
pub(in crate::session::driver) struct DockGestureStream {
    pub(in crate::session::driver) device: InputDeviceId,
    pub(in crate::session::driver) pointer: fret_core::PointerId,
    pub(in crate::session::driver) kind: DockGestureKind,
    pub(in crate::session::driver) receiver: ScrollReceiver,
}

type GestureKey = (InputDeviceId, fret_core::PointerId, DockGestureKind);

#[derive(Default)]
pub(in crate::session) struct DockGestures {
    pub(in crate::session::driver) sequences: HashMap<GestureKey, DockGestureStream>,
}

impl DockGestures {
    pub(in super::super) fn retire(
        &mut self,
        mut matches: impl FnMut(ScrollReceiver) -> bool,
    ) -> Vec<DockGestureStream> {
        let mut retired = Vec::new();
        for stream in self.sequences.values_mut() {
            if !matches!(stream.receiver, ScrollReceiver::Blocked) && matches(stream.receiver) {
                retired.push(*stream);
                stream.receiver = ScrollReceiver::Blocked;
            }
        }
        retired
    }

    pub(in super::super) fn take_active(
        &mut self,
        contact: (InputDeviceId, fret_core::PointerId),
        kind: DockGestureKind,
    ) -> Option<DockGestureStream> {
        let key = (contact.0, contact.1, kind);
        if self
            .sequences
            .get(&key)
            .is_some_and(|stream| !matches!(stream.receiver, ScrollReceiver::Blocked))
        {
            self.sequences.remove(&key)
        } else {
            None
        }
    }

    pub(in super::super) fn sample(
        &mut self,
        contact: (InputDeviceId, fret_core::PointerId),
        kind: DockGestureKind,
        phase: ScrollPhase,
    ) -> Option<ScrollReceiver> {
        let key = (contact.0, contact.1, kind);
        match phase {
            ScrollPhase::Started => {
                self.sequences.remove(&key);
                None
            }
            ScrollPhase::Moved => self.sequences.get(&key).map(|stream| stream.receiver),
            ScrollPhase::Ended | ScrollPhase::Cancelled => {
                self.sequences.remove(&key).map(|stream| stream.receiver)
            }
        }
    }

    pub(in super::super) fn remember(
        &mut self,
        contact: (InputDeviceId, fret_core::PointerId),
        kind: DockGestureKind,
        phase: ScrollPhase,
        receiver: ScrollReceiver,
    ) {
        let key = (contact.0, contact.1, kind);
        if matches!(phase, ScrollPhase::Started | ScrollPhase::Moved) {
            self.sequences.insert(
                key,
                DockGestureStream {
                    device: contact.0,
                    pointer: contact.1,
                    kind,
                    receiver,
                },
            );
        } else {
            self.sequences.remove(&key);
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::session::driver) struct DockScrollStream {
    pub(in crate::session::driver) source: ScrollSourceId,
    pub(in crate::session::driver) receiver: ScrollReceiver,
    pub(in crate::session::driver) await_until_ns: Option<u64>,
}

type ScrollKey = (InputDeviceId, fret_core::PointerId);

#[derive(Default)]
pub(in crate::session) struct DockScroll {
    pub(in crate::session::driver) sequences: HashMap<ScrollKey, DockScrollStream>,
}

impl DockScroll {
    pub(super) fn retire(
        &mut self,
        mut matches: impl FnMut(ScrollReceiver) -> bool,
    ) -> Vec<DockScrollStream> {
        let mut retired = Vec::new();
        for stream in self.sequences.values_mut() {
            if !matches!(stream.receiver, ScrollReceiver::Blocked) && matches(stream.receiver) {
                retired.push(*stream);
                stream.receiver = ScrollReceiver::Blocked;
            }
        }
        retired
    }

    pub(in crate::session::driver::input) fn ended_surface(
        &self,
        key: ScrollKey,
        hovered: Option<SurfaceId>,
        surface: impl Fn(ItemId) -> SurfaceId,
    ) -> Option<SurfaceId> {
        match self.sequences.get(&key).map(|stream| stream.receiver) {
            Some(ScrollReceiver::Pane(capture)) => Some(surface(capture.placement().item())),
            Some(ScrollReceiver::Dock | ScrollReceiver::Blocked) => None,
            None => hovered,
        }
    }

    pub(super) fn sample(&self, scroll: NativeScroll) -> Option<Option<ScrollReceiver>> {
        let source = scroll.sample.source();
        let phase = scroll.sample.phase();
        let active = self
            .sequences
            .get(&(source.device(), source.pointer()))
            .filter(|stream| stream.source == source);
        let receiver = active.map(|stream| stream.receiver);
        match (scroll.state, phase, receiver) {
            (None, _, _) => Some(None),
            (_, ScrollPhase::Started, _) | (_, ScrollPhase::Moved, None) => Some(None),
            (_, ScrollPhase::Moved | ScrollPhase::Ended | ScrollPhase::Cancelled, Some(_)) => {
                Some(receiver)
            }
            _ => None,
        }
    }

    pub(super) fn remember(&mut self, scroll: NativeScroll, receiver: ScrollReceiver) {
        let Some(state) = scroll.state else {
            return;
        };
        let source = scroll.sample.source();
        let phase = scroll.sample.phase();
        let time_ns = scroll.sample.time_ns();
        let key = (source.device(), source.pointer());
        let awaiting = matches!(phase, ScrollPhase::Ended | ScrollPhase::Moved)
            && state == ScrollSessionState::AwaitMomentum;
        if awaiting || matches!(phase, ScrollPhase::Started | ScrollPhase::Moved) {
            let await_until_ns = awaiting.then(|| {
                self.sequences
                    .get(&key)
                    .filter(|stream| stream.source == source)
                    .and_then(|stream| stream.await_until_ns)
                    .unwrap_or_else(|| {
                        time_ns.saturating_add(MOMENTUM_HANDOFF_WINDOW.as_nanos() as u64)
                    })
            });
            self.sequences.insert(
                key,
                DockScrollStream {
                    source,
                    receiver,
                    await_until_ns,
                },
            );
        } else if self
            .sequences
            .get(&key)
            .is_some_and(|stream| stream.source == source)
        {
            self.sequences.remove(&key);
        }
    }

    pub(in crate::session::driver) fn deadline_ns(&self) -> Option<u64> {
        self.sequences
            .values()
            .filter_map(|stream| stream.await_until_ns)
            .min()
    }
}

impl<A: HostApp> Driver<A> {
    pub(in crate::session::driver) fn cancel_dock_scroll(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: Option<SurfaceId>,
    ) {
        self.cancel_dock_scroll_at(event_loop, surface, Instant::now());
    }

    pub(in crate::session) fn cancel_dock_scroll_at(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        surface: Option<SurfaceId>,
        now: Instant,
    ) {
        self.cancel_dock_scroll_at_impl(event_loop, surface, now);
    }

    pub(in crate::session::driver) fn retire_blocked_scrolls(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        now: Instant,
    ) {
        self.retire_blocked_scrolls_impl(event_loop, now);
    }

    pub(in crate::session::driver) fn expire_dock_scroll(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        now: Instant,
    ) {
        self.expire_dock_scroll_impl(event_loop, now);
    }

    pub(in crate::session::driver::input) fn route_scroll(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        device: InputDeviceId,
        phase_motion: (Mouse, ScrollMotion),
        point: [f32; 2],
        now: Instant,
    ) {
        self.route_scroll_impl(event_loop, id, device, phase_motion, point, now);
    }
}
