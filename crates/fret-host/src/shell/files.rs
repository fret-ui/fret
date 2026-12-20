#[cfg(target_os = "linux")]
use crate::worker::{join_worker, lock_recover};
#[cfg(target_os = "linux")]
use std::io;
#[cfg(target_os = "linux")]
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
#[cfg(target_os = "linux")]
use std::os::{fd::AsFd, unix::net::UnixStream};
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::thread::{self, JoinHandle};
#[cfg(target_os = "linux")]
use std::time::Duration;
#[cfg(target_os = "linux")]
use x11rb::reexports::x11rb_protocol::{
    parse_display::{ConnectAddress, parse_display},
    xauth::get_auth,
};
#[cfg(target_os = "linux")]
use x11rb::rust_connection::{DefaultStream, RustConnection};

#[cfg(target_os = "linux")]
pub(super) type X11Connection = (x11rb::rust_connection::RustConnection, usize);

#[cfg(target_os = "linux")]
type X11Slot = Mutex<Option<Arc<X11Connection>>>;

#[cfg(target_os = "linux")]
#[derive(Default)]
struct ConnectionAttempt {
    stopped: bool,
    setup_socket: Option<UnixStream>,
}

#[cfg(target_os = "linux")]
struct Connector {
    attempt: Arc<Mutex<ConnectionAttempt>>,
    thread: JoinHandle<()>,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
pub(super) struct X11 {
    connection: Arc<X11Slot>,
    connector: Mutex<Option<Connector>>,
}

#[cfg(target_os = "linux")]
impl X11 {
    pub(super) fn connect(&self) {
        if std::env::var_os("DISPLAY").is_some() {
            self.start(connect_display);
        }
    }

    fn start(
        &self,
        connect: impl FnOnce(&Mutex<ConnectionAttempt>) -> Option<X11Connection> + Send + 'static,
    ) {
        let mut connector = lock_recover(&self.connector);
        if connector
            .as_ref()
            .is_some_and(|worker| !worker.thread.is_finished())
            || lock_recover(&self.connection).is_some()
        {
            return;
        }
        if let Some(previous) = connector.take() {
            join_worker(previous.thread);
        }
        let destination = Arc::clone(&self.connection);
        let attempt = Arc::new(Mutex::new(ConnectionAttempt::default()));
        let active = Arc::clone(&attempt);
        *connector = thread::Builder::new()
            .name("fret-files-x11".into())
            .spawn(move || {
                if let Some(connection) = connect(&active) {
                    let attempt = lock_recover(&active);
                    if !attempt.stopped {
                        *lock_recover(&destination) = Some(Arc::new(connection));
                    }
                }
            })
            .ok()
            .map(|thread| Connector { attempt, thread });
    }

