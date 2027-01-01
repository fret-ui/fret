//! Route external file hover and validate drop destinations at delivery.

use std::{iter::successors, path::PathBuf, time::Instant};

use fret_core::input::DropZone;
use fret_core::{DropDestination, InputEvent, NodeId, OccupantId};
use fret_dockspace::{PanePlacement, PointerClearance};
use fret_render::{Rect, SurfaceMapping};
use winit::dpi::PhysicalPosition;
use winit::{event::WindowEvent, event_loop::ActiveEventLoop};

use super::{Driver, InputStamp};
use crate::session::docking::DockContainer;
use crate::session::window::{PlatformWindowSeam, live_window};
use crate::session::{HostApp, HostedSurface};
use crate::{HostWindowId, SurfaceId};

#[cfg(all(test, feature = "backend-cpu"))]
use fret_core::{
    InputResponse, PointerButton, PointerId,
    input::{InputDeviceId, PointerPhase as Mouse},
};
#[cfg(test)]
use {
    crate::session::SurfaceCoordinates,
    dockspace::ItemId,
    fret_core::{CursorIcon, UiTree, text::TextLayoutCache},
};

#[cfg(test)]
#[path = "../test_support/native_dock_input.rs"]
mod dock_input_tests;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::session::driver) struct FileDropHit {
    surface: SurfaceId,
    point: [f32; 2],
    window_mapping: Option<SurfaceMapping>,
    pane: Option<(u64, PanePlacement)>,
}

impl FileDropHit {
    fn receiver(self, surfaces: &crate::session::Surfaces) -> Option<(&HostedSurface, [f32; 2])> {
        let (ui, _) = surfaces.get(&self.surface)?;
        Some((ui.as_ref(), self.point))
    }

    #[cfg(test)]
    fn at(
        dock: Option<&DockContainer>,
        active: Option<SurfaceId>,
        mapping: SurfaceMapping,
        cursor: PhysicalPosition<f64>,
    ) -> Option<Self> {
        let physical = [cursor.x as f32, cursor.y as f32];
        match dock {
            Some(dock) => {
                let frame = dock.presented.as_ref()?;
                let (surface, point) = dock.mouse_pane_hit(frame.mapping.hit_point(physical)?)?;
                let pane = dock.placement(surface)?;
                Some(Self {
                    surface,
                    point,
                    window_mapping: None,
                    pane: Some((dock.pane_presentation(pane)?, pane)),
                })
            }
            None => Some(Self {
                surface: active?,
                point: mapping.hit_point(physical)?,
                window_mapping: Some(mapping),
                pane: None,
            }),
        }
    }

    fn at_with_surfaces(
        dock: Option<&DockContainer>,
        surfaces: &crate::session::Surfaces,
        allow_overlay: bool,
        active: Option<SurfaceId>,
        mapping: SurfaceMapping,
        cursor: PhysicalPosition<f64>,
    ) -> Option<Self> {
        let physical = [cursor.x as f32, cursor.y as f32];
        match dock {
            Some(dock) => {
                let frame = dock.presented.as_ref()?;
                let logical = frame.mapping.hit_point(physical)?;
                let (surface, point) = dock.primary_surface_hit(
                    surfaces,
                    (
                        fret_core::input::InputDeviceId::DEFAULT,
                        fret_core::PointerId::Mouse,
                    ),
                    logical,
                    |_| allow_overlay,
                )?;
                let pane = dock.placement(surface)?;
                Some(Self {
                    surface,
                    point,
                    window_mapping: None,
                    pane: Some((dock.pane_presentation(pane)?, pane)),
                })
            }
            None => Some(Self {
                surface: active?,
                point: mapping.hit_point(physical)?,
                window_mapping: Some(mapping),
                pane: None,
            }),
        }
    }
}

#[derive(Debug)]
pub(in crate::session) struct FileDropTarget {
    pub(in crate::session::driver) cursor: PhysicalPosition<f64>,
    pub(in crate::session::driver) hit: FileDropHit,
    root: OccupantId,
    occupant: OccupantId,
    destination: DropDestination,
    opening: Option<(NodeId, u64)>,
    bounds: Option<Rect>,
}

impl FileDropTarget {
    #[cfg(test)]
    pub(in crate::session) fn capture_test_window(
        ui: &mut HostedSurface,
        mapping: SurfaceMapping,
        cursor: PhysicalPosition<f64>,
    ) -> Option<Self> {
        let hit = FileDropHit::at(None, Some(SurfaceId::ROOT), mapping, cursor)?;
        Self::capture(ui, hit, cursor)
    }

    #[cfg(test)]
    pub(in crate::session) fn point(&self) -> [f32; 2] {
        self.hit.point
    }

