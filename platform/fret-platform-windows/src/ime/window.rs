use std::{fmt, num::NonZeroIsize};

use windows::Win32::{
    Foundation::HWND, System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::GetWindowThreadProcessId,
};

use super::{PhysicalRect, Win32ImeEvent, imm32::Imm32, tsf::Tsf};

enum Backend {
    Tsf(Tsf),
    Imm32(Imm32),
    Unavailable,
}

/// The Windows IME connection for one HWND, owned by its creating UI thread.
///
/// Keep this adapter with the window and drop it on the window thread before
/// releasing the window. Publish only the draft of the current public editor.
pub struct WindowsIme {
    hwnd: HWND,
    backend: Backend,
}

impl fmt::Debug for WindowsIme {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WindowsIme")
            .field("hwnd", &self.hwnd)
            .field("uses_tsf", &self.uses_tsf())
            .finish_non_exhaustive()
    }
}

impl WindowsIme {
    /// Connects a window on the calling UI thread, preferring TSF.
    pub fn new(hwnd: NonZeroIsize) -> Option<Self> {
        Self::connect(hwnd, |hwnd| Tsf::new(hwnd).ok())
    }

    fn connect(hwnd: NonZeroIsize, tsf: impl FnOnce(HWND) -> Option<Tsf>) -> Option<Self> {
        let hwnd = HWND(hwnd.get() as *mut _);
        if !on_window_thread(hwnd) {
            return None;
        }
        let backend = match tsf(hwnd) {
            Some(tsf) => Backend::Tsf(tsf),
            None => Backend::Imm32(Imm32::new(hwnd)?),
        };
        Some(Self { hwnd, backend })
    }

    /// Whether this HWND uses TSF, including between editor sessions.
    pub fn uses_tsf(&self) -> bool {
        matches!(self.backend, Backend::Tsf(_))
    }

    /// Enables a public editor, with a candidate position when layout is ready.
    pub fn enable(&mut self, area: Option<PhysicalRect>) -> bool {
        if !on_window_thread(self.hwnd) {
            return false;
        }
        if let Backend::Tsf(tsf) = &mut self.backend {
            if tsf.enable(area).is_ok() {
                return true;
            }
            self.backend = Backend::Unavailable;
        }
        if matches!(self.backend, Backend::Unavailable)
            && let Some(imm32) = Imm32::new(self.hwnd)
        {
            self.backend = Backend::Imm32(imm32);
        }
        matches!(&self.backend, Backend::Imm32(imm32) if imm32.enable(area))
    }

    /// Retires the editor and removes its native focus association.
    pub fn disable(&mut self) -> bool {
        match &mut self.backend {
            Backend::Tsf(tsf) => tsf.disable(),
            Backend::Imm32(imm32) => imm32.disable(),
            Backend::Unavailable => true,
        }
    }

    /// Updates the caret or composition geometry in client pixels.
    pub fn set_cursor_area(&mut self, area: Option<PhysicalRect>) -> bool {
        match &self.backend {
            Backend::Tsf(tsf) => {
                tsf.set_cursor_area(area);
                true
            }
            Backend::Imm32(imm32) => area.is_none_or(|area| imm32.set_cursor_area(area)),
            Backend::Unavailable => false,
        }
    }

    /// Stages or updates the public editor's committed draft and anchor/caret.
    pub fn set_surrounding(&mut self, draft: &str, selection_utf16: [usize; 2]) -> bool {
        matches!(&self.backend, Backend::Tsf(tsf) if tsf.set_surrounding(draft, selection_utf16))
    }

    /// Delivers a deferred TSF lock at a host boundary outside input and layout.
    pub fn flush_async_locks(&mut self) {
        if let Backend::Tsf(tsf) = &mut self.backend {
            tsf.flush_async_locks();
        }
    }

    /// Removes one buffered event. The host owns its delivery and editor lifetime.
    pub fn pop_event(&mut self) -> Option<Win32ImeEvent> {
        match &self.backend {
            Backend::Tsf(tsf) => tsf.pop_event(),
            Backend::Imm32(imm32) => imm32.pop_event(),
            Backend::Unavailable => None,
        }
    }
}

pub(super) fn on_window_thread(hwnd: HWND) -> bool {
    // SAFETY: Both functions query thread IDs without dereferencing Rust pointers.
    unsafe { GetWindowThreadProcessId(hwnd, None) == GetCurrentThreadId() }
}

#[cfg(test)]
pub(super) mod tests {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
    };
    use windows_core::w;

    use super::*;

    pub(in crate::ime) struct TestWindow(pub HWND);

    impl TestWindow {
        pub(in crate::ime) fn new() -> Self {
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
    fn ime_activation_failure_selects_native_imm32() {
        let window = TestWindow::new();
        let mut ime = WindowsIme::connect(window.handle(), |_| None).unwrap();
        assert!(!ime.uses_tsf());
        assert!(ime.enable(None));
        assert!(ime.disable());
    }
}
