use std::{fmt, num::NonZeroIsize};

use windows::Win32::Foundation::HWND;

use super::{PhysicalRect, Stamp, Win32ImeEvent, imm32::Imm32};

/// The IMM32 connection for one HWND, owned by its creating UI thread.
/// Drop it before releasing the window.
pub struct WindowsIme(Imm32);

impl fmt::Debug for WindowsIme {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("WindowsIme").finish_non_exhaustive()
    }
}

impl WindowsIme {
    /// Connects a live window on the calling UI thread at most once.
    pub fn new(hwnd: NonZeroIsize) -> Option<Self> {
        Imm32::new(HWND(hwnd.get() as *mut _)).map(Self)
    }

    /// Enables a public editor, with a candidate position when layout is ready.
    pub fn enable(&mut self, area: Option<PhysicalRect>) -> bool {
        self.0.enable(area)
    }

    /// Complete the focused composition and drain results before disabling the connection.
    pub fn complete_imm32(&mut self) {
        self.0.finish_composition(true);
    }

    /// Cancel any remaining composition and remove the native focus association.
    pub fn disable(&mut self) -> bool {
        self.0.disable()
    }

    /// Updates the caret or composition geometry in client pixels.
    pub fn set_cursor_area(&mut self, area: Option<PhysicalRect>) -> bool {
        self.0.set_cursor_area(area)
    }

    /// Tag subsequent callbacks with the current host publication identity.
    pub fn set_stamp(&mut self, stamp: Stamp) {
        self.0.set_stamp(stamp);
    }

    /// Take the oldest buffered event with the stamp captured at callback entry.
    pub fn pop_stamped(&mut self) -> Option<(Stamp, Win32ImeEvent)> {
        self.0.pop_stamped()
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::w;

    use super::*;

    struct TestWindow(HWND);

    impl TestWindow {
        fn new() -> Self {
            // SAFETY: STATIC is a registered system class and the string arguments are static.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    w!("Fret IME conformance"),
                    WS_OVERLAPPEDWINDOW,
                    80,
                    160,
                    300,
                    200,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("create the test HWND");
            Self(hwnd)
        }

        fn handle(&self) -> NonZeroIsize {
            NonZeroIsize::new(self.0.0 as isize).unwrap()
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            // SAFETY: This HWND was created on the current test thread.
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    #[test]
    fn duplicate_adapter_cannot_associate_or_unregister_a_live_hwnd() {
        let window = TestWindow::new();
        let mut first = WindowsIme::new(window.handle()).unwrap();
        assert!(WindowsIme::new(window.handle()).is_none());
        assert!(first.enable(None));
        assert!(WindowsIme::new(window.handle()).is_none());
        assert!(first.disable());
        drop(first);
        assert!(WindowsIme::new(window.handle()).is_some());
    }

    #[test]
    fn imm32_activates_on_the_window_thread() {
        let window = TestWindow::new();
        let mut ime = WindowsIme::new(window.handle()).unwrap();
        assert!(ime.enable(None));
        assert!(ime.disable());
    }
}
