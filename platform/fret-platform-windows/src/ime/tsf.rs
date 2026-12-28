//! UI-thread ownership of the TSF thread manager and one document per HWND.

mod text_store;

use std::{
    cell::{Cell, RefCell},
    marker::PhantomData,
    ptr,
    rc::{Rc, Weak},
};

use windows::Win32::{
    Foundation::{E_FAIL, HWND, LPARAM, LRESULT, RPC_E_CHANGED_MODE, WPARAM},
    System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        Threading::GetCurrentThreadId,
    },
    UI::{
        Input::KeyboardAndMouse::{GetFocus, VK_ESCAPE, VK_RETURN},
        TextServices::{
            CLSID_TF_ThreadMgr, ITfContext, ITfDocumentMgr, ITfKeystrokeMgr, ITfThreadMgr,
            TF_POPF_ALL,
        },
        WindowsAndMessaging::{
            CallNextHookEx, HHOOK, MSG, PM_REMOVE, SetWindowsHookExW, UnhookWindowsHookEx,
            WH_GETMESSAGE, WM_KEYDOWN, WM_KEYUP, WM_NULL, WM_SYSKEYDOWN, WM_SYSKEYUP,
        },
    },
};
use windows_core::{Error, IUnknown, Interface, Result};

use super::{PhysicalRect, Win32ImeEvent, window::on_window_thread};
use text_store::TextStoreBridge;

thread_local! {
    static HOST_BUSY: Cell<usize> = const { Cell::new(0) };
    static THREAD_TSF: RefCell<Weak<ThreadTsf>> = const { RefCell::new(Weak::new()) };
    static FILTERING_KEY: Cell<bool> = const { Cell::new(false) };
}

/// Keeps synchronous TSF document locks out of a host input or layout operation.
#[must_use]
#[derive(Debug)]
pub struct ImeHostBusy(PhantomData<Rc<()>>);

impl Drop for ImeHostBusy {
    fn drop(&mut self) {
        HOST_BUSY.with(|depth| depth.set(depth.get() - 1));
    }
}

/// Defer asynchronous TSF locks until the next safe host boundary on this thread.
pub fn defer_ime_locks() -> ImeHostBusy {
    HOST_BUSY.with(|depth| depth.set(depth.get() + 1));
    ImeHostBusy(PhantomData)
}

fn host_busy() -> bool {
    HOST_BUSY.with(|depth| depth.get() != 0)
}

pub(super) struct Tsf {
    hwnd: HWND,
    document: ITfDocumentMgr,
    context: Option<ITfContext>,
    bridge: Rc<TextStoreBridge>,
    associated: bool,
    thread: Rc<ThreadTsf>,
}

impl Tsf {
    #[cfg(feature = "test-support")]
    pub(super) fn with_test_store(&self, f: impl FnOnce(&mut crate::store::TextStore)) {
        self.bridge.with_test_store(f);
    }

    pub(super) fn new(hwnd: HWND) -> Result<Self> {
        let thread = ThreadTsf::acquire()?;
        // SAFETY: The manager is activated on the current thread, which owns hwnd.
        let document = unsafe { thread.active.manager.CreateDocumentMgr()? };
        thread.active.disassociate(hwnd)?;
        Ok(Self {
            hwnd,
            document,
            context: None,
            bridge: Rc::new(TextStoreBridge::new(hwnd)),
            associated: false,
            thread,
        })
    }

    pub(super) fn enable(&mut self, area: Option<PhysicalRect>) -> Result<()> {
        self.bridge.set_area(area);
        if self.context.is_some() {
            return Ok(());
        }
        self.bridge.enable();
        self.attach()
    }

    fn attach(&mut self) -> Result<()> {
        let store = self.bridge.com_object();
        let mut context = None;
        let mut cookie = 0;
        // SAFETY: The document and store belong to this apartment. The two out parameters are live.
        unsafe {
            self.document.CreateContext(
                self.thread.active.client,
                0,
                &store,
                &mut context,
                &mut cookie,
            )?
        };
        let context = context.ok_or_else(|| Error::from_hresult(E_FAIL))?;
        self.bridge.edit_cookie.set(Some(cookie));
        // SAFETY: This context was created by the same document manager on this thread.
        unsafe { self.document.Push(&context)? };
        self.context = Some(context);
        associate_focus(&self.thread.active.manager, self.hwnd, Some(&self.document))?;
        self.associated = true;
        // SAFETY: Querying the keyboard focus of the calling UI thread takes no pointers.
        if unsafe { GetFocus() } == self.hwnd {
            // SAFETY: The document has a context and belongs to the calling thread manager.
            unsafe { self.thread.active.manager.SetFocus(&self.document)? };
        }
        self.thread
            .windows
            .borrow_mut()
            .push((self.hwnd, Rc::downgrade(&self.bridge)));
        self.bridge.wake();
        Ok(())
    }

