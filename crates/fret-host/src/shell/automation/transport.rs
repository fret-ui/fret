use super::{config::*, dispatch::ExternalDriverExecutor, protocol::*};
use crate::{
    HostApp, HostEventProxy, HostSession,
    session::{HostEvent, driver::Driver},
};
use DriverErrorCode as Error;
use std::{
    fmt,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpListener},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use winit::event_loop::ActiveEventLoop;

mod stdio;
#[cfg(test)]
mod tests;
#[cfg(unix)]
mod unix;

const POLL: Duration = Duration::from_millis(25);
const WRITE_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Default)]
struct ActiveClient {
    shutdown: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl ActiveClient {
    fn disconnect(&self) {
        let shutdown = crate::worker::lock_recover(&self.shutdown).take();
        if let Some(shutdown) = shutdown {
            shutdown();
        }
    }
}

struct Pending {
    request: DriverRequest,
    reply: mpsc::Sender<DriverResponse>,
}

#[test]
fn a_saturated_queue_rejects_without_waiting() {
    let (sender, _receiver) = mpsc::sync_channel(1);
    let (reply, _response) = mpsc::channel();
    assert!(
        sender
            .try_send(Pending {
                request: DriverRequest::default(),
                reply
            })
            .is_ok()
    );
    let worker = Worker {
        sender,
        proxy: None,
        stop: Arc::new(AtomicBool::new(false)),
        active: Arc::default(),
        report: ExternalDriverReport::new(ExternalDriverEndpoint::Stdin),
        limits: ExternalDriverLimits::default(),
    };
    assert_eq!(
        worker.submit(DriverRequest::default()).error,
        Some(Error::QueueFull)
    );
}

struct Worker {
    sender: mpsc::SyncSender<Pending>,
    proxy: Option<HostEventProxy>,
    stop: Arc<AtomicBool>,
    active: Arc<ActiveClient>,
    report: ExternalDriverReport,
    limits: ExternalDriverLimits,
}

struct SocketIo<'a, Stream> {
    stream: Stream,
    stopped: &'a AtomicBool,
    handshake: Option<Instant>,
}

impl<Stream: Read> Read for SocketIo<'_, Stream> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.stopped.load(Ordering::Acquire)
            || self
                .handshake
                .is_some_and(|start| start.elapsed() >= Duration::from_secs(5))
        {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        self.stream.read(buffer)
    }
}

impl Worker {
    fn submit(&self, request: DriverRequest) -> DriverResponse {
        let id = request.id;
        let (reply, response) = mpsc::channel();
        if let Err(error) = self.sender.try_send(Pending { request, reply }) {
            return DriverResponse::failure(
                id,
                match error {
                    mpsc::TrySendError::Full(_) => Error::QueueFull,
                    mpsc::TrySendError::Disconnected(_) => Error::Closed,
                },
            );
        }
        if let Some(proxy) = &self.proxy
            && proxy.send_event(HostEvent::ExternalDriver).is_err()
        {
            self.stop.store(true, Ordering::Release);
            return DriverResponse::failure(id, Error::Closed);
        }
        loop {
            match response.recv_timeout(POLL) {
                Ok(response) => return response,
                Err(mpsc::RecvTimeoutError::Timeout) if !self.stop.load(Ordering::Acquire) => {}
                _ => return DriverResponse::failure(id, Error::Closed),
            }
        }
    }

    fn listen(&self, mut accept: impl FnMut() -> io::Result<bool>) {
        while !self.stop.load(Ordering::Acquire) {
            match accept() {
                Ok(true) => break,
                Ok(false) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::park_timeout(POLL)
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => thread::park_timeout(POLL),
            }
        }
    }

    fn client(
        &self,
        stream: impl Read + Write,
        write_timeout: impl Fn(Duration) -> io::Result<()>,
        disconnect: impl FnOnce() + Send + 'static,
    ) -> bool {
        // Register before checking stop so a concurrent drop either interrupts
        // this connection or prevents the first blocking read.
        *crate::worker::lock_recover(&self.active.shutdown) = Some(Box::new(disconnect));
        let shutdown = self.serve_client(stream, write_timeout);
        self.active.disconnect();
        shutdown
    }