    fn opening(ui: &HostedSurface, node: NodeId) -> Option<(NodeId, u64)> {
        successors(Some(node), |&node| ui.tree.parent(node))
            .take_while(|&node| node != ui.root)
            .find_map(|node| Some((node, ui.tree.layer_open_generation(node)?)))
    }

    fn receiver(ui: &HostedSurface, point: [f32; 2]) -> Option<NodeId> {
        ui.tree.external_file_target(ui.root, point)
    }

    fn capture(
        ui: &mut HostedSurface,
        hit: FileDropHit,
        cursor: PhysicalPosition<f64>,
    ) -> Option<Self> {
        let root = ui.tree.occupant_id(ui.root)?;
        let node = Self::receiver(ui, hit.point)?;
        let destination = ui
            .tree
            .capture_drop_destination(ui.root, node, DropZone::Inside)?
            .destination();
        Some(Self {
            cursor,
            hit,
            root,
            occupant: ui.tree.occupant_id(node)?,
            destination,
            opening: Self::opening(ui, node),
            bounds: ui.tree.visual_bounds(node),
        })
    }

    pub(in crate::session) fn surface(&self) -> SurfaceId {
        self.hit.surface
    }

    pub(in crate::session) fn is_live_in(&self, ui: &HostedSurface) -> bool {
        let node = self.occupant.node();
        ui.root == self.root.node()
            && self.root.is_live_in(&ui.tree)
            && self.occupant.is_live_in(&ui.tree)
            && self.destination.is_valid_in(&ui.tree)
            && self.opening == Self::opening(ui, node)
            && self.bounds == ui.tree.visual_bounds(node)
    }

    pub(in crate::session::driver) fn is_current_in(&self, ui: &mut HostedSurface) -> bool {
        self.is_live_in(ui) && Self::receiver(ui, self.hit.point) == Some(self.occupant.node())
    }
}