    pub(super) fn disable(&mut self) -> bool {
        self.bridge.disable();
        self.thread
            .windows
            .borrow_mut()
            .retain(|(_, bridge)| !bridge.ptr_eq(&Rc::downgrade(&self.bridge)));
        let detached = !self.associated
            || !on_window_thread(self.hwnd)
            || self.thread.active.disassociate(self.hwnd).is_ok();
        self.associated = !detached;
        let popped = if self.context.is_some() {
            // SAFETY: The document is owned by the calling TSF apartment and can be popped
            // after deactivating its store. Late callbacks see the inactive store.
            unsafe { self.document.Pop(TF_POPF_ALL) }.is_ok()
        } else {
            true
        };
        if popped {
            self.context = None;
            self.bridge.disconnect();
            self.bridge = Rc::new(TextStoreBridge::new(self.hwnd));
        }
        detached && popped
    }

    pub(super) fn set_grapheme_validator(&self, validate: fn(&str, [usize; 2]) -> bool) {
        self.bridge.set_grapheme_validator(validate);
    }

    pub(super) fn measure_layout(
        &self,
        measure: impl FnMut(super::store::LayoutQuery) -> Option<super::store::Measurement>,
    ) {
        self.bridge.measure_layout(measure);
    }

    pub(super) fn set_cursor_area(&self, area: Option<PhysicalRect>) {
        self.bridge.set_area(area);
    }

    pub(super) fn reconcile(
        &self,
        draft: &str,
        selection: [usize; 2],
        mark: Option<std::ops::Range<usize>>,
    ) -> crate::store::Reconciliation {
        self.bridge.reconcile(draft, selection, mark)
    }
    pub(super) fn set_surrounding(&self, draft: &str, selection: [usize; 2]) -> bool {
        self.bridge.publish(draft, selection)
    }

    pub(super) fn flush_async_locks(&self) {
        self.bridge.flush_async_locks();
    }

    pub(super) fn set_stamp(&self, stamp: crate::store::Stamp) {
        self.bridge.set_stamp(stamp);
    }
    pub(super) fn pop_stamped(&self) -> Option<(crate::store::Stamp, Win32ImeEvent)> {
        self.bridge.pop_stamped()
    }
    pub(super) fn pop_event(&self) -> Option<Win32ImeEvent> {
        self.bridge.pop_event()
    }
}

impl Drop for Tsf {
    fn drop(&mut self) {
        self.disable();
    }
}

struct Apartment(bool);

impl Apartment {
    fn enter() -> Result<Self> {
        // SAFETY: COM initialization and its matching drop run on the owning UI thread.
        let status = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if status == RPC_E_CHANGED_MODE {
            return Ok(Self(false));
        }
        status.ok().map(|()| Self(true))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: This guard represents one successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct ActivatedManager {
    manager: ITfThreadMgr,
    client: u32,
}

impl ActivatedManager {
    fn disassociate(&self, hwnd: HWND) -> Result<()> {
        associate_focus(&self.manager, hwnd, None)?;
        // SAFETY: Focus is queried on the calling HWND's UI thread.
        if unsafe { GetFocus() } == hwnd {
            // SAFETY: The calling thread owns the manager. A null document removes TSF focus.
            unsafe { self.manager.SetFocus(None::<&ITfDocumentMgr>)? };
        }
        Ok(())
    }
}

impl Drop for ActivatedManager {
    fn drop(&mut self) {
        // SAFETY: Activate succeeded once on this thread, and all our documents have been dropped.
        let _ = unsafe { self.manager.Deactivate() };
    }
}

fn associate_focus(
    manager: &ITfThreadMgr,
    hwnd: HWND,
    document: Option<&ITfDocumentMgr>,
) -> Result<()> {
    // The generated wrapper requires a non-null previous document. A successful
    // call is allowed to return null when the HWND had no previous association.
    let mut previous = ptr::null_mut();
    // SAFETY: The manager, HWND, and optional document belong to this thread. The ABI
    // writes an owned, nullable interface to previous on success.
    unsafe {
        (manager.vtable().AssociateFocus)(
            manager.as_raw(),
            hwnd,
            document.map_or(ptr::null_mut(), Interface::as_raw),
            &mut previous,
        )
        .ok()?;
        if !previous.is_null() {
            drop(ITfDocumentMgr::from_raw(previous));
        }
    }
    Ok(())
}

struct ThreadTsf {
    _hook: MessageHook,
    keys: ITfKeystrokeMgr,
    active: ActivatedManager,
    windows: RefCell<Vec<(HWND, Weak<TextStoreBridge>)>>,
    _apartment: Apartment,
}

impl ThreadTsf {
    fn acquire() -> Result<Rc<Self>> {
        if let Some(existing) = THREAD_TSF.with(|manager| manager.borrow().upgrade()) {
            return Ok(existing);
        }
        let apartment = Apartment::enter()?;
        // SAFETY: The thread has a COM apartment. TSF is an in-process COM server.
        let manager: ITfThreadMgr = unsafe {
            CoCreateInstance(&CLSID_TF_ThreadMgr, None::<&IUnknown>, CLSCTX_INPROC_SERVER)?
        };
        let keys = manager.cast()?;
        // SAFETY: TSF thread-manager activation takes place in its owning apartment.
        let client = unsafe { manager.Activate()? };
        let active = ActivatedManager { manager, client };
        let hook = MessageHook::install()?;
        let thread = Rc::new(Self {
            _hook: hook,
            keys,
            active,
            windows: RefCell::new(Vec::new()),
            _apartment: apartment,
        });
        THREAD_TSF.with(|slot| *slot.borrow_mut() = Rc::downgrade(&thread));
        Ok(thread)
    }

    fn route_key(&self, message: MSG) -> bool {
        let down = match message.message {
            WM_KEYDOWN | WM_SYSKEYDOWN => true,
            WM_KEYUP | WM_SYSKEYUP => false,
            _ => return false,
        };
        let Some(bridge) = self
            .windows
            .borrow()
            .iter()
            .find(|(hwnd, _)| *hwnd == message.hwnd)
            .and_then(|(_, bridge)| bridge.upgrade())
        else {
            return false;
        };
        let terminal = down && [VK_RETURN.0, VK_ESCAPE.0].contains(&(message.wParam.0 as u16));
        let first = bridge.event_count();
        // SAFETY: The hook and keystroke manager are on the owning UI thread. The
        // copied key parameters are from a removed Win32 keyboard message.
        unsafe {
            if GetFocus() != message.hwnd {
                return false;
            }
            let test = if down {
                self.keys.TestKeyDown(message.wParam, message.lParam)
            } else {
                self.keys.TestKeyUp(message.wParam, message.lParam)
            };
            if !test.is_ok_and(|eaten| eaten.as_bool()) {
                return false;
            }
            let handled = if down {
                self.keys.KeyDown(message.wParam, message.lParam)
            } else {
                self.keys.KeyUp(message.wParam, message.lParam)
            };
            let eaten = handled.is_ok_and(|eaten| eaten.as_bool());
            if eaten && terminal {
                bridge.mark_consumed_key(first);
            }
            eaten
        }
    }
}

struct MessageHook(HHOOK);

impl MessageHook {
    fn install() -> Result<Self> {
        // SAFETY: This module supplies a WH_GETMESSAGE callback for the current thread only.
        unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(filter_key), None, GetCurrentThreadId()) }
            .map(Self)
    }
}