    fn serve_client(
        &self,
        stream: impl Read + Write,
        write_timeout: impl Fn(Duration) -> io::Result<()>,
    ) -> bool {
        let mut reader = BufReader::new(SocketIo {
            stream,
            stopped: &self.stop,
            handshake: Some(Instant::now()),
        });
        let mut framing = Framing::new(self.limits.message_bytes);
        let mut authenticated = false;
        while !self.stop.load(Ordering::Acquire) {
            let response = match framing.next(&mut reader, &self.report, |request| {
                authenticated = true;
                self.submit(request)
            }) {
                Ok(Some(response)) => response,
                Ok(None) => break,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(_) => break,
            };
            if authenticated {
                reader.get_mut().handshake = None;
            }
            let shutdown = shutdown(&response);
            let Ok(bytes) = response_bytes(response, self.limits.message_bytes) else {
                return shutdown;
            };
            let result = write_frame(
                &bytes,
                &self.stop,
                Instant::now() + WRITE_TIMEOUT,
                |bytes, remaining| {
                    write_timeout(remaining)?;
                    reader.get_mut().stream.write(bytes)
                },
            );
            if result.is_err() || shutdown {
                return shutdown;
            }
        }
        false
    }
}

/// Driver worker and bounded queue serviced by the host thread.
pub struct ExternalDriverRuntime {
    report: ExternalDriverReport,
    executor: ExternalDriverExecutor,
    pending: mpsc::Receiver<Pending>,
    stop: Arc<AtomicBool>,
    active: Arc<ActiveClient>,
    worker: Option<JoinHandle<()>>,
    stdio: Option<stdio::Relay>,
}

impl fmt::Debug for ExternalDriverRuntime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExternalDriverRuntime")
            .field("report", &self.report)
            .finish_non_exhaustive()
    }
}

impl ExternalDriverRuntime {
    /// Start a headless transport with the configured budgets.
    pub fn start(config: ExternalDriverConfig) -> Result<Self, ExternalDriverError> {
        Self::spawn(config, None)
    }

    pub(in crate::session) fn start_live(
        config: ExternalDriverConfig,
        proxy: HostEventProxy,
    ) -> Result<Self, ExternalDriverError> {
        Self::spawn(config, Some(proxy))
    }

    fn spawn(
        config: ExternalDriverConfig,
        proxy: Option<HostEventProxy>,
    ) -> Result<Self, ExternalDriverError> {
        Self::spawn_with_stdio(
            config,
            proxy,
            std::process::Stdio::inherit(),
            std::process::Stdio::inherit(),
        )
    }

