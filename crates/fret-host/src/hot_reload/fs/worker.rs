use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Instant;

#[derive(Debug)]
pub(super) struct WakeSignal {
    queued: AtomicBool,
    stopped: AtomicBool,
    send: SyncSender<()>,
}

impl WakeSignal {
    pub(super) fn request(&self) {
        if !self.stopped.load(Ordering::Acquire) && !self.queued.swap(true, Ordering::AcqRel) {
            let _ = self.send.try_send(());
        }
    }

    fn begin_poll(&self) {
        self.queued.store(false, Ordering::Release);
    }
}

// Owns the Fn + Send callback on one thread. The watcher and loader can wake the
// host independently, including when the callback re-enters the provider.
#[derive(Debug)]
pub(super) struct Wake {
    signal: Arc<WakeSignal>,
    thread: Option<JoinHandle<()>>,
}

impl Wake {
    pub(super) fn new(call: impl Fn() + Send + 'static) -> io::Result<Self> {
        let (send, requests) = mpsc::sync_channel(1);
        let signal = Arc::new(WakeSignal {
            queued: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            send,
        });
        let shared = Arc::clone(&signal);
        let thread = thread::Builder::new()
            .name("fret-asset-wake".into())
            .spawn(move || {
                while requests.recv().is_ok() && !shared.stopped.load(Ordering::Acquire) {
                    if let Err(payload) = catch_unwind(AssertUnwindSafe(&call)) {
                        shared.begin_poll();
                        // A custom panic payload may also panic in its destructor.
                        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                            std::mem::forget(payload);
                        }
                    }
                }
            })?;
        Ok(Self {
            signal,
            thread: Some(thread),
        })
    }

    pub(super) fn signal(&self) -> Arc<WakeSignal> {
        Arc::clone(&self.signal)
    }

    pub(super) fn request(&self) {
        self.signal.request();
    }

    pub(super) fn begin_poll(&self) {
        self.signal.begin_poll();
    }

    pub(super) fn stop(&self) {
        self.signal.stopped.store(true, Ordering::Release);
        let _ = self.signal.send.try_send(());
    }
}

impl Drop for Wake {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            crate::worker::join_worker(thread);
        }
    }
}

enum Work {
    Load {
        run: Box<dyn FnOnce(&AtomicBool) + Send>,
        notify: bool,
    },
    RetryAt(Option<Instant>),
}

#[derive(Debug)]
pub(super) struct Loader {
    send: Option<Sender<Work>>,
    armed: Option<Instant>,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Loader {
    pub(super) fn new(wake: Arc<WakeSignal>) -> io::Result<Self> {
        let (send, jobs) = mpsc::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let shutdown = Arc::clone(&stopped);
        let thread = thread::Builder::new()
            .name("fret-asset-loader".into())
            .spawn(move || {
                let mut deadline: Option<Instant> = None;
                while !shutdown.load(Ordering::Acquire) {
                    let job = match deadline {
                        Some(at) => jobs.recv_timeout(at.saturating_duration_since(Instant::now())),
                        None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    };
                    if shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    match job {
                        Ok(Work::Load { run, notify }) => {
                            run(&shutdown);
                            if notify && !shutdown.load(Ordering::Acquire) {
                                wake.request();
                            }
                        }
                        Ok(Work::RetryAt(next)) => deadline = next,
                        Err(RecvTimeoutError::Timeout) => {
                            deadline = None;
                            wake.request();
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            })?;
        Ok(Self {
            send: Some(send),
            armed: None,
            stopped,
            thread: Some(thread),
        })
    }

    pub(super) fn arm(&mut self, deadline: Option<Instant>) {
        if self.armed != deadline {
            self.armed = deadline;
            self.send(Work::RetryAt(deadline));
        }
    }

    pub(super) fn retry_due(&self, now: Instant) -> bool {
        self.armed.is_some_and(|deadline| deadline <= now)
    }

    pub(super) fn submit<T: Send + 'static>(
        &self,
        notify: bool,
        run: impl FnOnce(&AtomicBool) -> T + Send + 'static,
    ) -> Receiver<T> {
        let (send, result) = mpsc::channel();
        self.send(Work::Load {
            run: Box::new(move |stopped| {
                let _ = send.send(run(stopped));
            }),
            notify,
        });
        result
    }

    pub(super) fn load<T: Send + 'static>(&self, run: impl FnOnce() -> T + Send + 'static) -> T {
        self.submit(false, |_| run())
            .recv()
            .expect("asset loader stopped")
    }

    fn send(&self, work: Work) {
        self.send
            .as_ref()
            .expect("live asset loader")
            .send(work)
            .expect("asset loader stopped");
    }
}

impl Drop for Loader {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        drop(self.send.take());
        if let Some(thread) = self.thread.take() {
            crate::worker::join_worker(thread);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn stalled_loader_detaches_and_observes_shutdown_before_notifying() {
        let (notify, notified) = mpsc::channel();
        let wake = Wake::new(move || notify.send(()).unwrap()).unwrap();
        let loader = Loader::new(wake.signal()).unwrap();
        let (start, started) = mpsc::channel();
        let (resume, blocked) = mpsc::channel();
        let result = loader.submit(true, move |stopped| {
            start.send(()).unwrap();
            let resumed = blocked.recv_timeout(WAIT).is_ok();
            resumed && stopped.load(Ordering::Acquire)
        });
        started.recv_timeout(WAIT).unwrap();
        let queued = loader.submit(false, |_| ());
        let start = Instant::now();
        drop(loader);
        assert!(start.elapsed() < Duration::from_secs(3));
        resume.send(()).unwrap();
        assert_eq!(result.recv_timeout(WAIT), Ok(true));
        assert_eq!(
            queued.recv_timeout(WAIT),
            Err(RecvTimeoutError::Disconnected)
        );
        assert!(!wake.signal.queued.load(Ordering::Acquire));
        drop(wake);
        assert_eq!(notified.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn stalled_callback_does_not_block_drop_or_admit_another_wake() {
        let (start, started) = mpsc::channel();
        let (resume, blocked) = mpsc::channel();
        let wake = Wake::new(move || {
            start.send(()).unwrap();
            let _ = blocked.recv_timeout(WAIT);
        })
        .unwrap();
        wake.request();
        started.recv_timeout(WAIT).unwrap();
        wake.begin_poll();
        wake.request();
        let start = Instant::now();
        drop(wake);
        assert!(start.elapsed() < Duration::from_secs(3));
        resume.send(()).unwrap();
        assert_eq!(
            started.recv_timeout(WAIT),
            Err(RecvTimeoutError::Disconnected)
        );
    }
}
