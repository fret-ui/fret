use std::time::{Duration, Instant};
use std::{cell::RefCell, collections::HashMap, path::PathBuf};

use fret_core::input::{FileMetadata, InputDeviceId, PointerPhase as Mouse, ScrollPhase};
use fret_core::{
    CursorIcon, InputEvent, InputOrigin, InputResponse, InputSample, PointerButton, PointerId,
};
use fret_data::frame::SurfaceFrameInput;
use fret_driver::native::ImeWindowEvent;
use winit::cursor::CursorIcon as WinitCursor;
use winit::dpi::PhysicalPosition;
#[cfg(test)]
use winit::event::ElementState;
use winit::event::Ime;
use winit::keyboard::{Key, NamedKey};

#[cfg(test)]
use super::SurfaceCoordinates;
use super::window::{ContactPhase, MouseSample, PlatformDevice, TouchSample};
use super::{HostApp, HostError, HostedSurface};
use crate::{SurfaceId, accessors};

thread_local! {
    static NATIVE_FILE_HOVER_METADATA: RefCell<Option<(Vec<PathBuf>, Vec<FileMetadata>)>> =
        const { RefCell::new(None) };
}

pub(super) fn stage_native_file_hover_metadata(paths: &[PathBuf], metadata: &[FileMetadata]) {
    NATIVE_FILE_HOVER_METADATA.with_borrow_mut(|staged| {
        *staged = Some((paths.to_vec(), metadata.to_vec()));
    });
}

pub(super) fn clear_native_file_hover_metadata() {
    NATIVE_FILE_HOVER_METADATA.with_borrow_mut(|staged| {
        *staged = None;
    });
}

fn take_native_file_hover_metadata(paths: &[PathBuf]) -> Option<Vec<FileMetadata>> {
    NATIVE_FILE_HOVER_METADATA.with_borrow_mut(|staged| {
        let (staged_paths, metadata) = staged.take()?;
        (staged_paths == paths).then_some(metadata)
    })
}

fn sample_file_metadata(paths: &[PathBuf]) -> Vec<FileMetadata> {
    paths
        .iter()
        .map(|path| match std::fs::metadata(path) {
            Ok(info) if info.is_file() => FileMetadata::Regular(info.len()),
            Ok(_) => FileMetadata::NonFile,
            Err(_) => FileMetadata::Unknown,
        })
        .collect()
}

accessors! {
    pub(super) fn cursor_icon(icon: CursorIcon) -> Option<WinitCursor> = Some(match icon {
        CursorIcon::None => return None,
        CursorIcon::Default => WinitCursor::Default, CursorIcon::Pointer => WinitCursor::Pointer,
        CursorIcon::Text => WinitCursor::Text, CursorIcon::Crosshair => WinitCursor::Crosshair,
        CursorIcon::Grab => WinitCursor::Grab, CursorIcon::Grabbing => WinitCursor::Grabbing,
        CursorIcon::EwResize => WinitCursor::EwResize, CursorIcon::NsResize => WinitCursor::NsResize,
        CursorIcon::NeswResize => WinitCursor::NeswResize, CursorIcon::NwseResize => WinitCursor::NwseResize,
        CursorIcon::ColResize => WinitCursor::ColResize, CursorIcon::RowResize => WinitCursor::RowResize,
        CursorIcon::Move => WinitCursor::Move, CursorIcon::NotAllowed => WinitCursor::NotAllowed,
        CursorIcon::Wait => WinitCursor::Wait, CursorIcon::Progress => WinitCursor::Progress,
        CursorIcon::Help => WinitCursor::Help, CursorIcon::Copy => WinitCursor::Copy,
        CursorIcon::ZoomIn => WinitCursor::ZoomIn, CursorIcon::ZoomOut => WinitCursor::ZoomOut,
        CursorIcon::Cell => WinitCursor::Cell, CursorIcon::Alias => WinitCursor::Alias,
        CursorIcon::NoDrop => WinitCursor::NoDrop, CursorIcon::ContextMenu => WinitCursor::ContextMenu,
        CursorIcon::AllScroll => WinitCursor::AllScroll,
        CursorIcon::NwResize => WinitCursor::NwResize, CursorIcon::NeResize => WinitCursor::NeResize,
        CursorIcon::SwResize => WinitCursor::SwResize, CursorIcon::SeResize => WinitCursor::SeResize,
        CursorIcon::NResize => WinitCursor::NResize, CursorIcon::SResize => WinitCursor::SResize,
        CursorIcon::EResize => WinitCursor::EResize, CursorIcon::WResize => WinitCursor::WResize,
    });
    pub(super) fn ime_input(ime: Ime) -> Option<InputEvent> = Some(match ime {
        Ime::Preedit(text, range) => {
            let units = |byte| text.get(..byte).map(|text| text.encode_utf16().count());
            let selection_utf16 = range.and_then(|(a, b)| Some(fret_core::Utf16Range::new(units(a)?, units(b)?)));
            InputEvent::ImePreedit { text: text.into(), selection_utf16 }
        }
        Ime::Commit(text) => InputEvent::TextCommit(text.into()),
        _ => return None,
    });
}