    fn spawn_with_stdio(
        config: ExternalDriverConfig,
        proxy: Option<HostEventProxy>,
        stdin: std::process::Stdio,
        stdout: std::process::Stdio,
    ) -> Result<Self, ExternalDriverError> {
        let ExternalDriverConfig { endpoint, limits } = config;
        if limits.queued_requests == 0 {
            return Err(ExternalDriverError::InvalidLimits);
        }
        let mut stdio = None;
        let task: Box<dyn FnOnce(Worker) + Send>;
        let endpoint = match endpoint {
            ExternalDriverEndpoint::Stdin => {
                let (relay, input, output) = stdio::Relay::start(stdin, stdout)?;
                stdio = Some(relay);
                task = Box::new(move |worker| {
                    let _ = serve(
                        BufReader::new(input),
                        output,
                        &worker.report,
                        worker.limits.message_bytes,
                        Some(&worker.stop),
                        |request| worker.submit(request),
                    );
                    worker.stop.store(true, Ordering::Release);
                    if let Some(proxy) = worker.proxy {
                        let _ = proxy.send_event(HostEvent::ExternalDriver);
                    }
                });
                ExternalDriverEndpoint::Stdin
            }
            ExternalDriverEndpoint::Tcp(addr) => {
                if !addr.ip().is_loopback() {
                    return Err(ExternalDriverError::InvalidEndpoint);
                }
                let listener = TcpListener::bind(addr)?;
                listener.set_nonblocking(true)?;
                let bound = listener.local_addr()?;
                task = Box::new(move |worker| {
                    worker.listen(|| {
                        let (stream, peer) = listener.accept()?;
                        if !peer.ip().is_loopback() {
                            return Ok(false);
                        }
                        stream.set_nonblocking(false)?;
                        stream.set_read_timeout(Some(Duration::from_millis(150)))?;
                        let active = stream.try_clone()?;
                        Ok(worker.client(
                            &stream,
                            |remaining| stream.set_write_timeout(Some(remaining)),
                            move || {
                                let _ = active.shutdown(Shutdown::Both);
                            },
                        ))
                    })
                });
                ExternalDriverEndpoint::Tcp(bound)
            }
            #[cfg(unix)]
            ExternalDriverEndpoint::Unix(path) => {
                let listener = unix::Listener::bind(&path)?;
                task = Box::new(move |worker| worker.listen(|| listener.accept(&worker)));
                ExternalDriverEndpoint::Unix(path)
            }
        };
        let report = ExternalDriverReport::new(endpoint);
        let (sender, pending) = mpsc::sync_channel(limits.queued_requests);
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(ActiveClient::default());
        let worker = Worker {
            sender,
            proxy,
            stop: stop.clone(),
            active: active.clone(),
            report: report.clone(),
            limits,
        };
        let worker = thread::Builder::new()
            .name("fret-driver".into())
            .spawn(move || task(worker))?;
        Ok(Self {
            report,
            pending,
            stop,
            active,
            worker: Some(worker),
            stdio,
            executor: ExternalDriverExecutor::with_limits(limits),
        })
    }

    /// Connection details for the active transport.
    pub fn report(&self) -> &ExternalDriverReport {
        &self.report
    }

    /// Wait up to the supplied duration and process at most one request.
    pub fn pump_headless(&mut self, session: &mut HostSession, wait: Duration) -> bool {
        self.pump_headless_with_app(session, &mut (), wait)
    }

    /// Process one queued request with application callbacks, returning false on timeout or disconnect.
    pub fn pump_headless_with_app(
        &mut self,
        session: &mut HostSession,
        app: &mut impl HostApp,
        wait: Duration,
    ) -> bool {
        let Ok(pending) = self.pending.recv_timeout(wait) else {
            if self.stopped() {
                self.executor.release_input_denial(session);
                self.release_clock(session);
            }
            return false;
        };
        let reply = self
            .executor
            .execute_headless_with_app(session, app, pending.request);
        let _ = pending.reply.send(reply);
        true
    }

    /// Release the virtual clock for surfaces controlled by this runtime.
    pub fn release_clock(&mut self, session: &mut HostSession) {
        self.executor.release_clock(session);
    }

    pub(in crate::session) fn pump_live<App: HostApp>(
        &mut self,
        driver: &mut Driver<App>,
        events: &dyn ActiveEventLoop,
    ) -> bool {
        if let Ok(pending) = self.pending.try_recv() {
            let reply = self.executor.execute_live(driver, events, pending.request);
            let _ = pending.reply.send(reply);
        }
        self.executor.closed
    }

    pub(in crate::session) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

impl Drop for ExternalDriverRuntime {
    fn drop(&mut self) {
        // A live shutdown request drops the runtime as soon as its reply is
        // queued. Give the final frame and any buffered stdio bytes one budget.
        let deadline = Instant::now() + crate::worker::SHUTDOWN_TIMEOUT;
        if self.executor.closed {
            let _ = self.pending.recv_timeout(crate::worker::SHUTDOWN_TIMEOUT);
        }
        if self.stopped()
            && let Some(relay) = &mut self.stdio
        {
            relay.drain(deadline);
        }
        self.stop.store(true, Ordering::Release);
        self.active.disconnect();
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            drop(self.stdio.take());
            crate::worker::join_worker(worker);
        }
    }
}

impl ExternalDriverExecutor {
    /// Serve headless requests from a buffered stream and write replies.
    pub fn serve_headless(
        &mut self,
        session: &mut HostSession,
        input: impl BufRead,
        output: impl Write,
    ) -> io::Result<()> {
        self.serve_headless_with_app(session, &mut (), input, output)
    }

