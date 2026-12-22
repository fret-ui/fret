//! Win32's move/size loop dispatches WM_PAINT but skips winit's about_to_wait.
//! AppKit schedules its run-loop timer in common modes, including tracking.

use std::{
    cell::RefCell,
    sync::{Arc, Condvar, Mutex, Weak},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use winit::window::Window;
use winsafe::{HWND, co, prelude::Handle};

const GRACE: Duration = Duration::from_millis(2);

/// One lazy redraw waiter shared by the windows of a native event loop.
#[derive(Debug, Default)]
pub struct ModalRedraw {
    worker: Option<Worker>,
    // Win32 thread timers must be cancelled on the event-loop thread.
    event_thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl ModalRedraw {
    /// Replace this window's deferred frame deadline, or cancel it with None.
    pub fn schedule(&mut self, window: &Arc<dyn Window>, deadline: Option<Instant>) {
        if deadline.is_none() && self.worker.is_none() {
            return;
        }
        let worker = self.worker.get_or_insert_with(Worker::start);
        let (lock, changed) = &*worker.shared;
        let mut state = crate::worker::lock_recover(lock);
        state.schedule(window, deadline);
        if state.update_timer(
            |at| arm_timer(at, &worker.shared),
            |id| {
                cancel_timer(id);
            },
        ) {
            changed.notify_one();
        }
    }
}

// Reuse slots across frames. Weak references cannot keep retired windows alive.
#[derive(Debug, Default)]
struct Schedule<T: ?Sized> {
    pending: Vec<(Instant, Weak<T>)>,
    timer: Option<(usize, Instant)>,
    sleeping_until: Option<Instant>,
    stopped: bool,
}

impl<T: ?Sized> Schedule<T> {
    fn next(&self) -> Option<Instant> {
        self.pending.iter().map(|p| p.0).min()
    }

    fn schedule(&mut self, target: &Arc<T>, deadline: Option<Instant>) {
        let weak = Arc::downgrade(target);
        let slot = self.pending.iter().position(|p| p.1.ptr_eq(&weak));
        let Some(at) = deadline.and_then(|at| at.checked_add(GRACE)) else {
            if let Some(i) = slot {
                self.pending.swap_remove(i);
            }
            return;
        };
        if let Some(i) = slot {
            self.pending[i].0 = at;
        } else {
            self.pending.push((at, weak));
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

    fn take_due(&mut self, now: Instant) -> Option<Weak<T>> {
        if self.timer.is_some() {
            return None;
        }
        let i = self.pending.iter().position(|p| p.0 <= now)?;
        Some(self.pending.swap_remove(i).1)
    }
}

type Shared = (Mutex<Schedule<dyn Window>>, Condvar);

// Win32 assigns a unique thread timer ID. Never put Rust pointers in timer IDs.
thread_local! {
    static TIMERS: RefCell<Vec<(usize, Weak<Shared>)>> = const { RefCell::new(Vec::new()) };
}

fn arm_timer(at: Instant, shared: &Arc<Shared>) -> Option<usize> {
    // A normal frame cancels the timer before dispatch, leaving the worker
    // asleep. During tracking use the waiter to avoid WM_TIMER's 10 ms minimum.
    if winsafe::GetGUIThreadInfo(winsafe::GetCurrentThreadId())
        .is_ok_and(|info| info.flags & co::GUI::INMOVESIZE != co::GUI::default())
    {
        return None;
    }
    let ms = at
        .saturating_duration_since(Instant::now())
        .as_nanos()
        .div_ceil(1_000_000);
    let id = HWND::NULL
        .SetTimer(0, ms.try_into().ok()?, Some(timer_elapsed))
        .ok()?;
    TIMERS.with_borrow_mut(|timers| timers.push((id, Arc::downgrade(shared))));
    Some(id)
}

fn cancel_timer(id: usize) -> Option<Weak<Shared>> {
    TIMERS.with_borrow_mut(|timers| {
        let index = timers.iter().position(|entry| entry.0 == id)?;
        let _ = HWND::NULL.KillTimer(id);
        Some(timers.swap_remove(index).1)
    })
}

extern "system" fn timer_elapsed(_: HWND, _: co::WM, id: usize, _: u32) {
    if let Some(shared) = cancel_timer(id).and_then(|weak| weak.upgrade())
        && let Ok(mut state) = shared.0.lock()
        && state.timer.is_some_and(|timer| timer.0 == id)
    {
        state.timer = None;
        shared.1.notify_one();
    }
}

#[derive(Debug)]
struct Worker {
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
}

impl Worker {
    fn start() -> Self {
        let shared = Arc::new((
            Mutex::new(Schedule::<dyn Window> {
                pending: Vec::new(),
                timer: None,
                sleeping_until: None,
                stopped: false,
            }),
            Condvar::new(),
        ));
        let waiter = shared.clone();
        let thread = thread::spawn(move || {
            let (lock, changed) = &*waiter;
            let mut state = crate::worker::lock_recover(lock);
            while !state.stopped {
                let now = Instant::now();
                if let Some(target) = state.take_due(now) {
                    drop(state);
                    if let Some(window) = target.upgrade() {
                        window.request_redraw();
                    }
                    state = crate::worker::lock_recover(lock);
                    continue;
                }
                state.sleeping_until = if state.timer.is_none() {
                    state.next()
                } else {
                    None
                };
                state = match state.sleeping_until {
                    Some(at) => {
                        changed
                            .wait_timeout(state, at - now)
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .0
                    }
                    None => changed
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                };
            }
        });
        Self { shared, thread }
    }
}

impl Drop for ModalRedraw {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let (lock, changed) = &*worker.shared;
            let mut state = crate::worker::lock_recover(lock);
            if let Some((id, _)) = state.timer.take() {
                cancel_timer(id);
            }
            state.stopped = true;
            drop(state);
            changed.notify_one();
            crate::worker::join_worker(worker.thread);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_timer_cancellation_and_late_dispatch_are_one_shot() {
        let mut redraw = ModalRedraw::default();
        assert!(redraw.worker.is_none());
        let worker = redraw.worker.insert(Worker::start());
        let due = Instant::now() + Duration::from_secs(60);
        let id = arm_timer(due, &worker.shared).unwrap();
        worker.shared.0.lock().unwrap().timer = Some((id, due));
        timer_elapsed(HWND::NULL, co::WM::TIMER, id, 0);
        assert!(worker.shared.0.lock().unwrap().timer.is_none());
        assert!(cancel_timer(id).is_none());
        let pending = arm_timer(due, &worker.shared).unwrap();
        worker.shared.0.lock().unwrap().timer = Some((pending, due));
        drop(redraw);
        assert!(cancel_timer(pending).is_none());
        timer_elapsed(HWND::NULL, co::WM::TIMER, pending, 0);
    }

    #[test]
    fn normal_frames_cancel_before_grace_and_park_without_posts() {
        let window = Arc::new(0);
        let mut schedule = Schedule::default();
        let start = Instant::now();
        for frame in 1..=120 {
            let due = start + Duration::from_millis(frame * 16);
            schedule.schedule(&window, Some(due));
            assert!(!schedule.update_timer(
                |at| {
                    assert_eq!(at, due + GRACE);
                    Some(1)
                },
                |_| unreachable!()
            ));
            assert!(schedule.take_due(due).is_none());
            schedule.schedule(&window, None);
            assert!(!schedule.update_timer(|_| unreachable!(), |id| assert_eq!(id, 1)));
            assert!(schedule.take_due(due + GRACE).is_none());
            assert_eq!(schedule.next(), None);
        }
    }

    #[test]
    fn stalled_loop_posts_once_per_deadline_and_honors_replacement() {
        let (a, b) = (Arc::new(1), Arc::new(2));
        let mut schedule = Schedule::default();
        let due = Instant::now();
        let later = due + Duration::from_millis(16);
        schedule.schedule(&a, Some(due));
        schedule.schedule(&a, Some(later));
        schedule.schedule(&b, Some(due));
        assert!(schedule.update_timer(|_| None, |_| unreachable!()));
        assert!(
            schedule
                .take_due(due + GRACE - Duration::from_nanos(1))
                .is_none()
        );
        assert_eq!(
            *schedule.take_due(due + GRACE).unwrap().upgrade().unwrap(),
            2
        );
        assert_eq!(schedule.next(), Some(later + GRACE));
        assert_eq!(
            *schedule.take_due(later + GRACE).unwrap().upgrade().unwrap(),
            1
        );
        assert!(schedule.take_due(later + GRACE).is_none());
        assert_eq!(schedule.next(), None);
    }
}
