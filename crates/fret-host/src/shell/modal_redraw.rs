//! Win32's move/size loop dispatches WM_PAINT and proxy wakeups, but skips winit's about_to_wait.
//! AppKit schedules its run-loop timer in common modes, including tracking.

use fret_platform_windows::modal_redraw::{
    arm_thread_timer, cancel_thread_timer, in_move_size_loop,
};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Condvar, Mutex, Weak},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use winit::{
    event_loop::EventLoopProxy,
    window::{Window, WindowId},
};

const GRACE: Duration = Duration::from_millis(2);

/// One lazy redraw waiter shared by the windows of a native event loop.
///
/// The background waiter stores only copyable [`WindowId`] keys and wakes the UI thread
/// through [`EventLoopProxy::wake_up`]. [`Window`] handles are kept strictly on the UI
/// thread so an `Arc<dyn Window>` can never be upgraded or dropped (`DestroyWindow`) off
/// the owning Win32 thread.
#[derive(Debug, Default)]
pub struct ModalRedraw {
    worker: Option<Worker>,
    wake: Option<EventLoopProxy>,
    windows: HashMap<WindowId, Weak<dyn Window>>,
    // Win32 thread timers and window handles must only be touched on the event-loop thread.
    event_thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl ModalRedraw {
    /// Attach the UI thread's [`EventLoopProxy`] used by the waiter to wake the loop.
    pub fn set_wake(&mut self, wake: EventLoopProxy) {
        self.wake = Some(wake.clone());
        let should_wake = if let Some(worker) = &self.worker {
            let mut state = crate::worker::lock_recover(&worker.shared.0);
            state.wake = Some(wake.clone());
            !state.due.is_empty()
        } else {
            false
        };
        if should_wake {
            wake.wake_up();
        }
    }

    pub(in crate::session) fn sync_wake(&mut self, proxy: Option<&super::HostEventProxy>) {
        if self.wake.is_none()
            && let Some(proxy) = proxy
        {
            self.set_wake(proxy.wake.clone());
        }
    }

    /// Replace this window's deferred frame deadline, or cancel it with None.
    pub fn schedule(&mut self, window: &Arc<dyn Window>, deadline: Option<Instant>) {
        let id = window.id();
        if deadline.is_none() {
            self.windows.remove(&id);
            let Some(worker) = &self.worker else {
                return;
            };
            let (lock, changed) = &*worker.shared;
            let mut state = crate::worker::lock_recover(lock);
            state.schedule(id, None);
            if state.update_timer(
                |at| arm_timer(at, &worker.on_timer),
                |timer_id| {
                    cancel_thread_timer(timer_id);
                },
            ) {
                changed.notify_one();
            }
            return;
        }
        self.windows.insert(id, Arc::downgrade(window));
        let wake = self.wake.clone();
        let worker = self.worker.get_or_insert_with(|| Worker::start(wake));
        let (lock, changed) = &*worker.shared;
        let mut state = crate::worker::lock_recover(lock);
        if state.wake.is_none() {
            state.wake = self.wake.clone();
        }
        state.schedule(id, deadline);
        if state.update_timer(
            |at| arm_timer(at, &worker.on_timer),
            |timer_id| {
                cancel_thread_timer(timer_id);
            },
        ) {
            changed.notify_one();
        }
    }

    /// Request redraws on the UI thread for every window whose modal deadline has elapsed.
    pub fn dispatch_due(&mut self) {
        let Some(worker) = &self.worker else {
            return;
        };
        let due = {
            let mut state = crate::worker::lock_recover(&worker.shared.0);
            if state.due.is_empty() {
                return;
            }
            std::mem::take(&mut state.due)
        };
        for id in due {
            let live = self.windows.get(&id).and_then(Weak::upgrade);
            if let Some(window) = live {
                window.request_redraw();
            } else {
                self.windows.remove(&id);
            }
        }
    }
}

// Reuse slots across frames. Only copyable keys cross to the background waiter thread.
#[derive(Debug)]
struct Schedule<K> {
    pending: Vec<(Instant, K)>,
    due: Vec<K>,
    wake: Option<EventLoopProxy>,
    timer: Option<(usize, Instant)>,
    sleeping_until: Option<Instant>,
    stopped: bool,
}

impl<K> Default for Schedule<K> {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            due: Vec::new(),
            wake: None,
            timer: None,
            sleeping_until: None,
            stopped: false,
        }
    }
}

impl<K: Copy + Eq> Schedule<K> {
    fn next(&self) -> Option<Instant> {
        self.pending.iter().map(|p| p.0).min()
    }

