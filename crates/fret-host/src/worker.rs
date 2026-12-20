//! Native worker shutdown and shared state recovery.

use std::time::{Duration, Instant};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);

#[cfg(any(target_os = "linux", test))]
pub(crate) fn lock_recover<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn join_worker(worker: std::thread::JoinHandle<()>) {
    // A wake callback can drop its own provider.
    if worker.thread().id() == std::thread::current().id() {
        return;
    }
    let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
    // Detach a stalled backend without leaving a second thread waiting on it.
    while !worker.is_finished() {
        if Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    reap(deadline, move || {
        let _ = worker.join();
    });
}

#[cfg(feature = "external-driver")]
pub(crate) fn reap_child(mut child: std::process::Child) {
    let _ = child.kill();
    if !matches!(child.try_wait(), Ok(Some(_))) {
        reap(Instant::now() + SHUTDOWN_TIMEOUT, move || {
            let _ = child.wait();
        });
    }
}

// Even is_finished() can precede blocking thread-local destructors. Keep
// the OS wait off the dropping thread and use only the remaining budget.
fn reap(deadline: Instant, finish: impl FnOnce() + Send + 'static) {
    let (done, completion) = std::sync::mpsc::channel();
    if std::thread::Builder::new()
        .name("fret-reaper".into())
        .spawn(move || {
            finish();
            let _ = done.send(());
        })
        .is_ok()
    {
        let _ = completion.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}

#[test]
fn joining_a_responsive_worker_finishes_thread_local_cleanup_before_returning() {
    use std::cell::OnceCell;
    use std::sync::mpsc;
    thread_local! {
        static LIFETIME: OnceCell<mpsc::Sender<()>> = const { OnceCell::new() };
    }
    let (sender, receiver) = mpsc::channel();
    let worker = std::thread::spawn(move || LIFETIME.with(|slot| slot.set(sender).unwrap()));
    let start = Instant::now();
    join_worker(worker);
    assert!(start.elapsed() < SHUTDOWN_TIMEOUT);
    assert_eq!(receiver.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}