impl Drop for MessageHook {
    fn drop(&mut self) {
        // SAFETY: This is the thread-local handle returned by SetWindowsHookExW.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

unsafe extern "system" fn filter_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: Forward the original Win32 hook arguments, including negative hook codes.
    let next = unsafe { CallNextHookEx(None, code, wparam, lparam) };
    if code == 0 && wparam.0 == PM_REMOVE.0 as usize && lparam.0 != 0 {
        let message = lparam.0 as *mut MSG;
        // SAFETY: WH_GETMESSAGE provides a live MSG for this callback. Copy it so
        // a reentrant COM call runs without a reference into the message pump.
        let current = unsafe { *message };
        let handled = FILTERING_KEY
            .try_with(|filtering| {
                if filtering.replace(true) {
                    return false;
                }
                let manager = THREAD_TSF
                    .try_with(|slot| slot.borrow().upgrade())
                    .ok()
                    .flatten();
                let handled = manager.is_some_and(|manager| manager.route_key(current));
                filtering.set(false);
                handled
            })
            .unwrap_or(false);
        if handled {
            // SAFETY: WH_GETMESSAGE permits rewriting the removed message before
            // the caller translates it into a WM_CHAR or dispatches it to winit.
            unsafe { (*message).message = WM_NULL };
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;

    use super::*;
    use crate::ime::window::tests::TestWindow;

    #[test]
    fn ime_tsf_public_editor_focus_is_retired_before_a_secret_editor() {
        let window = TestWindow::new();
        let mut tsf = match Tsf::new(window.0) {
            Ok(tsf) => tsf,
            Err(error) => {
                eprintln!("TSF is unavailable on this test thread: {error}");
                return;
            }
        };
        // SAFETY: This test uses a private HWND on the calling Win32 thread.
        let has_focus = unsafe {
            let _ = SetFocus(Some(window.0));
            GetFocus() == window.0
        };
        assert!(tsf.set_surrounding("public draft", [1, 3]));
        tsf.enable(None).unwrap();
        assert_eq!(tsf.pop_event(), Some(Win32ImeEvent::Enabled));
        if has_focus {
            // SAFETY: The thread manager belongs to this test's COM apartment.
            let focused = unsafe { tsf.thread.active.manager.GetFocus() }.unwrap();
            assert_eq!(focused.as_raw(), tsf.document.as_raw());
        }
        let old_context = tsf.bridge.clone();
        assert!(tsf.disable());
        assert!(tsf.context.is_none());
        assert!(old_context.pop_event().is_none());
        if has_focus {
            // SAFETY: The thread manager belongs to this test's COM apartment.
            let focused = unsafe { tsf.thread.active.manager.GetFocus() };
            assert!(!focused.is_ok_and(|focused| focused.as_raw() == tsf.document.as_raw()));
        }
    }
}
