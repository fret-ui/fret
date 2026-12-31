//! One-shot timers owned by the calling Win32 message loop.
use std::{cell::RefCell, rc::Rc};
use winsafe::{HWND, co, prelude::Handle};

type Callback = Rc<dyn Fn(usize)>;
thread_local! {
    static TIMERS: RefCell<Vec<(usize, Callback)>> = const { RefCell::new(Vec::new()) };
}

/// Whether the calling UI thread is tracking a move or resize.
pub fn in_move_size_loop() -> bool {
    winsafe::GetGUIThreadInfo(winsafe::GetCurrentThreadId())
        .is_ok_and(|info| info.flags & co::GUI::INMOVESIZE != co::GUI::default())
}

/// Schedule one callback on this thread. Cancel its ID only on this thread.
/// Reusing a shared [`Rc`] callback avoids per-frame heap allocations on steady redraws.
/// Panics in a callback (or its panic payload destructor) are contained at the system boundary.
pub fn arm_thread_timer(delay_ms: u32, on_fire: Rc<dyn Fn(usize)>) -> Option<usize> {
    let id = HWND::NULL.SetTimer(0, delay_ms, Some(timer_elapsed)).ok()?;
    let stored = TIMERS
        .try_with(|timers| {
            timers.borrow_mut().push((id, on_fire));
        })
        .is_ok();
    if !stored {
        let _ = HWND::NULL.KillTimer(id);
        return None;
    }
    Some(id)
}

fn take_timer(id: usize) -> Option<Callback> {
    let callback = TIMERS
        .try_with(|timers| {
            let mut timers = timers.borrow_mut();
            let index = timers.iter().position(|entry| entry.0 == id)?;
            Some(timers.swap_remove(index).1)
        })
        .ok()
        .flatten()?;
    let _ = HWND::NULL.KillTimer(id);
    Some(callback)
}

/// Revoke a pending timer, returning false for cancelled or already fired IDs.
pub fn cancel_thread_timer(id: usize) -> bool {
    take_timer(id).is_some()
}

fn drop_panic_payload(payload: Box<dyn std::any::Any + Send>) {
    // Guard against custom panic payloads whose Drop impl panics again at the extern "system" boundary.
    if let Err(secondary) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        drop(payload);
    })) {
        std::mem::forget(secondary);
    }
}

extern "system" fn timer_elapsed(_: HWND, _: co::WM, id: usize, _: u32) {
    // Pop first. Both invocation and destruction may cancel another timer.
    if let Some(callback) = take_timer(id)
        && let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            callback(id);
            drop(callback);
        }))
    {
        drop_panic_payload(payload);
    }
}

#[test]
fn native_timer_cancellation_and_late_dispatch_are_one_shot() {
    use std::cell::Cell;
    let late = Rc::new(Cell::new(false));
    let late_flag = late.clone();
    let cancelled = arm_thread_timer(60_000, Rc::new(move |_| late_flag.set(true))).unwrap();
    let fired = Rc::new(Cell::new(false));
    let flag = fired.clone();
    let id = arm_thread_timer(
        60_000,
        Rc::new(move |_| flag.set(cancel_thread_timer(cancelled))),
    )
    .unwrap();
    timer_elapsed(HWND::NULL, co::WM::TIMER, id, 0);
    assert!(fired.get());
    timer_elapsed(HWND::NULL, co::WM::TIMER, id, 0);
    timer_elapsed(HWND::NULL, co::WM::TIMER, cancelled, 0);
    assert!(!late.get());
    assert!(!cancel_thread_timer(id));
    assert!(!cancel_thread_timer(cancelled));
}

#[test]
fn native_timer_contains_secondary_drop_panic_at_system_boundary() {
    struct PanicOnDrop;
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("secondary panic while dropping panic payload");
        }
    }
    let id = arm_thread_timer(60_000, Rc::new(|_| std::panic::panic_any(PanicOnDrop))).unwrap();
    timer_elapsed(HWND::NULL, co::WM::TIMER, id, 0);
    assert!(!cancel_thread_timer(id));
}
