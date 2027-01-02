use std::{
    env,
    io::Read,
    net::Shutdown,
    os::{fd::AsFd, unix::net::UnixStream},
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use wl_clipboard_rs::{copy, paste, utils};
use x11rb::{
    COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE,
    connection::{Connection, RequestConnection},
    errors::ReplyError,
    protocol::{
        Event,
        xproto::{
            Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt, CreateWindowAux, EventMask,
            PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
            SelectionRequestEvent, Window, WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use super::{
    ReadError, native_error,
    x11_selection::{Offer, PublishedOffer, Transfers, admit_transfer, reap_transfers},
};

/// Whether to use a Wayland multi-format offer for HTML and its text fallback.
pub fn has_wayland_display() -> bool {
    env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Whether the environment advertises a Wayland or X11 display.
pub fn has_display() -> bool {
    has_wayland_display() || env::var_os("DISPLAY").is_some()
}

/// Session-owned clipboard that keeps the selection writer alive across windows.
#[derive(Default)]
pub struct MimeClipboard(Option<Backend>);

enum Backend {
    Wayland,
    X11(Box<X11Clipboard>),
}

impl MimeClipboard {
    fn backend(&mut self) -> Result<&mut Backend, ReadError> {
        match &mut self.0 {
            Some(backend) => Ok(backend),
            empty => Ok(empty.insert(Backend::open()?)),
        }
    }

    /// Read one named format within the logical byte limit.
    pub fn get(&mut self, mime: &str, limit: usize) -> Result<Vec<u8>, ReadError> {
        super::validate_mime_name(mime)?;
        match self.backend()? {
            Backend::X11(clipboard) => {
                clipboard.reap_writer();
                read_x11(&clipboard.reader, mime, limit)
            }
            Backend::Wayland => {
                let (pipe, _) = paste::get_contents(
                    paste::ClipboardType::Regular,
                    paste::Seat::Unspecified,
                    paste::MimeType::Specific(mime),
                )
                .map_err(|error| match error {
                    paste::Error::ClipboardEmpty | paste::Error::NoMimeType => {
                        ReadError::ContentUnavailable
                    }
                    paste::Error::MissingProtocol { .. } => ReadError::Unsupported,
                    error => native_error(error),
                })?;
                let mut bytes = Vec::new();
                pipe.take((limit as u64).saturating_add(1))
                    .read_to_end(&mut bytes)
                    .map_err(native_error)?;
                if bytes.len() > limit {
                    return Err(ReadError::PayloadTooLarge);
                }
                Ok(bytes)
            }
        }
    }

    /// Replace the clipboard with one named binary representation.
    pub fn set(&mut self, mime: &str, bytes: &[u8]) -> Result<(), ReadError> {
        self.set_all(&[(mime, bytes)])
    }

    /// Probe normalized MIME candidates in order using one snapshot of offered types.
    pub fn available(
        &mut self,
        candidates: &[std::borrow::Cow<'_, str>],
    ) -> Result<Vec<String>, ReadError> {
        for candidate in candidates {
            super::validate_mime_name(candidate)?;
        }
        match self.backend()? {
            Backend::Wayland => super::snapshot_formats(
                candidates,
                || match paste::get_mime_types(
                    paste::ClipboardType::Regular,
                    paste::Seat::Unspecified,
                ) {
                    Ok(names) => Ok(names),
                    Err(paste::Error::ClipboardEmpty | paste::Error::NoMimeType) => {
                        Ok(Default::default())
                    }
                    Err(error) => Err(native_error(error)),
                },
                |names, name| Ok(names.contains(name)),
            ),
            Backend::X11(clipboard) => super::snapshot_formats(
                candidates,
                || match read_x11(&clipboard.reader, "TARGETS", 64 * 1024) {
                    Ok(data) => Ok(data
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied()
                        .map(u32::from_ne_bytes)
                        .collect::<std::collections::HashSet<_>>()),
                    Err(ReadError::ContentUnavailable) => Ok(Default::default()),
                    Err(error) => Err(error),
                },
                |targets, name| {
                    let id = atom(&clipboard.reader.connection, true, name)?;
                    Ok(id != NONE && targets.contains(&id))
                },
            ),
        }
    }

    /// Publish all representations under one ownership change.
    pub fn set_all(&mut self, formats: &[(&str, &[u8])]) -> Result<(), ReadError> {
        if formats.is_empty() {
            return Err(ReadError::ContentUnavailable);
        }
        for &(mime, _) in formats {
            super::validate_mime_name(mime)?;
        }
        match self.backend()? {
            Backend::X11(clipboard) => clipboard.write(formats),
            Backend::Wayland => {
                let mut options = copy::Options::new();
                options.omit_additional_text_mime_types(!super::wayland_plain_aliases(formats));
                options
                    .copy_multi(
                        formats
                            .iter()
                            .map(|&(name, bytes)| copy::MimeSource {
                                source: copy::Source::Bytes(bytes.into()),
                                mime_type: copy::MimeType::Specific(name.to_owned()),
                            })
                            .collect(),
                    )
                    .map_err(|error| match error {
                        copy::Error::MissingProtocol { .. } => ReadError::Unsupported,
                        error => native_error(error),
                    })
            }
        }
    }
}

impl Backend {
    fn open() -> Result<Self, ReadError> {
        if has_wayland_display() {
            match utils::is_primary_selection_supported() {
                Ok(_) => return Ok(Self::Wayland),
                Err(_) if env::var_os("DISPLAY").is_some() => {}
                Err(utils::PrimarySelectionCheckError::MissingProtocol) => {
                    return Err(ReadError::Unsupported);
                }
                Err(error) => return Err(native_error(error)),
            }
        }
        if env::var_os("DISPLAY").is_some() {
            Ok(Self::X11(Box::new(X11Clipboard {
                reader: X11Window::open()?,
                writer: None,
            })))
        } else {
            Err(ReadError::Unsupported)
        }
    }
}

struct X11Window {
    connection: RustConnection,
    window: Window,
    clipboard: Atom,
}

impl X11Window {
    fn open() -> Result<Self, ReadError> {
        let (connection, screen) = x11rb::connect(None).map_err(native_error)?;
        let root = connection
            .setup()
            .roots
            .get(screen)
            .ok_or_else(|| native_error("missing X11 screen"))?
            .root;
        let window = connection.generate_id().map_err(native_error)?;
        connection
            .create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                0,
                &CreateWindowAux::new()
                    .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE),
            )
            .map_err(native_error)?
            .check()
            .map_err(native_error)?;
        let clipboard = atom(&connection, false, "CLIPBOARD")?;
        Ok(Self {
            connection,
            window,
            clipboard,
        })
    }
}

struct X11Clipboard {
    reader: X11Window,
    writer: Option<X11Writer>,
}

impl X11Clipboard {
    fn reap_writer(&mut self) {
        if self
            .writer
            .as_ref()
            .is_some_and(|writer| writer.worker.as_ref().is_some_and(JoinHandle::is_finished))
        {
            self.writer = None;
        }
    }

    fn write(&mut self, formats: &[(&str, &[u8])]) -> Result<(), ReadError> {
        for (_, bytes) in formats {
            u32::try_from(bytes.len()).map_err(|_| ReadError::PayloadTooLarge)?;
        }
        self.reap_writer();
        let result = match &mut self.writer {
            Some(writer) => writer,
            empty => empty.insert(X11Writer::open()?),
        }
        .write(formats);
        match result {
            Ok(true) => Ok(()),
            Ok(false) => Err(native_error("X11 clipboard owner changed while writing")),
            Err(error) => {
                if matches!(error, ReplyError::ConnectionError(_)) {
                    self.writer = None;
                }
                Err(native_error(error))
            }
        }
    }
}

struct X11Writer {
    owner: Arc<X11Window>,
    offer: Arc<PublishedOffer>,
    wake: UnixStream,
    worker: Option<JoinHandle<()>>,
}

impl X11Writer {
    fn open() -> Result<Self, ReadError> {
        let owner = Arc::new(X11Window::open()?);
        let targets = atom(&owner.connection, false, "TARGETS")?;
        let incr = atom(&owner.connection, false, "INCR")?;
        // The duplicate uses shutdown(2) for both UNIX and TCP displays. It
        // can wake even a worker blocked in a protocol round trip.
        let wake = UnixStream::from(
            owner
                .connection
                .stream()
                .as_fd()
                .try_clone_to_owned()
                .map_err(native_error)?,
        );
        let offer = Arc::new(PublishedOffer::default());
        let (worker, served) = (Arc::clone(&owner), Arc::clone(&offer));
        let worker = thread::Builder::new()
            .name("fret-clipboard-x11".into())
            .spawn(move || serve_x11(&worker, &served, targets, incr))
            .map_err(native_error)?;
        Ok(Self {
            owner,
            offer,
            wake,
            worker: Some(worker),
        })
    }

    fn write(&mut self, formats: &[(&str, &[u8])]) -> Result<bool, ReplyError> {
        let owner = &self.owner;
        let connection = &owner.connection;
        let mut next = Vec::new();
        for (mime, bytes) in super::expand_x11_targets(formats) {
            let target = connection
                .intern_atom(false, mime.as_bytes())?
                .reply()?
                .atom;
            if !next
                .iter()
                .any(|existing: &Arc<Offer>| existing.target == target)
            {
                next.push(Arc::new(Offer { target, bytes }));
            }
        }
        self.offer.claim(
            next.into(),
            || {
                let request =
                    connection.set_selection_owner(owner.window, owner.clipboard, CURRENT_TIME)?;
                Ok((request.sequence_number(), || request.check()))
            },
            || {
                Ok(connection
                    .get_selection_owner(owner.clipboard)?
                    .reply()?
                    .owner
                    == owner.window)
            },
        )
    }
}

impl Drop for X11Writer {
    fn drop(&mut self) {
        // Disconnect wakes pending X11 reads and writes and releases this
        // connection's owner window and event subscriptions on the server.
        let _ = self.wake.shutdown(Shutdown::Both);
        self.offer.cancel();
        if let Some(worker) = self.worker.take() {
            crate::worker::join_worker(worker);
        }
    }
}

fn atom(connection: &RustConnection, existing: bool, name: &str) -> Result<Atom, ReadError> {
    Ok(connection
        .intern_atom(existing, name.as_bytes())
        .map_err(native_error)?
        .reply()
        .map_err(native_error)?
        .atom)
}

fn selection_owner(context: &X11Window) -> Result<Window, ReadError> {
    Ok(context
        .connection
        .get_selection_owner(context.clipboard)
        .map_err(native_error)?
        .reply()
        .map_err(native_error)?
        .owner)
}

fn serve_x11(owner: &X11Window, published: &PublishedOffer, targets: Atom, incr: Atom) {
    let connection = &owner.connection;
    let max_chunk = connection.maximum_request_bytes().saturating_sub(32);
    let mut transfers = Transfers::new();
    while let Ok((event, sequence)) = connection.wait_for_event_with_sequence() {
        match event {
            Event::SelectionRequest(event)
                if event.owner == owner.window
                    && event.selection == owner.clipboard
                    && event.requestor != owner.window =>
            {
                reap_transfers(&mut transfers, Instant::now(), |transfers, window| {
                    stop_watching_transfer(connection, transfers, window);
                });
                let property = if event.property == NONE {
                    event.target
                } else {
                    event.property
                };
                let offer = published.for_request(sequence);
                let accepted = offer.is_some_and(|offer| {
                    let key = (event.requestor, property);
                    if transfers.iter().any(|(active, _)| *active == key) {
                        return false;
                    }
                    if event.target == targets {
                        let atoms: Vec<_> = std::iter::once(targets)
                            .chain(offer.iter().map(|part| part.target))
                            .collect();
                        return connection
                            .change_property32(
                                PropMode::REPLACE,
                                event.requestor,
                                property,
                                AtomEnum::ATOM,
                                &atoms,
                            )
                            .is_ok_and(|request| request.check().is_ok());
                    }
                    let Some(offer) = offer
                        .iter()
                        .find(|part| part.target == event.target)
                        .cloned()
                    else {
                        return false;
                    };
                    if offer.bytes.len() <= max_chunk {
                        return send_chunk(connection, key, offer.target, &offer.bytes);
                    }
                    admit_transfer(
                        &mut transfers,
                        key,
                        offer,
                        Instant::now(),
                        |transfers, offer| start_transfer(connection, transfers, key, incr, offer),
                    )
                });
                notify_x11(connection, event, if accepted { property } else { NONE });
            }
            Event::PropertyNotify(event) if event.state == Property::DELETE => {
                let key = (event.window, event.atom);
                if let Some(index) = transfers.iter().position(|(active, _)| *active == key) {
                    let transfer = &mut transfers[index].1;
                    let target = transfer.offer.target;
                    let chunk = transfer.next_chunk(max_chunk);
                    if !send_chunk(connection, key, target, chunk) || chunk.is_empty() {
                        transfers.remove(index);
                        stop_watching_transfer(connection, &transfers, event.window);
                    } else {
                        transfer.last_progress = Instant::now();
                    }
                }
            }
            Event::SelectionClear(event) if event.selection == owner.clipboard => {
                published
                    .clear(|| selection_owner(owner).is_ok_and(|current| current != owner.window));
            }
            Event::DestroyNotify(event) if event.window == owner.window => break,
            Event::DestroyNotify(event) => {
                transfers.retain(|((window, _), _)| *window != event.window);
            }
            _ => {}
        }
    }
}

fn start_transfer(
    connection: &RustConnection,
    transfers: &Transfers,
    key: (Window, Atom),
    incr: Atom,
    offer: &Offer,
) -> bool {
    let (window, property) = key;
    if !watch_transfer(
        connection,
        window,
        EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY,
    ) {
        return false;
    }
    if !connection
        .change_property32(
            PropMode::REPLACE,
            window,
            property,
            incr,
            &[offer.bytes.len() as u32],
        )
        .is_ok_and(|request| request.check().is_ok())
    {
        stop_watching_transfer(connection, transfers, window);
        return false;
    }
    true
}

fn stop_watching_transfer(connection: &RustConnection, transfers: &Transfers, window: Window) {
    if !transfers
        .iter()
        .any(|((requestor, _), _)| *requestor == window)
    {
        watch_transfer(connection, window, EventMask::NO_EVENT);
    }
}

fn watch_transfer(connection: &RustConnection, window: Window, events: EventMask) -> bool {
    connection
        .change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(events))
        .is_ok_and(|request| request.check().is_ok())
}

fn send_chunk(
    connection: &RustConnection,
    (window, property): (Window, Atom),
    target: Atom,
    bytes: &[u8],
) -> bool {
    connection
        .change_property8(PropMode::REPLACE, window, property, target, bytes)
        .is_ok_and(|request| request.check().is_ok())
}

fn notify_x11(connection: &RustConnection, request: SelectionRequestEvent, property: Atom) {
    let notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: request.time,
        requestor: request.requestor,
        selection: request.selection,
        target: request.target,
        property,
    };
    let _ = connection.send_event(false, request.requestor, EventMask::NO_EVENT, notify);
    let _ = connection.flush();
}

fn read_x11(context: &X11Window, mime: &str, limit: usize) -> Result<Vec<u8>, ReadError> {
    let connection = &context.connection;
    let target = atom(connection, true, mime)?;
    if target == NONE || selection_owner(context)? == NONE {
        return Err(ReadError::ContentUnavailable);
    }
    let (expected_type, expected_format) = if mime == "TARGETS" {
        (u32::from(AtomEnum::ATOM), 32)
    } else {
        (target, 8)
    };
    let incr = atom(connection, false, "INCR")?;
    let property = atom(connection, false, "FRET_CLIPBOARD_MIME")?;
    connection
        .delete_property(context.window, property)
        .map_err(native_error)?
        .check()
        .map_err(native_error)?;
    let request = connection
        .convert_selection(
            context.window,
            context.clipboard,
            target,
            property,
            CURRENT_TIME,
        )
        .map_err(native_error)?;
    let sequence = request.sequence_number();
    request.check().map_err(native_error)?;
    const REPLY_TIMEOUT: Duration = Duration::from_secs(1);
    let mut deadline = Instant::now() + REPLY_TIMEOUT;
    let mut incremental = false;
    let mut bytes = Vec::new();
    while Instant::now() < deadline {
        let Some((event, event_sequence)) = connection
            .poll_for_event_with_sequence()
            .map_err(native_error)?
        else {
            thread::sleep(Duration::from_millis(2));
            continue;
        };
        if event_sequence < sequence {
            continue;
        }
        match event {
            Event::SelectionNotify(event)
                if !incremental
                    && event.requestor == context.window
                    && event.selection == context.clipboard
                    && event.target == target =>
            {
                if event.property != property {
                    return Err(ReadError::ContentUnavailable);
                }
            }
            Event::PropertyNotify(event)
                if incremental
                    && event.window == context.window
                    && event.atom == property
                    && event.state == Property::NEW_VALUE => {}
            _ => continue,
        }
        let data = connection
            .get_property(
                true,
                context.window,
                property,
                AtomEnum::ANY,
                0,
                u32::try_from(limit.saturating_sub(bytes.len()).div_ceil(4).max(1))
                    .unwrap_or(u32::MAX / 4),
            )
            .map_err(native_error)?
            .reply()
            .map_err(native_error)?;
        if data.bytes_after != 0 {
            return Err(ReadError::PayloadTooLarge);
        }
        if !incremental && data.type_ == incr && data.format == 32 {
            if data
                .value32()
                .and_then(|mut values| values.next())
                .is_some_and(|len| len as usize > limit)
            {
                return Err(ReadError::PayloadTooLarge);
            }
            incremental = true;
        } else if data.type_ != expected_type || data.format != expected_format {
            return Err(ReadError::ContentUnavailable);
        } else if data.value.len() > limit.saturating_sub(bytes.len()) {
            return Err(ReadError::PayloadTooLarge);
        } else if !incremental {
            return Ok(data.value);
        } else if data.value.is_empty() {
            return Ok(bytes);
        } else {
            bytes.try_reserve(data.value.len()).map_err(native_error)?;
            bytes.extend(data.value);
        }
        deadline = Instant::now() + REPLY_TIMEOUT;
    }
    Err(native_error("X11 clipboard transfer timed out"))
}

impl std::fmt::Debug for MimeClipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MimeClipboard").finish_non_exhaustive()
    }
}

/// Maximum request size advertised by the default X server, in bytes.
pub fn x11_max_request_bytes() -> Result<usize, ReadError> {
    let (connection, _) = x11rb::connect(None).map_err(native_error)?;
    Ok(connection.maximum_request_bytes())
}