/// Classifies winit callbacks that participate in native IME context handoff.
pub fn native_ime_window_event(event: &Ime) -> Option<ImeWindowEvent> {
    Some(match event {
        Ime::Enabled => ImeWindowEvent::Enabled,
        Ime::Disabled => ImeWindowEvent::Disabled,
        Ime::Preedit(text, _) => ImeWindowEvent::preedit(text),
        Ime::Commit(_) => ImeWindowEvent::Commit,
        Ime::DeleteSurrounding { .. } => return None,
    })
}

pub(super) fn native_ime_consumes_terminating_key(os: &str, change: &Ime) -> bool {
    os == "macos" && matches!(change, Ime::Commit(_) | Ime::Disabled)
}

pub(super) fn native_ime_process_key(key: &Key) -> bool {
    matches!(key, Key::Named(NamedKey::Process))
}

#[cfg(target_os = "windows")]
pub(super) use crate::driver_core::FractionalWheelTail;
pub(super) use crate::driver_core::{
    MOMENTUM_HANDOFF_WINDOW, NativeScroll, PhysicalPress, ScrollMotion, TrackpadHandoff,
};
pub(super) type NativeInput = crate::driver_core::PointerSequences<PhysicalPosition<f64>>;
pub(super) type NativePress = crate::driver_core::NativePress<PhysicalPosition<f64>>;

#[derive(Debug, Default)]
pub(super) struct TouchPositions {
    positions: HashMap<(InputDeviceId, u64), NativeTouch>,
    mouse_echo: HashMap<PlatformDevice, TouchMouseEcho>,
}

#[derive(Debug, Clone, Copy)]
struct NativeTouch {
    press: PhysicalPress,
    position: PhysicalPosition<f64>,
    consumed: bool,
}

#[derive(Debug, Default)]
struct TouchMouseEcho {
    contact: Option<(TouchSample, Instant)>,
    promoted_touch: Option<u64>,
    primary: Option<InputOrigin>,
}

impl TouchMouseEcho {
    fn note_touch(&mut self, touch: TouchSample, now: Instant) {
        if touch.phase == ContactPhase::Started && self.promoted_touch == Some(touch.id) {
            self.promoted_touch = None;
        }
        if self.promoted_touch == Some(touch.id) {
            return;
        }
        if touch.phase == ContactPhase::Cancelled {
            self.contact.take_if(|(contact, _)| contact.id == touch.id);
        } else {
            self.contact = Some((touch, now));
        }
    }

    fn origin(&mut self, event: MouseSample, now: Instant) -> InputOrigin {
        let matching_contact = |point: PhysicalPosition<f64>| {
            self.contact.filter(|(contact, at)| {
                now.saturating_duration_since(*at) <= Duration::from_millis(80)
                    && (point.x - contact.location.x).abs() <= 2.0
                    && (point.y - contact.location.y).abs() <= 2.0
            })
        };
        match event {
            MouseSample::Moved { position, .. } => {
                if matching_contact(position).is_some()
                    || self.primary == Some(InputOrigin::TouchEmulated)
                {
                    return InputOrigin::TouchEmulated;
                }
            }
            MouseSample::Button {
                position,
                button: PointerButton::Primary,
                pressed,
            } => {
                let previous = if pressed { None } else { self.primary.take() };
                let origin = previous.unwrap_or_else(|| {
                    if let Some((contact, _)) = matching_contact(position) {
                        self.promoted_touch = Some(contact.id);
                        InputOrigin::TouchEmulated
                    } else {
                        InputOrigin::Real
                    }
                });
                if pressed {
                    self.primary = Some(origin);
                }
                if pressed || origin == InputOrigin::TouchEmulated {
                    self.contact = None;
                }
                return origin;
            }
            MouseSample::Left if self.primary == Some(InputOrigin::TouchEmulated) => {
                return InputOrigin::TouchEmulated;
            }
            _ => {}
        }
        InputOrigin::Real
    }
}

