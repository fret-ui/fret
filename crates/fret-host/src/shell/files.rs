#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex, Weak};
#[cfg(target_os = "linux")]
use std::thread::{self, JoinHandle};

#[cfg(target_os = "linux")]
pub(super) type X11Connection = (x11rb::rust_connection::RustConnection, usize);

#[cfg(target_os = "linux")]
type X11Slot = Mutex<Option<Arc<X11Connection>>>;

// Share one handshake across sessions. Only the setup worker and the sessions
// using the connection keep its result alive.
#[cfg(target_os = "linux")]
static X11_CONNECTOR: Mutex<Option<Connector>> = Mutex::new(None);

#[cfg(target_os = "linux")]
struct Connector {
    worker: JoinHandle<()>,
    slot: Weak<X11Slot>,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
pub(super) struct X11(Arc<X11Slot>);

#[cfg(target_os = "linux")]
impl X11 {
    pub(super) fn connect(&mut self) {
        if std::env::var_os("DISPLAY").is_none() || self.get().is_some() {
            return;
        }
        let Ok(mut connector) = X11_CONNECTOR.lock() else {
            return;
        };
        if let Some(active) = &*connector
            && let Some(slot) = active.slot.upgrade()
            && (!active.worker.is_finished() || slot.lock().is_ok_and(|slot| slot.is_some()))
        {
            self.0 = slot;
            return;
        }
        if let Some(active) = &*connector
            && !active.worker.is_finished()
        {
            return;
        }
        if let Some(previous) = connector.take() {
            let _ = previous.worker.join();
        }
        let destination = self.0.clone();
        *connector = thread::Builder::new()
            .name("fret-files-x11".into())
            .spawn(move || {
                if let Ok(connection) = x11rb::connect(None)
                    && let Ok(mut slot) = destination.lock()
                {
                    *slot = Some(Arc::new(connection));
                }
            })
            .ok()
            .map(|worker| Connector {
                worker,
                slot: Arc::downgrade(&self.0),
            });
    }

    pub(super) fn get(&self) -> Option<Arc<X11Connection>> {
        self.0.lock().ok()?.clone()
    }

    pub(super) fn query_pointer(
        &self,
        xid: u32,
    ) -> Option<x11rb::protocol::xproto::QueryPointerReply> {
        use x11rb::errors::ReplyError;
        use x11rb::protocol::xproto::ConnectionExt;

        let connection = self.get()?;
        match connection
            .0
            .query_pointer(xid)
            .map_err(ReplyError::from)
            .and_then(|cookie| cookie.reply())
        {
            Ok(position) => Some(position),
            Err(ReplyError::ConnectionError(_)) => {
                if let Ok(mut slot) = self.0.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &connection))
                {
                    *slot = None;
                }
                None
            }
            Err(ReplyError::X11Error(_)) => None,
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn xid(window: &dyn winit::window::Window) -> Option<u32> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok(),
        RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
        _ => None,
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn x11_file_pointer_evicts_a_disconnected_socket() {
    use std::os::unix::net::UnixStream;

    use x11rb::protocol::xproto::Setup;
    use x11rb::rust_connection::{DefaultStream, RustConnection};

    let (client, server) = UnixStream::pair().unwrap();
    let (stream, _) = DefaultStream::from_unix_stream(client).unwrap();
    let setup = Setup {
        resource_id_base: 0x0010_0000,
        resource_id_mask: 0x000f_ffff,
        maximum_request_length: u16::MAX,
        ..Default::default()
    };
    let connection = RustConnection::for_connected_stream(stream, setup).unwrap();
    let x11 = X11::default();
    *x11.0.lock().unwrap() = Some(std::sync::Arc::new((connection, 0)));
    drop(server);

    assert!(x11.query_pointer(42).is_none());
    assert!(x11.get().is_none());
}