    /// Serve requests with application callbacks and release virtual time on exit.
    pub fn serve_headless_with_app(
        &mut self,
        session: &mut HostSession,
        app: &mut impl HostApp,
        input: impl BufRead,
        output: impl Write,
    ) -> io::Result<()> {
        let result = serve(
            input,
            output,
            &ExternalDriverReport::new(ExternalDriverEndpoint::Stdin),
            self.limits.message_bytes,
            None,
            |request| self.execute_headless_with_app(session, app, request),
        );
        self.release_clock(session);
        result
    }
}

fn serve(
    mut input: impl BufRead,
    mut output: impl Write,
    report: &ExternalDriverReport,
    limit: usize,
    stop: Option<&AtomicBool>,
    mut dispatch: impl FnMut(DriverRequest) -> DriverResponse,
) -> io::Result<()> {
    let mut framing = Framing::new(limit);
    while let Some(response) = framing.next(&mut input, report, &mut dispatch)? {
        let done = shutdown(&response);
        let bytes = response_bytes(response, limit)?;
        if let Some(stop) = stop {
            write_frame(&bytes, stop, Instant::now() + WRITE_TIMEOUT, |bytes, _| {
                output.write(bytes)
            })?;
        } else {
            output.write_all(&bytes)?;
        }
        output.flush()?;
        if done {
            break;
        }
    }
    Ok(())
}

fn shutdown(response: &DriverResponse) -> bool {
    response
        .result
        .as_ref()
        .is_some_and(|result| result["shutdown"] == true)
}

fn response_bytes(response: DriverResponse, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&response)?;
    if bytes.len() > limit {
        bytes = serde_json::to_vec(&DriverResponse::failure(
            response.id,
            Error::MessageTooLarge,
        ))?;
        if bytes.len() > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    bytes.push(b'\n');
    Ok(bytes)
}

fn write_frame(
    mut bytes: &[u8],
    stop: &AtomicBool,
    deadline: Instant,
    mut write: impl FnMut(&[u8], Duration) -> io::Result<usize>,
) -> io::Result<()> {
    while !bytes.is_empty() {
        if stop.load(Ordering::Acquire) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match write(bytes, remaining) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

struct Framing {
    line: Vec<u8>,
    limit: usize,
    discarding: bool,
}

impl Framing {
    fn new(limit: usize) -> Self {
        Self {
            line: Vec::new(),
            limit,
            discarding: false,
        }
    }

    fn next(
        &mut self,
        input: &mut impl BufRead,
        report: &ExternalDriverReport,
        dispatch: impl FnOnce(DriverRequest) -> DriverResponse,
    ) -> io::Result<Option<DriverResponse>> {
        loop {
            let remaining = self.limit + 1 - self.line.len();
            let count =
                Read::take(&mut *input, remaining as u64).read_until(b'\n', &mut self.line)?;
            if count == 0 && self.line.is_empty() {
                return Ok(None);
            }
            let complete = self.line.last() == Some(&b'\n');
            if self.discarding {
                self.line.clear();
                self.discarding = !complete;
                if count == 0 {
                    return Ok(None);
                }
                continue;
            }
            if complete {
                self.line.pop();
            }
            if self.line.len() > self.limit {
                self.line.clear();
                self.discarding = true;
                return Ok(Some(DriverResponse::failure(0, Error::MessageTooLarge)));
            }
            let request = serde_json::from_slice::<DriverRequest>(&self.line);
            self.line.clear();
            return Ok(Some(match request {
                Err(_) => DriverResponse::failure(0, Error::MalformedJson),
                Ok(request) if !report.authenticates(request.token.as_deref()) => {
                    DriverResponse::failure(request.id, Error::Unauthorized)
                }
                Ok(request) if request.version != PROTOCOL_VERSION => {
                    DriverResponse::failure(request.id, Error::UnsupportedVersion)
                }
                Ok(request) => dispatch(request),
            }));
        }
    }
}