impl TouchPositions {
    pub(super) fn native_mouse_origin(
        &mut self,
        device: PlatformDevice,
        event: MouseSample,
        now: Instant,
    ) -> InputOrigin {
        if cfg!(target_os = "windows") {
            return self
                .mouse_echo
                .entry(device)
                .or_default()
                .origin(event, now);
        }
        InputOrigin::Real
    }

    pub(super) fn route(
        &mut self,
        input: &mut NativeInput,
        device: InputDeviceId,
        mapping: fret_render::SurfaceMapping,
        touch: TouchSample,
        now: Instant,
    ) -> Option<(InputEvent, PhysicalPress)> {
        let key = (device, touch.id);
        let point = mapping.logical_point([touch.location.x as f32, touch.location.y as f32]);
        let button = PointerButton::Primary;
        let (event, press, consumed) = match touch.phase {
            ContactPhase::Started => {
                let std::collections::hash_map::Entry::Vacant(contact) = self.positions.entry(key)
                else {
                    return None;
                };
                let sequence = input.sequence();
                let pointer = PointerId::Touch(sequence.0);
                let press = PhysicalPress {
                    device,
                    pointer,
                    button,
                    sequence,
                };
                contact.insert(NativeTouch {
                    press,
                    position: touch.location,
                    consumed: false,
                });
                (Mouse::Down(button).at(pointer, point), press, false)
            }
            ContactPhase::Moved => {
                let contact = self.positions.get_mut(&key)?;
                let previous = contact.position;
                let delta = [touch.location.x - previous.x, touch.location.y - previous.y]
                    .map(|delta| (delta / f64::from(mapping.scale())) as f32);
                contact.position = touch.location;
                (
                    Mouse::Move(delta).at(contact.press.pointer, point),
                    contact.press,
                    contact.consumed,
                )
            }
            ContactPhase::Ended | ContactPhase::Cancelled => {
                let contact = self.positions.remove(&key)?;
                let press = contact.press;
                let event = if touch.phase == ContactPhase::Ended {
                    Mouse::Up(button).at(press.pointer, point)
                } else {
                    InputEvent::PointerCancel { id: press.pointer }
                };
                (event, press, contact.consumed)
            }
        };
        if cfg!(target_os = "windows") {
            self.mouse_echo
                .entry(touch.device_id)
                .or_default()
                .note_touch(touch, now);
        }
        (!consumed).then_some((event, press))
    }

    pub(super) fn consume(&mut self, press: PhysicalPress, touch: u64) {
        if let Some(contact) = self.positions.get_mut(&(press.device, touch))
            && contact.press == press
        {
            contact.consumed = true;
        }
    }

    pub(super) fn clear(&mut self) {
        self.positions.clear();
        self.mouse_echo.clear();
    }

    pub(super) fn drain_presses(&mut self) -> impl Iterator<Item = PhysicalPress> + '_ {
        self.positions
            .drain()
            .filter_map(|(_, contact)| (!contact.consumed).then_some(contact.press))
    }

    pub(super) fn forget(&mut self, pointer: PointerId) {
        if matches!(pointer, PointerId::Touch(_)) {
            self.positions
                .retain(|_, contact| contact.press.pointer != pointer);
        }
    }
}

impl HostedSurface {
    pub(super) fn apply_primary_paste(&mut self, editor: fret_core::NodeId, text: &str) {
        if let Some(revision) = self
            .tree
            .text_edit(editor)
            .map(|edit| edit.content_revision())
            && self.tree.paste_primary_selection(self.root, editor, text)
        {
            self.notify_text_change(editor, Some(revision), fret_core::ChangeSource::Mouse);
        }
    }