    fn schedule(&mut self, target: K, deadline: Option<Instant>) {
        let slot = self.pending.iter().position(|p| p.1 == target);
        let Some(at) = deadline.and_then(|at| at.checked_add(GRACE)) else {
            if let Some(i) = slot {
                self.pending.swap_remove(i);
            }
            self.due.retain(|&id| id != target);
            return;
        };
        if let Some(i) = slot {
            self.pending[i].0 = at;
        } else {
            self.pending.push((at, target));
        }
    }

    // Return true only when the waiter must wake to service an earlier deadline.
    fn update_timer(
        &mut self,
        arm: impl FnOnce(Instant) -> Option<usize>,
        cancel: impl FnOnce(usize),
    ) -> bool {
        let next = self.next();
        if self.timer.is_some_and(|(_, at)| Some(at) == next) {
            return false;
        }
        if let Some((id, _)) = self.timer.take() {
            cancel(id);
        }
        let Some(at) = next else { return false };
        self.timer = arm(at).map(|id| (id, at));
        self.timer.is_none() && self.sleeping_until.is_none_or(|old| at < old)
    }

    fn take_due(&mut self, now: Instant) -> Option<K> {
        if self.timer.is_some() {
            return None;
        }
        let i = self.pending.iter().position(|p| p.0 <= now)?;
        Some(self.pending.swap_remove(i).1)
    }

    fn collect_due(&mut self, now: Instant) -> bool {
        let mut collected = false;
        while let Some(target) = self.take_due(now) {
            if !self.due.contains(&target) {
                self.due.push(target);
            }
            collected = true;
        }
        collected
    }
}

type Shared = (Mutex<Schedule<WindowId>>, Condvar);

fn on_timer_fired(shared: &Weak<Shared>, id: usize) {
    if let Some(shared) = shared.upgrade() {
        let mut state = crate::worker::lock_recover(&shared.0);
        if state.timer.is_some_and(|(active, _)| active == id) {
            state.timer = None;
            shared.1.notify_one();
        }
    }
}

fn arm_timer(at: Instant, on_timer: &Rc<dyn Fn(usize)>) -> Option<usize> {
    // During tracking use the waiter to avoid WM_TIMER's 10 ms minimum.
    if in_move_size_loop() {
        return None;
    }
    let ms = at
        .saturating_duration_since(Instant::now())
        .as_nanos()
        .div_ceil(1_000_000);
    arm_thread_timer(ms.try_into().ok()?, Rc::clone(on_timer))
}

struct Worker {
    shared: Arc<Shared>,
    on_timer: Rc<dyn Fn(usize)>,
    thread: JoinHandle<()>,
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker")
            .field("shared", &self.shared)
            .field("thread", &self.thread)
            .finish_non_exhaustive()
    }
}

impl Worker {
    fn start(wake: Option<EventLoopProxy>) -> Self {
        let shared = Arc::new((
            Mutex::new(Schedule::<WindowId> {
                wake,
                ..Default::default()
            }),
            Condvar::new(),
        ));
        let weak = Arc::downgrade(&shared);
        let on_timer: Rc<dyn Fn(usize)> = Rc::new(move |id| on_timer_fired(&weak, id));
        let waiter = shared.clone();
        let thread = thread::spawn(move || {
            let (lock, changed) = &*waiter;
            let mut state = crate::worker::lock_recover(lock);
            while !state.stopped {
                let now = Instant::now();
                if state.collect_due(now) {
                    let wake = state.wake.clone();
                    if let Some(wake) = wake {
                        drop(state);
                        // Non-blocking PostMessageW to winit's hidden event-loop window.
                        // Never touches any Window handle or Win32 window state off the UI thread.
                        wake.wake_up();
                        state = crate::worker::lock_recover(lock);
                        continue;
                    }
                }
                state.sleeping_until = if state.timer.is_none() {
                    state.next()
                } else {
                    None
                };
                state = match state.sleeping_until {
                    Some(at) => {
                        changed
                            .wait_timeout(state, at.saturating_duration_since(now))
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .0
                    }
                    None => changed
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                };
            }
        });
        Self {
            shared,
            on_timer,
            thread,
        }
    }
}

