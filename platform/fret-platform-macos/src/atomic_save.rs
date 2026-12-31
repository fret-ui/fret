//! Directory notifications for editors that replace files by renaming them.
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use kqueue::{EventData, EventFilter, FilterFlag, Ident, Watcher};

/// Coalesces directory writes until the host consumes the change flag.
/// Dropping the watch signals the worker and waits at most 500 ms for shutdown.
#[derive(Debug)]
pub struct AtomicSaveWatch {
    changed: Arc<AtomicBool>,
    stop: Option<UnixStream>,
    thread: Option<JoinHandle<()>>,
}

impl AtomicSaveWatch {
    /// Watch `root` for directory entry changes. `wake` runs on the watcher thread.
    pub fn new(root: &Path, wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        let directory = File::open(root)?;
        let (stop, stopped) = UnixStream::pair()?;
        let mut watcher = Watcher::new()?;
        watcher.add_file(
            &directory,
            EventFilter::EVFILT_VNODE,
            FilterFlag::NOTE_WRITE,
        )?;
        watcher.add_fd(
            stopped.as_raw_fd(),
            EventFilter::EVFILT_READ,
            FilterFlag::empty(),
        )?;
        watcher.watch()?;

        let changed = Arc::new(AtomicBool::new(false));
        let thread_changed = Arc::clone(&changed);
        let thread = thread::Builder::new()
            .name("fret-atomic-save".into())
            .spawn(move || {
                while let Some(event) = watcher.poll_forever(None) {
                    match event {
                        kqueue::Event {
                            ident: Ident::Fd(fd),
                            data: EventData::Vnode(_),
                        } if fd == directory.as_raw_fd() => {
                            thread_changed.store(true, Ordering::Release);
                            wake();
                        }
                        _ if event.ident == Ident::Fd(stopped.as_raw_fd()) => break,
                        kqueue::Event {
                            data: EventData::Error(error),
                            ..
                        } if error.kind() == io::ErrorKind::Interrupted => continue,
                        kqueue::Event {
                            data: EventData::Error(_),
                            ..
                        } => break,
                        _ => {}
                    }
                }
            })?;
        Ok(Self {
            changed,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// Clear and return the change flag, including writes coalesced since the last call.
    pub fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
}

impl Drop for AtomicSaveWatch {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            reap(thread);
        }
    }
}

fn reap(worker: JoinHandle<()>) {
    // A wake callback can drop its own watch. Never wait for ourselves.
    if worker.thread().id() == thread::current().id() {
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    // A stalled callback should not strand a second thread in join.
    while !worker.is_finished() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        thread::park_timeout(remaining.min(Duration::from_millis(1)));
    }
    // Thread-local destructors may still block after is_finished().
    let (done, completion) = std::sync::mpsc::channel();
    if thread::Builder::new()
        .name("fret-reaper".into())
        .spawn(move || {
            let _ = worker.join();
            let _ = done.send(());
        })
        .is_ok()
    {
        let _ = completion.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}

#[test]
fn drop_closes_the_stop_pipe_and_bounds_a_stalled_worker() {
    use std::io::Read;
    use std::sync::mpsc;

    let (stop, mut stopped) = UnixStream::pair().unwrap();
    let (resume, blocked) = mpsc::channel();
    let (done, completion) = mpsc::channel();
    let worker = thread::spawn(move || {
        assert_eq!(stopped.read(&mut [0]).unwrap(), 0);
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        done.send(()).unwrap();
    });
    let watch = AtomicSaveWatch {
        changed: Arc::default(),
        stop: Some(stop),
        thread: Some(worker),
    };
    let start = Instant::now();
    drop(watch);
    let elapsed = start.elapsed();
    resume.send(()).unwrap();
    completion.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(elapsed >= Duration::from_millis(500));
    assert!(elapsed < Duration::from_secs(2));
}