    // Scroll offsets change the visible virtual window without invalidating the
    // viewport. Reconcile it at frame admission or before a discrete hit test.
    pub(super) fn can_defer_input_flush(
        &self,
        surface: SurfaceId,
        event: &InputEvent,
        app: &impl HostApp,
    ) -> bool {
        matches!(
            event,
            InputEvent::PointerMove { .. }
                | InputEvent::Wheel { .. }
                | InputEvent::TrackpadScroll { .. }
        ) && self.pending_environment.is_none()
            && self.delivered_edits.is_empty()
            && self.synced_store == Some(super::StoreSyncMark::capture(&self.store))
            && !self.store.has_pending_sync(&self.tree)
            && !app.pane_has_pending_work(surface)
    }

    pub(super) fn can_reuse_input_layout(
        &self,
        surface: SurfaceId,
        event: &InputEvent,
        input: SurfaceFrameInput,
        text: &mut fret_core::text::TextLayoutCache,
        app: &impl HostApp,
    ) -> bool {
        use InputEvent::*;
        // Independent hits need the new row owner. A continuing scroll stream
        // can keep using its committed viewport until the frame.
        let rehit = self.layout_scroll_revision != self.tree.scroll_revision()
            && matches!(
                event,
                PointerMove { .. }
                    | Wheel { .. }
                    | TrackpadScroll {
                        phase: ScrollPhase::Started,
                        ..
                    }
            );
        !rehit
            && self.can_defer_input_flush(surface, event, app)
            && !input.needs_layout(&self.tree, text)
    }