impl Drop for ModalRedraw {
    fn drop(&mut self) {
        self.windows.clear();
        if let Some(worker) = self.worker.take() {
            let (lock, changed) = &*worker.shared;
            let timer = {
                let mut state = crate::worker::lock_recover(lock);
                state.pending.clear();
                state.due.clear();
                state.wake = None;
                state.stopped = true;
                state.timer.take()
            };
            if let Some((id, _)) = timer {
                cancel_thread_timer(id);
            }
            changed.notify_one();
            crate::worker::join_worker(worker.thread);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use winit::event_loop::EventLoopProxyProvider;

    use super::*;

    #[derive(Debug, Default)]
    struct CountingWake(AtomicUsize);

    impl EventLoopProxyProvider for CountingWake {
        fn wake_up(&self) {
            self.0.fetch_add(1, Relaxed);
        }
    }

    #[test]
    fn dropping_redraw_cancels_the_pending_thread_timer() {
        let mut redraw = ModalRedraw::default();
        assert!(redraw.worker.is_none());
        let worker = redraw.worker.insert(Worker::start(None));
        let due = Instant::now() + Duration::from_secs(60);
        let pending = arm_timer(due, &worker.on_timer).unwrap();
        worker.shared.0.lock().unwrap().timer = Some((pending, due));
        drop(redraw);
        assert!(!cancel_thread_timer(pending));
    }

    #[test]
    fn firing_timer_callback_clears_matching_schedule_timer_only() {
        let worker = Worker::start(None);
        let due = Instant::now() + Duration::from_secs(60);
        worker.shared.0.lock().unwrap().timer = Some((42, due));
        // Stale timer IDs leave the active schedule timer intact.
        (worker.on_timer)(7);
        assert_eq!(worker.shared.0.lock().unwrap().timer, Some((42, due)));
        // Matching timer ID clears Schedule.timer so the waiter can service due windows.
        (worker.on_timer)(42);
        assert_eq!(worker.shared.0.lock().unwrap().timer, None);
        drop(ModalRedraw {
            worker: Some(worker),
            wake: None,
            windows: HashMap::new(),
            event_thread: std::marker::PhantomData,
        });
    }

    #[test]
    fn normal_frames_cancel_before_grace_and_park_without_posts() {
        let window = 0u64;
        let mut schedule = Schedule::default();
        let start = Instant::now();
        for frame in 1..=120 {
            let due = start + Duration::from_millis(frame * 16);
            schedule.schedule(window, Some(due));
            assert!(!schedule.update_timer(
                |at| {
                    assert_eq!(at, due + GRACE);
                    Some(1)
                },
                |_| unreachable!()
            ));
            assert!(schedule.take_due(due).is_none());
            schedule.schedule(window, None);
            assert!(!schedule.update_timer(|_| unreachable!(), |id| assert_eq!(id, 1)));
            assert!(schedule.take_due(due + GRACE).is_none());
            assert_eq!(schedule.next(), None);
        }
    }

    #[test]
    fn stalled_loop_posts_once_per_deadline_and_honors_replacement() {
        let (a, b) = (1u64, 2u64);
        let mut schedule = Schedule::default();
        let due = Instant::now();
        let later = due + Duration::from_millis(16);
        schedule.schedule(a, Some(due));
        schedule.schedule(a, Some(later));
        schedule.schedule(b, Some(due));
        assert!(schedule.update_timer(|_| None, |_| unreachable!()));
        assert!(
            schedule
                .take_due(due + GRACE - Duration::from_nanos(1))
                .is_none()
        );
        assert_eq!(schedule.take_due(due + GRACE), Some(2));
        assert_eq!(schedule.next(), Some(later + GRACE));
        assert_eq!(schedule.take_due(later + GRACE), Some(1));
        assert!(schedule.take_due(later + GRACE).is_none());
        assert_eq!(schedule.next(), None);
    }

    #[test]
    fn worker_wakes_event_loop_proxy_and_cancels_queued_due_entries() {
        let wakeups = Arc::new(CountingWake::default());
        let proxy = EventLoopProxy::new(wakeups.clone());
        let mut redraw = ModalRedraw::default();
        redraw.set_wake(proxy);
        let worker = redraw.worker.insert(Worker::start(redraw.wake.clone()));
        let id = WindowId::from_raw(7);
        {
            let mut state = crate::worker::lock_recover(&worker.shared.0);
            state.schedule(id, Some(Instant::now()));
            worker.shared.1.notify_one();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while wakeups.0.load(Relaxed) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(wakeups.0.load(Relaxed) >= 1);
        {
            let mut state = crate::worker::lock_recover(&worker.shared.0);
            assert_eq!(state.due, vec![id]);
            // Cancelling clears already-collected due entries too.
            state.schedule(id, None);
            assert!(state.due.is_empty());
        }
        drop(redraw);
    }
}