impl<A: HostApp> Driver<A> {
    pub(super) fn route_file_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        event: WindowEvent,
        now: Instant,
    ) {
        if let WindowEvent::DragDropped { id: offer, .. } = event {
            self.bind_file_drop(id, offer);
            return;
        }
        if matches!(event, WindowEvent::DataTransferReceived { .. }) {
            self.prune_file_drops(now);
        }
        if matches!(event, WindowEvent::DragEntered { .. }) {
            // A compositor can enter the next window before delivering the old leave.
            for (&other, window) in &mut self.session.windows {
                if other != id {
                    window.files.leave();
                }
            }
        }
        let blocked = self.session.modal_blocks_window(id);
        let Some(window) = live_window(&mut self.session.windows, id) else {
            return;
        };
        let negotiation = window.files.negotiation(&event);
        window
            .window
            .file_drag_event(event_loop, &mut window.files, event, !blocked);
        if let Some(offer) = negotiation {
            // Winit's external offers already carry receiving-window coordinates, including
            // on Wayland. A desktop pointer sample could belong to another seat or window.
            let cursor = window.files.drop_position(offer);
            // X11 winit-x11 0.31.0-beta.4 can send XdndStatus before the first
            // DragPosition, so a missing position needs a tentative file action.
            let tentative = cursor.is_none() && self.window_has_file_target(id);
            let hit = cursor.and_then(|cursor| self.file_hit(id, cursor, None));
            let target = hit.and_then(|hit| hit.receiver(&self.session.surfaces));
            let files = &mut self.session.windows.get_mut(&id).unwrap().files;
            let action = files.action_with_tentative(offer, target, tentative);
            if files.publish_action(offer, action) {
                let _ = event_loop.set_valid_dnd_actions(offer, files.action_slice(action));
            }
        }
    }

    pub(super) fn file_drop_is_current(
        &mut self,
        id: HostWindowId,
        target: &FileDropTarget,
    ) -> bool {
        self.file_hit(id, target.cursor, Some(target.hit)).is_some()
    }

    pub(in crate::session::driver) fn prune_file_drops(&mut self, now: Instant) -> Option<Instant> {
        let host = &mut self.session;
        let dock = host.dock.as_ref();
        host.windows
            .iter_mut()
            .filter_map(|(&id, window)| {
                window.files.prune_submitted(now, |target| {
                    let surface = target.surface();
                    !window.retiring
                        && (window.active == Some(surface)
                            || id == HostWindowId::PRIMARY
                                && dock.is_some_and(|dock| dock.placement(surface).is_some()))
                        && host
                            .surfaces
                            .get(&surface)
                            .is_some_and(|(ui, _)| target.is_live_in(ui))
                })
            })
            .min()
    }

    pub(in crate::session::driver) fn dispatch_file_batch(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
    ) -> bool {
        let mut windows = std::mem::take(&mut self.window_ids);
        windows.extend(
            self.session
                .windows
                .iter()
                .filter(|(id, window)| {
                    !window.retiring
                        && window.files.pending()
                        && (window.active.is_some()
                            || **id == HostWindowId::PRIMARY && self.session.dock.is_some())
                })
                .map(|(&id, _)| id),
        );
        for id in windows.drain(..) {
            while let Some((target, paths)) = live_window(&mut self.session.windows, id)
                .and_then(|window| window.files.take_drop())
            {
                self.dispatch_bound_file_drop(event_loop, id, target, paths);
            }
            let Some(window) = live_window(&mut self.session.windows, id) else {
                continue;
            };
            let cursor = window
                .files
                .is_hovering()
                .then(|| window.files.cursor())
                .flatten();
            let hit = cursor.and_then(|cursor| self.file_hit(id, cursor, None));
            let dock = self
                .session
                .dock
                .as_mut()
                .filter(|_| id == HostWindowId::PRIMARY);
            let target = hit.map(|hit| (hit.surface, hit.point));
            let Some(window) = live_window(&mut self.session.windows, id) else {
                continue;
            };
            if let Some(offer) = window.files.hover_id() {
                let receiver = target.and_then(|(surface, point)| {
                    self.session
                        .surfaces
                        .get(&surface)
                        .map(|(ui, _)| (ui.as_ref(), point))
                });
                let action = window.files.action_with_tentative(offer, receiver, false);
                if window.files.publish_action(offer, action) {
                    let _ =
                        event_loop.set_valid_dnd_actions(offer, window.files.action_slice(action));
                }
            }
            if dock.as_ref().is_some_and(|dock| dock.file_target != target) {
                window.files.invalidate_hover();
            }
            if let Some(event) = window.files.drain_hover(hit.map(|hit| hit.point)) {
                if let Some(dock) = dock {
                    let previous = std::mem::replace(&mut dock.file_target, target);
                    if let Some((surface, _)) =
                        previous.filter(|(surface, _)| Some(*surface) != hit.map(|hit| hit.surface))
                    {
                        self.dispatch_surface(
                            event_loop,
                            id,
                            surface,
                            InputEvent::ExternalFileLeave.into(),
                        );
                    }
                    if let Some(hit) = hit {
                        self.dispatch_surface(
                            event_loop,
                            id,
                            hit.surface,
                            event.into_event().into(),
                        );
                    }
                } else {
                    self.dispatch(event_loop, id, event.into_event());
                }
            }
        }
        self.window_ids = windows;
        self.session
            .windows
            .values()
            .any(|window| !window.retiring && window.files.is_hovering())
    }

    fn file_hit(
        &mut self,
        id: HostWindowId,
        cursor: PhysicalPosition<f64>,
        expected: Option<FileDropHit>,
    ) -> Option<FileDropHit> {
        let overlay_excluded = self.session.modal_input_lock().is_some_and(|lock| {
            self.session
                .overlay_surface()
                .is_some_and(|overlay_surface| {
                    lock.blocks_target(&self.session, id, Some(overlay_surface))
                })
        });
        let window = self
            .session
            .windows
            .get(&id)
            .filter(|window| !window.occluded)?;
        let dock = self
            .session
            .dock
            .as_deref()
            .filter(|_| id == HostWindowId::PRIMARY);
        let hit = FileDropHit::at_with_surfaces(
            dock,
            &self.session.surfaces,
            !overlay_excluded,
            window.active,
            window.input_mapping(),
            cursor,
        )?;
        if expected.is_some_and(|expected| expected != hit)
            || self.session.modal_blocks_target(id, Some(hit.surface))
        {
            return None;
        }
        let (ui, _) = self.session.surfaces.get(&hit.surface)?;
        (hit.pane.is_none()
            || self.app.pointer_clearance(hit.surface, ui, hit.point)
                == PointerClearance::Unobstructed)
            .then_some(hit)
    }

    fn window_has_file_target(&mut self, id: HostWindowId) -> bool {
        let Some((retiring, occluded, active)) = self
            .session
            .windows
            .get(&id)
            .map(|window| (window.retiring, window.occluded, window.active))
        else {
            return false;
        };
        if retiring || occluded || self.session.modal_blocks_window(id) {
            return false;
        }
        let dock_surfaces = (id == HostWindowId::PRIMARY)
            .then_some(self.session.dock.as_ref())
            .flatten()
            .map(|dock| dock.open_surfaces())
            .unwrap_or_default();
        active.into_iter().chain(dock_surfaces).any(|surface| {
            self.session
                .surfaces
                .get(&surface)
                .is_some_and(|(ui, _)| ui.tree.has_external_file_target(ui.root))
        })
    }

    pub(super) fn bind_file_drop(
        &mut self,
        window: HostWindowId,
        offer: winit::data_transfer::DataTransferId,
    ) {
        let target = self
            .session
            .windows
            .get(&window)
            .and_then(|window| window.files.drop_position(offer))
            .and_then(|cursor| {
                let hit = self.file_hit(window, cursor, None)?;
                let (ui, _) = self.session.surfaces.get_mut(&hit.surface)?;
                FileDropTarget::capture(ui, hit, cursor)
            });
        if let Some(window) = live_window(&mut self.session.windows, window) {
            window.files.drop_offer(offer, target, Instant::now());
        }
    }

    fn dispatch_bound_file_drop(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: HostWindowId,
        target: FileDropTarget,
        paths: Vec<PathBuf>,
    ) {
        let surface = target.hit.surface;
        self.dispatch_to(
            event_loop,
            id,
            Some(surface),
            InputEvent::ExternalFileDrop {
                paths,
                point: target.hit.point,
            }
            .into(),
            InputStamp::FileDrop(&target),
        );
    }
}

