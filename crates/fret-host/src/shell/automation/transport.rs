use super::{config::*, dispatch::ExternalDriverExecutor, protocol::*};
use crate::{
    HostApp, HostEventProxy, HostSession,
    session::{HostEvent, driver::Driver},
};
use DriverErrorCode as Error;
use std::{
    fmt,
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use winit::event_loop::ActiveEventLoop;

mod stdio;
#[cfg(unix)]
mod unix;

const POLL: Duration = Duration::from_millis(25);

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

    fn client(&self, stream: impl Read + Write) -> bool {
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
            if write_response(
                &mut reader.get_mut().stream,
                response,
                self.limits.message_bytes,
            )
            .is_err()
                || shutdown
            {
                return shutdown;
            }
        }
        false
    }
}

pub struct ExternalDriverRuntime {
    report: ExternalDriverReport,
    executor: ExternalDriverExecutor,
    pending: mpsc::Receiver<Pending>,
    stop: Arc<AtomicBool>,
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
        let ExternalDriverConfig { endpoint, limits } = config;
        if limits.queued_requests == 0 {
            return Err(ExternalDriverError::InvalidLimits);
        }
        let mut stdio = None;
        let task: Box<dyn FnOnce(Worker) + Send>;
        let endpoint = match endpoint {
            ExternalDriverEndpoint::Stdin => {
                let (relay, input) = stdio::Relay::start()?;
                stdio = Some(relay);
                task = Box::new(move |worker| {
                    let _ = serve(
                        BufReader::new(input),
                        io::stdout(),
                        &worker.report,
                        worker.limits.message_bytes,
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
                        stream.set_write_timeout(Some(Duration::from_millis(500)))?;
                        Ok(worker.client(&stream))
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
        let worker = Worker {
            sender,
            proxy,
            stop: stop.clone(),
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
            worker: Some(worker),
            stdio,
            executor: ExternalDriverExecutor::with_limits(limits),
        })
    }

    pub fn report(&self) -> &ExternalDriverReport {
        &self.report
    }

    pub fn pump_headless(&mut self, session: &mut HostSession, wait: Duration) -> bool {
        self.pump_headless_with_app(session, &mut (), wait)
    }

    pub fn pump_headless_with_app(
        &mut self,
        session: &mut HostSession,
        app: &mut impl HostApp,
        wait: Duration,
    ) -> bool {
        let Ok(pending) = self.pending.recv_timeout(wait) else {
            if self.stopped() {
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
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            drop(self.stdio.take());
            crate::worker::join_worker(worker);
        }
    }
}

impl ExternalDriverExecutor {
    pub fn serve_headless(
        &mut self,
        session: &mut HostSession,
        input: impl BufRead,
        output: impl Write,
    ) -> io::Result<()> {
        self.serve_headless_with_app(session, &mut (), input, output)
    }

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
    mut dispatch: impl FnMut(DriverRequest) -> DriverResponse,
) -> io::Result<()> {
    let mut framing = Framing::new(limit);
    while let Some(response) = framing.next(&mut input, report, &mut dispatch)? {
        let done = shutdown(&response);
        write_response(&mut output, response, limit)?;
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

fn write_response(
    mut writer: impl Write,
    response: DriverResponse,
    limit: usize,
) -> io::Result<()> {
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
    writer.write_all(&bytes)?;
    writer.flush()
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
