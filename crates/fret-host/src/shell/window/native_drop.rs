use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::HostSession;
use super::super::driver::FileDropTarget;
#[cfg(target_os = "linux")]
use super::super::files;
use crate::{HostWindowId, records};
use fret_core::{InputEvent, input::FileMetadata};
use winit::data_transfer::{DataTransferId, TypeHint};
use winit::dpi::PhysicalPosition;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, AsyncRequestSerial, DndAction};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

/// Whether the backend can test desktop z-order for a point delivered to this window.
pub(in crate::session) fn supports_desktop_hit(window: &dyn Window) -> bool {
    #[cfg(target_os = "linux")]
    {
        files::xid(window).is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = window;
        cfg!(any(target_os = "macos", target_os = "windows"))
    }
}

records! {
    // AppKit can keep delivering the drag to its press window. Ask it which view a new press would hit.
    #[cfg(target_os = "macos")]
    pub(in crate::session) fn native_drop_target(host: &HostSession, _source: HostWindowId) -> Option<(HostWindowId, PhysicalPosition<f64>)> {
        use objc2_app_kit::{NSApplication, NSEvent, NSWindow};
        use objc2_foundation::MainThreadMarker;
        let main = MainThreadMarker::new()?;
        let cursor = NSEvent::mouseLocation();
        let number = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(cursor, 0, main);
        let native = NSApplication::sharedApplication(main).windowWithWindowNumber(number)?;
        let mut views = vec![native.contentView()?];
        let (view, id, window) = loop {
            let view = views.pop()?;
            let address = std::ptr::from_ref(&*view).cast_mut().cast();
            if let Some((&id, window)) = host.windows.iter().find(|(_, w)| !w.retiring && matches!(
                w.window.window_handle().map(|handle| handle.as_raw()),
                Ok(RawWindowHandle::AppKit(handle)) if handle.ns_view.as_ptr() == address,
            )) {
                break (view, id, window);
            }
            views.extend(view.subviews().iter());
        };
        let point = view.convertPoint_fromView(native.convertPointFromScreen(cursor), None);
        let scale = window.window.scale_factor();
        let y = if view.isFlipped() { point.y } else { view.bounds().size.height - point.y };
        Some((id, PhysicalPosition::new(point.x * scale, y * scale)))
    }
    #[cfg(target_os = "windows")]
    pub(in crate::session) fn native_drop_target(host: &HostSession, _source: HostWindowId) -> Option<(HostWindowId, PhysicalPosition<f64>)> {
        use winsafe::{GetCursorPos, HWND};
        let cursor = GetCursorPos().ok()?;
        let native = HWND::WindowFromPoint(cursor)?;
        let (&id, _) = host.windows.iter().find(|(_, w)| !w.retiring && matches!(
            w.window.window_handle().map(|handle| handle.as_raw()),
            Ok(RawWindowHandle::Win32(handle)) if handle.hwnd.get() == native.ptr() as isize,
        ))?;
        let point = native.ScreenToClient(cursor).ok()?;
        Some((id, PhysicalPosition::new(f64::from(point.x), f64::from(point.y))))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    pub(in crate::session) fn native_drop_target(host: &HostSession, source: HostWindowId) -> Option<(HostWindowId, PhysicalPosition<f64>)> {
        #[cfg(target_os = "linux")]
        {
            use x11rb::connection::Connection;
            let source = host.windows.get(&source)?;
            files::xid(source.window.as_ref())?;
            let x11 = host.x11.get();
            let (connection, screen) = x11.as_deref()?;
            let mut native = connection.setup().roots.get(*screen)?.root;
            for _ in 0..32 {
                let pointer = host.x11.query_pointer(native)?;
                if let Some((&id, window)) = host.windows.iter().find(|(_, window)|
                    !window.retiring && files::xid(window.window.as_ref()) == Some(native)) {
                    let point = PhysicalPosition::new(pointer.win_x.into(), pointer.win_y.into());
                    window.point(point)?;
                    return pointer.same_screen.then_some((id, point));
                }
                if pointer.child == 0 || !pointer.same_screen { return None; }
                native = pointer.child;
            }
            None
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (host, source);
            None
        }
    }
}

#[derive(Debug)]
struct FileOffer {
    id: DataTransferId,
    serial: AsyncRequestSerial,
    paths: Option<Arc<[PathBuf]>>,
    metadata: Vec<FileMetadata>,
}

impl FileOffer {
    fn receive(&mut self, paths: impl FnOnce() -> std::io::Result<Vec<PathBuf>>) -> bool {
        match paths() {
            Ok(paths) if !paths.is_empty() => {
                // Sample once for negotiation. Surface dispatch rechecks at delivery.
                self.metadata = paths
                    .iter()
                    .map(|path| match std::fs::metadata(path) {
                        Ok(info) if info.is_file() => FileMetadata::Regular(info.len()),
                        Ok(_) => FileMetadata::NonFile,
                        Err(_) => FileMetadata::Unknown,
                    })
                    .collect();
                self.paths = Some(paths.into());
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            _ => return false,
        }
        true
    }
}

#[derive(Debug)]
pub(in crate::session) enum FileHover {
    Move {
        paths: Arc<[PathBuf]>,
        metadata: Arc<[FileMetadata]>,
        point: [f32; 2],
    },
    Leave,
}

impl FileHover {
    pub(in crate::session) fn into_event(self) -> InputEvent {
        match self {
            Self::Move {
                paths,
                metadata,
                point,
            } => {
                crate::session::input::stage_native_file_hover_metadata(&paths, &metadata);
                InputEvent::ExternalFileHover {
                    paths: paths.to_vec(),
                    point,
                }
            }
            Self::Leave => {
                crate::session::input::clear_native_file_hover_metadata();
                InputEvent::ExternalFileLeave
            }
        }
    }
}

#[derive(Debug, Default)]
pub(in crate::session) struct FileDrag {
    hover: Option<(FileOffer, Option<PhysicalPosition<f64>>)>,
    submitted: VecDeque<SubmittedDrop>,
    hover_changed: bool,
    published_at: Option<[f32; 2]>,
    published_action: Option<Option<DndAction>>,
}

const MAX_SUBMITTED_DROPS: usize = 16;
const DROP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct SubmittedDrop {
    offer: FileOffer,
    target: FileDropTarget,
    deadline: Instant,
}

impl FileDrag {
    pub(in crate::session) fn begin(
        &mut self,
        id: DataTransferId,
        serial: AsyncRequestSerial,
        position: Option<PhysicalPosition<f64>>,
    ) {
        self.hover = Some((
            FileOffer {
                id,
                serial,
                paths: None,
                metadata: Vec::new(),
            },
            position,
        ));
        self.hover_changed = true;
        self.published_action = None;
    }

    // Match before consuming the event so a failed URI read also revokes a preview.
    pub(in crate::session) fn negotiation(&self, event: &WindowEvent) -> Option<DataTransferId> {
        match event {
            WindowEvent::DragEntered { id, .. } => Some(*id),
            WindowEvent::DragPosition { id, .. } if self.hover.as_ref()?.0.id == *id => Some(*id),
            WindowEvent::DataTransferReceived { id, serial, .. } => {
                let offer = &self.hover.as_ref()?.0;
                (offer.id == *id && offer.serial == *serial && offer.paths.is_none()).then_some(*id)
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(in crate::session) fn actions(
        &self,
        id: DataTransferId,
        target: Option<(&crate::session::HostedSurface, [f32; 2])>,
    ) -> &'static [DndAction] {
        self.action_slice(self.action(id, target, false))
    }

    pub(in crate::session) fn action_with_tentative(
        &self,
        id: DataTransferId,
        target: Option<(&crate::session::HostedSurface, [f32; 2])>,
        tentative: bool,
    ) -> Option<DndAction> {
        self.action(id, target, tentative)
    }

    fn action(
        &self,
        id: DataTransferId,
        target: Option<(&crate::session::HostedSurface, [f32; 2])>,
        tentative: bool,
    ) -> Option<DndAction> {
        let Some((offer, position)) = &self.hover else {
            return None;
        };
        if offer.id != id {
            return None;
        }
        if let Some((ui, point)) = target
            && ui.tree.accepts_external_files(
                ui.root,
                point,
                offer.paths.as_deref().unwrap_or_default(),
                &offer.metadata,
            )
        {
            return Some(DndAction::Copy);
        }
        (position.is_none() && tentative).then_some(DndAction::Copy)
    }

    pub(in crate::session) fn action_slice(
        &self,
        action: Option<DndAction>,
    ) -> &'static [DndAction] {
        static COPY: [DndAction; 1] = [DndAction::Copy];
        if action == Some(DndAction::Copy) {
            &COPY
        } else {
            &[]
        }
    }

    pub(in crate::session) fn publish_action(
        &mut self,
        id: DataTransferId,
        action: Option<DndAction>,
    ) -> bool {
        if self.hover.as_ref().is_none_or(|(offer, _)| offer.id != id) {
            return false;
        }
        let changed = self.published_action != Some(action);
        self.published_action = Some(action);
        changed
    }

    pub(in crate::session) fn hover_id(&self) -> Option<DataTransferId> {
        self.hover.as_ref().map(|(offer, _)| offer.id)
    }

    fn position(&mut self, id: DataTransferId, position: PhysicalPosition<f64>) {
        if let Some((offer, current)) = &mut self.hover
            && offer.id == id
        {
            *current = Some(position);
        }
    }

    pub(in crate::session) fn drop_position(
        &self,
        id: DataTransferId,
    ) -> Option<PhysicalPosition<f64>> {
        let (offer, position) = self.hover.as_ref()?;
        (offer.id == id).then_some(*position).flatten()
    }

    pub(in crate::session) fn drop_offer(
        &mut self,
        id: DataTransferId,
        target: Option<FileDropTarget>,
        now: Instant,
    ) {
        if let (Some((offer, _)), Some(target)) =
            (self.hover.take_if(|(offer, _)| offer.id == id), target)
            && !self
                .submitted
                .iter()
                .any(|drop| drop.offer.id == offer.id && drop.offer.serial == offer.serial)
        {
            if self.submitted.len() == MAX_SUBMITTED_DROPS {
                self.submitted.pop_front();
            }
            self.submitted.push_back(SubmittedDrop {
                offer,
                target,
                deadline: now + DROP_TIMEOUT,
            });
        }
    }

    pub(in crate::session) fn retire_submitted(
        &mut self,
        mut retire: impl FnMut(&FileDropTarget) -> bool,
    ) {
        self.submitted.retain(|drop| !retire(&drop.target));
    }

    pub(in crate::session) fn prune_submitted(
        &mut self,
        now: Instant,
        mut live: impl FnMut(&FileDropTarget) -> bool,
    ) -> Option<Instant> {
        self.submitted
            .retain(|drop| now < drop.deadline && live(&drop.target));
        self.submitted.iter().map(|drop| drop.deadline).min()
    }

    fn leave_offer(&mut self, id: DataTransferId) {
        if self.hover.take_if(|(offer, _)| offer.id == id).is_some() {
            self.published_action = None;
        }
    }

    pub(in crate::session) fn leave(&mut self) {
        self.hover = None;
        self.published_action = None;
    }

    pub(in crate::session) fn received(
        &mut self,
        id: DataTransferId,
        serial: AsyncRequestSerial,
        paths: impl FnOnce() -> std::io::Result<Vec<PathBuf>>,
    ) {
        let matches = |offer: &FileOffer| offer.id == id && offer.serial == serial;
        if let Some(index) = self.submitted.iter().position(|drop| matches(&drop.offer)) {
            let offer = &mut self.submitted[index].offer;
            if offer.paths.is_none() && !offer.receive(paths) {
                self.submitted.remove(index);
            }
        } else if let Some((offer, _)) = &mut self.hover
            && matches(offer)
            && offer.paths.is_none()
            && !offer.receive(paths)
        {
            self.leave();
        }
    }

    pub(in crate::session) fn is_hovering(&self) -> bool {
        self.hover
            .as_ref()
            .is_some_and(|(offer, _)| offer.paths.is_some())
    }

    pub(in crate::session) fn cursor(&self) -> Option<PhysicalPosition<f64>> {
        self.hover.as_ref()?.1
    }

    pub(in crate::session) fn pending(&self) -> bool {
        self.published_at.is_some()
            || self.is_hovering()
            || self.submitted.iter().any(|drop| drop.offer.paths.is_some())
    }

    pub(in crate::session) fn invalidate_hover(&mut self) {
        self.hover_changed = true;
    }

    pub(in crate::session) fn take_drop(&mut self) -> Option<(FileDropTarget, Vec<PathBuf>)> {
        let index = self
            .submitted
            .iter()
            .position(|drop| drop.offer.paths.is_some())?;
        let SubmittedDrop { offer, target, .. } = self.submitted.remove(index)?;
        // Core clears file hover while delivering a drop. Re-publish any newer hover.
        self.invalidate_hover();
        Some((target, offer.paths?.to_vec()))
    }

    pub(in crate::session) fn drain_hover(&mut self, point: Option<[f32; 2]>) -> Option<FileHover> {
        let Some(point) = point.filter(|_| self.is_hovering()) else {
            return self.published_at.take().map(|_| FileHover::Leave);
        };
        let changed = self.published_at.replace(point) != Some(point);
        if std::mem::take(&mut self.hover_changed) || changed {
            let offer = &self.hover.as_ref()?.0;
            let paths = Arc::clone(offer.paths.as_ref()?);
            let metadata = offer.metadata.clone().into();
            return Some(FileHover::Move {
                paths,
                metadata,
                point,
            });
        }
        None
    }
}

pub(super) fn winit_file_drag(
    events: &dyn ActiveEventLoop,
    drag: &mut FileDrag,
    event: WindowEvent,
    enabled: bool,
) {
    match event {
        WindowEvent::DragEntered { id, position } => {
            drag.leave();
            let accepts = enabled
                && events
                    .data_transfer(id)
                    .is_ok_and(|offer| offer.has_type(&TypeHint::UriList));
            // Request paths even over a rejecting node so the drag can move into a target.
            if accepts && let Ok(serial) = events.fetch_data_transfer(id, &TypeHint::UriList) {
                drag.begin(id, serial, position);
            }
        }
        WindowEvent::DragPosition { id, position, .. } => drag.position(id, position),
        WindowEvent::DragLeft { id } => drag.leave_offer(id),
        WindowEvent::DataTransferReceived { id, serial, value } => {
            drag.received(id, serial, || {
                Ok(value
                    .try_as_uris()?
                    .iter()
                    .filter_map(|uri| url::Url::parse(uri).ok()?.to_file_path().ok())
                    .collect())
            });
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "test_support/native_files.rs"]
mod tests;