    pub(super) fn get(&self) -> Option<Arc<X11Connection>> {
        let connection = lock_recover(&self.connection).clone();
        if connection.is_none() {
            self.connect();
        }
        connection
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
                let mut slot = lock_recover(&self.connection);
                if slot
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
impl Drop for X11 {
    fn drop(&mut self) {
        if let Some(worker) = self
            .connector
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let socket = {
                let mut attempt = lock_recover(&worker.attempt);
                attempt.stopped = true;
                attempt.setup_socket.take()
            };
            if let Some(socket) = socket {
                let _ = socket.shutdown(Shutdown::Both);
            }
            // DNS and connect may still be in the OS before socket registration.
            join_worker(worker.thread);
        }
    }
}

#[cfg(target_os = "linux")]
fn connect_display(attempt: &Mutex<ConnectionAttempt>) -> Option<X11Connection> {
    let display = parse_display(None).ok()?;
    for address in display.connect_instruction() {
        if lock_recover(attempt).stopped {
            break;
        }
        let stream = match address {
            ConnectAddress::Hostname(host, port) => {
                (host, port).to_socket_addrs().and_then(|addrs| {
                    addrs
                        .take_while(|_| !lock_recover(attempt).stopped)
                        .find_map(|address| {
                            TcpStream::connect_timeout(&address, Duration::from_millis(250)).ok()
                        })
                        .ok_or_else(|| io::Error::from(io::ErrorKind::NotConnected))
                        .and_then(DefaultStream::from_tcp_stream)
                })
            }
            _ => DefaultStream::connect(&address),
        };
        let Ok((stream, (family, peer))) = stream else {
            continue;
        };
        if lock_recover(attempt).stopped {
            return None;
        }
        let (auth_name, auth_data) = get_auth(family, &peer, display.display)
            .ok()
            .flatten()
            .unwrap_or_default();
        // Like the clipboard connection, use the duplicate only for shutdown(2).
        let socket = UnixStream::from(stream.as_fd().try_clone_to_owned().ok()?);
        let screen = usize::from(display.screen);
        let connection = finish_setup(attempt, socket, || {
            RustConnection::connect_to_stream_with_auth_info(stream, screen, auth_name, auth_data)
                .ok()
        })?;
        return Some((connection, screen));
    }
    None
}

#[cfg(target_os = "linux")]
fn finish_setup<T>(
    attempt: &Mutex<ConnectionAttempt>,
    socket: UnixStream,
    connect: impl FnOnce() -> Option<T>,
) -> Option<T> {
    {
        let mut attempt = lock_recover(attempt);
        if attempt.stopped {
            return None;
        }
        attempt.setup_socket = Some(socket);
    }
    let result = connect();
    let mut attempt = lock_recover(attempt);
    attempt.setup_socket = None;
    if attempt.stopped { None } else { result }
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
fn x11_recovers_poisoned_connector_connection_and_setup_locks() {
    fn poison<T>(mutex: &Mutex<T>) {
        let _ = std::panic::catch_unwind(|| {
            let _guard = mutex.lock().unwrap();
            panic!("simulated backend failure");
        });
        assert!(mutex.is_poisoned());
    }

    let x11 = X11::default();
    poison(&x11.connector);
    poison(&x11.connection);
    let (ready, completed) = std::sync::mpsc::channel();
    x11.start(move |attempt| {
        use x11rb::protocol::xproto::Setup;
        poison(attempt);
        let (client, _server) = UnixStream::pair().unwrap();
        let socket = client.try_clone().unwrap();
        let (stream, _) = DefaultStream::from_unix_stream(client).unwrap();
        let connection = finish_setup(attempt, socket, || {
            RustConnection::for_connected_stream(
                stream,
                Setup {
                    resource_id_base: 0x0010_0000,
                    resource_id_mask: 0x000f_ffff,
                    maximum_request_length: u16::MAX,
                    ..Default::default()
                },
            )
            .ok()
        })?;
        ready.send(()).unwrap();
        Some((connection, 0))
    });
    completed.recv_timeout(Duration::from_secs(5)).unwrap();
    let worker = lock_recover(&x11.connector).take().unwrap();
    join_worker(worker.thread);
    assert!(x11.get().is_some());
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
    *x11.connection.lock().unwrap() = Some(Arc::new((connection, 0)));
    drop(server);

    assert!(x11.query_pointer(42).is_none());
    assert!(x11.connection.lock().unwrap().is_none());
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn x11_file_connector_retries_an_empty_slot_and_joins_its_worker() {
    let x11 = X11::default();
    x11.start(|_| None);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !x11
        .connector
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .thread
        .is_finished()
    {
        assert!(std::time::Instant::now() < deadline);
        thread::yield_now();
    }
    let (completed, completion) = std::sync::mpsc::channel();
    x11.start(move |_| {
        completed.send(()).unwrap();
        None
    });
    drop(x11);
    assert_eq!(completion.try_recv(), Ok(()));
    assert_eq!(
        completion.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    );
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn dropping_the_x11_connector_interrupts_a_stalled_setup() {
    let x11 = X11::default();
    let (client, mut server) = UnixStream::pair().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let socket = client.try_clone().unwrap();
    let (stream, _) = DefaultStream::from_unix_stream(client).unwrap();
    let (completed, completion) = std::sync::mpsc::channel();
    x11.start(move |attempt| {
        let connection = finish_setup(attempt, socket, || {
            RustConnection::connect_to_stream(stream, 0).ok()
        });
        completed.send(connection.is_none()).unwrap();
        connection.map(|connection| (connection, 0))
    });
    // Read the setup request without sending a reply.
    use std::io::Read;
    server.read_exact(&mut [0; 12]).unwrap();
    drop(x11);
    assert_eq!(completion.try_recv(), Ok(true));
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn dropping_the_x11_connector_is_bounded_before_socket_registration() {
    use std::sync::mpsc;

    let x11 = X11::default();
    let (started, running) = mpsc::channel();
    let (resume, blocked) = mpsc::channel();
    let (completed, completion) = mpsc::channel();
    let (client, _server) = UnixStream::pair().unwrap();
    x11.start(move |attempt| {
        started.send(()).unwrap();
        blocked.recv().unwrap();
        let result = finish_setup::<X11Connection>(attempt, client, || {
            panic!("socket setup started after shutdown")
        });
        completed.send(result.is_none()).unwrap();
        result
    });
    running.recv_timeout(Duration::from_secs(5)).unwrap();

    let (dropped, teardown) = mpsc::channel();
    let dropper = thread::spawn(move || {
        drop(x11);
        dropped.send(()).unwrap();
    });
    let while_blocked = teardown.recv_timeout(Duration::from_secs(3));
    resume.send(()).unwrap();
    dropper.join().unwrap();
    assert_eq!(while_blocked, Ok(()));
    assert_eq!(completion.recv_timeout(Duration::from_secs(5)), Ok(true));
}
