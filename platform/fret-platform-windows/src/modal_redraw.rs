//! One-shot timers owned by the calling Win32 message loop.
use std::cell::RefCell;
use winsafe::{HWND, co, prelude::Handle};

type Callback = Box<dyn FnOnce()>;
thread_local! {
    static TIMERS: RefCell<Vec<(usize, Callback)>> = const { RefCell::new(Vec::new()) };
}

/// Whether the calling UI thread is tracking a move or resize.
pub fn in_move_size_loop() -> bool {
    winsafe::GetGUIThreadInfo(winsafe::GetCurrentThreadId())
        .is_ok_and(|info| info.flags & co::GUI::INMOVESIZE != co::GUI::default())
}

/// Schedule one callback on this thread. Cancel its ID only on this thread.
/// Panics in a callback are contained at the system callback boundary.
pub fn arm_thread_timer(delay_ms: u32, on_fire: Box<dyn FnOnce()>) -> Option<usize> {
    let id = HWND::NULL.SetTimer(0, delay_ms, Some(timer_elapsed)).ok()?;
    TIMERS.with_borrow_mut(|timers| timers.push((id, on_fire)));
    Some(id)
}

fn take_timer(id: usize) -> Option<Callback> {
    let callback = TIMERS.with_borrow_mut(|timers| {
        let index = timers.iter().position(|entry| entry.0 == id)?;
        Some(timers.swap_remove(index).1)
    })?;
    let _ = HWND::NULL.KillTimer(id);
    Some(callback)
}

/// Revoke a pending timer, returning false for cancelled or already fired IDs.
pub fn cancel_thread_timer(id: usize) -> bool {
    take_timer(id).is_some()
}

extern "system" fn timer_elapsed(_: HWND, _: co::WM, id: usize, _: u32) {
    // Pop first. Both invocation and destruction may cancel another timer.
    if let Some(callback) = take_timer(id) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(callback));
    }
}

#[test]
fn native_timer_cancellation_and_late_dispatch_are_one_shot() {
    use std::{cell::Cell, rc::Rc};
    let late = Rc::new(Cell::new(false));
    let late_flag = late.clone();
    let cancelled = arm_thread_timer(60_000, Box::new(move || late_flag.set(true))).unwrap();
    let fired = Rc::new(Cell::new(false));
    let flag = fired.clone();
    let id = arm_thread_timer(
        60_000,
        Box::new(move || flag.set(cancel_thread_timer(cancelled))),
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