    /// Updates hit-test geometry, reusing settled layout for continuous input.
    pub fn prepare_input_layout(
        &mut self,
        surface: SurfaceId,
        event: &InputEvent,
        mut input: SurfaceFrameInput,
        text: &mut fret_core::text::TextLayoutCache,
        app: &mut impl HostApp,
    ) -> Result<(), HostError> {
        use InputEvent::*;
        app.prepare_surface(surface, self);
        input.root = self.root;
        if matches!(
            event,
            PointerDown { .. }
                | PointerUp { .. }
                | PointerMove { .. }
                | Wheel { .. }
                | TrackpadScroll {
                    phase: ScrollPhase::Started,
                    ..
                }
                | Pinch { .. }
                | Rotate { .. }
                | ExternalFileHover { .. }
                | ExternalFileDrop { .. }
                | KeyDown { .. }
                | ImePreedit { .. }
                | TextCommit(_)
                | Navigate { .. }
        ) || matches!(event, TrackpadScroll {
                phase: ScrollPhase::Moved | ScrollPhase::Ended,
                delta, ..
            } if *delta != [0.0; 2])
        {
            if self.can_reuse_input_layout(surface, event, input, text, app) {
                self.join_frame_epoch(input.frame_epoch());
                return Ok(());
            }
            self.flush_mounts_with_app_for_stage(
                surface,
                Some(input),
                text,
                app,
                fret_core::FrameStage::InputArbitration,
            )?;
            self.layout_with_app(surface, input, text, app)?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn surface_input(
    ui: &mut HostedSurface,
    event: &InputEvent,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    surface_input_with_origin(ui, event, InputOrigin::Real, clipboard)
}

#[cfg(test)]
pub(super) fn surface_input_with_origin(
    ui: &mut HostedSurface,
    event: &InputEvent,
    origin: InputOrigin,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    dispatch_surface_input(ui, event, origin, None, (None, None), clipboard)
}

#[cfg(test)]
pub(super) fn dispatch_surface_input(
    ui: &mut HostedSurface,
    event: &InputEvent,
    origin: InputOrigin,
    scroll: Option<NativeScroll>,
    pointer: (Option<InputDeviceId>, Option<PhysicalPress>),
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    dispatch_surface_input_at(
        ui,
        event,
        origin,
        scroll,
        pointer,
        Instant::now(),
        clipboard,
    )
}

pub(super) fn dispatch_surface_input_at(
    ui: &mut HostedSurface,
    event: &InputEvent,
    origin: InputOrigin,
    scroll: Option<NativeScroll>,
    pointer: (Option<InputDeviceId>, Option<PhysicalPress>),
    now: Instant,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> InputResponse {
    ui.pane.input();
    ui.sample_control_clock(now);
    #[cfg(feature = "devtools")]
    let inspector = (origin != InputOrigin::TouchEmulated)
        .then(|| ui.capture_inspector_input(event))
        .flatten();
    let files: Vec<_> = match event {
        InputEvent::ExternalFileHover { paths, .. } => {
            take_native_file_hover_metadata(paths).unwrap_or_else(|| sample_file_metadata(paths))
        }
        InputEvent::ExternalFileDrop { paths, .. } => sample_file_metadata(paths),
        _ => Vec::new(),
    };
    let response = crate::driver_core::dispatch_input_with_files(
        crate::driver_core::InputTarget::new(
            &mut ui.tree,
            &mut ui.store,
            &mut ui.controls,
            ui.root,
            &mut ui.active_touches,
        ),
        crate::driver_core::DriverInput::new(event, origin)
            .with_scroll(scroll)
            .with_wheel_glide(true)
            .with_pointer(pointer.0, pointer.1),
        &files,
        clipboard,
    );
    #[cfg(feature = "devtools")]
    if let Some(snapshot) = inspector {
        return ui.route_inspector_input(event, snapshot, response);
    }
    response
}

pub(super) fn intercept_skips_input(event: &InputEvent, intercepted: bool) -> bool {
    intercepted
        && !matches!(
            event,
            InputEvent::WindowFocus(_)
                | InputEvent::PointerCancel { .. }
                | InputEvent::TrackpadScroll {
                    phase: ScrollPhase::Cancelled,
                    ..
                }
                | InputEvent::Pinch {
                    phase: ScrollPhase::Cancelled,
                    ..
                }
                | InputEvent::Rotate {
                    phase: ScrollPhase::Cancelled,
                    ..
                }
        )
        && !matches!(event, InputEvent::ImePreedit { text, .. } if text.is_empty())
}

pub(super) fn cancel_intercepted_key_release(
    ui: &mut HostedSurface,
    event: &InputEvent,
    seat: fret_core::SeatStamp,
    device: InputDeviceId,
) {
    if let InputEvent::KeyUp { stroke } = event {
        ui.controls.cancel_intercepted_key_release_for_device(
            &mut ui.tree,
            ui.root,
            seat,
            device,
            stroke,
        );
    }
}

pub(super) fn prepare_native_input<A: HostApp>(
    ui: &mut HostedSurface,
    (surface, input): (SurfaceId, Option<SurfaceFrameInput>),
    sample: &InputSample,
    text: &mut fret_core::text::TextLayoutCache,
    app: &mut A,
    mut validate: impl FnMut(&mut HostedSurface) -> bool,
    intercept: impl FnOnce(&mut A, &mut HostedSurface) -> bool,
) -> Result<Option<bool>, HostError> {
    if let Some(input) = input {
        ui.prepare_input_layout(surface, sample.event(), input, text, app)?;
    }
    if !validate(ui) {
        return Ok(None);
    }
    ui.pane.input();
    if sample.origin() == InputOrigin::TouchEmulated || ui.ime_owns_input(sample.event()) {
        return Ok(Some(false));
    }
    let intercepted = intercept(app, ui);
    Ok(validate(ui).then_some(intercepted))
}

#[cfg(test)]
pub(super) fn surface_input_after_intercept(
    ui: &mut HostedSurface,
    event: &InputEvent,
    origin: InputOrigin,
    intercepted: bool,
    clipboard: impl FnOnce(Option<&str>) -> Option<String>,
) -> Option<InputResponse> {
    if intercept_skips_input(event, intercepted) {
        let seat = ui.tree.seat_for_input(event, InputDeviceId::DEFAULT);
        cancel_intercepted_key_release(ui, event, ui.tree.seat_stamp(seat), InputDeviceId::DEFAULT);
        return None;
    }
    let mut response = surface_input_with_origin(ui, event, origin, clipboard);
    response.consumed |= intercepted;
    Some(response)
}

pub(super) fn cancel_intercepted_key_chord(ui: &mut HostedSurface, event: &InputEvent) {
    let cancels = match event {
        InputEvent::KeyDown { stroke, .. } => !stroke.key.is_modifier(),
        InputEvent::ImePreedit { text, .. } => !text.is_empty(),
        InputEvent::TextCommit(_) => true,
        _ => false,
    };
    if cancels {
        ui.tree.cancel_key_chord(ui.root);
    }
}

#[cfg(test)]
use super::NativeKey;

#[cfg(test)]
#[path = "test_support/native_clipboard.rs"]
mod native_clipboard;

#[cfg(test)]
#[path = "test_support/native_pointer.rs"]
mod native_pointer;

#[cfg(test)]
mod tests;