#[cfg(test)]
mod overlay_file_drop_tests {
    use super::*;
    use crate::session::{HostConfig, HostSession, WindowChromeSlots};
    use dockspace::{DockLayout, DockNode};
    use fret_core::behaviors::KeepLifecycle;
    use fret_core::layout::{LayoutPass, Length, ViewportMetrics};
    use fret_core::{NodeKind, NodeStyle, PointerFilter};

    #[test]
    fn file_drop_prefers_unobstructed_overlay_and_skips_when_modal_excluded() {
        const DOC: SurfaceId = SurfaceId::ROOT;
        const OVERLAY: SurfaceId = SurfaceId(2);

        let make_doc = || {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.height = Length::Percent(100.);
                }),
            );
            HostedSurface::new(tree, Default::default(), Default::default(), root)
        };
        let make_overlay = || {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Percent(100.);
                    s.height = Length::Percent(100.);
                    s.pointer_filter = PointerFilter::IgnoreSelf;
                }),
            );
            let _panel = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(120.);
                        s.height = Length::Px(120.);
                    }),
                )
                .unwrap();
            HostedSurface::new(tree, Default::default(), Default::default(), root)
        };

        let mut host = HostSession::new_with_fonts(
            HostConfig::default(),
            make_doc(),
            crate::FontPolicy::BundledOnly,
        );
        assert!(host.add_tab(OVERLAY, make_overlay(), KeepLifecycle::Keep));
        host.set_dockspace(DockLayout::single(DockNode::pane(
            ItemId::try_new(DOC.0).unwrap(),
        )))
        .unwrap();
        host.set_window_chrome_slots(WindowChromeSlots::default().with_overlay(OVERLAY))
            .unwrap();

        let mapping = SurfaceCoordinates::new([320, 200], 1., 1.).mapping();
        let dock = host.dock.as_mut().unwrap();
        let frame = dock
            .prepare(&(), &mut host.text, mapping.logical_size(), 1.)
            .unwrap();
        dock.present_for_test(frame, mapping).unwrap();
        for id in [DOC, OVERLAY] {
            let ui = host.surface_mut(id).unwrap();
            ui.tree
                .layout(LayoutPass::new(ViewportMetrics::new([320., 200.])));
        }

        let over_panel = PhysicalPosition::new(40.0, 60.0);
        let over_transparent = PhysicalPosition::new(240.0, 140.0);
        let dock = host.dock.as_deref();

        // Opaque overlay widget receives external file drops before mouse_pane_hit.
        let hit_overlay = FileDropHit::at_with_surfaces(
            dock,
            &host.surfaces,
            true,
            Some(DOC),
            mapping,
            over_panel,
        )
        .unwrap();
        assert_eq!(hit_overlay.surface, OVERLAY);

        // Transparent overlay root yields to the underlying dock pane.
        let hit_doc = FileDropHit::at_with_surfaces(
            dock,
            &host.surfaces,
            true,
            Some(DOC),
            mapping,
            over_transparent,
        )
        .unwrap();
        assert_eq!(hit_doc.surface, DOC);

        // When a modal lock excludes the overlay, file drops bypass OVERLAY and reach DOC.
        let hit_modal_doc = FileDropHit::at_with_surfaces(
            dock,
            &host.surfaces,
            false,
            Some(DOC),
            mapping,
            over_panel,
        )
        .unwrap();
        assert_eq!(hit_modal_doc.surface, DOC);
    }
}
