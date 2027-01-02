use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque, btree_map::Entry};
use std::rc::{Rc, Weak};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::Ime::{
    CANDIDATEFORM, CFS_EXCLUDE, CFS_POINT, COMPOSITIONFORM, CPS_CANCEL, CPS_COMPLETE, GCS_COMPATTR,
    GCS_COMPSTR, GCS_CURSORPOS, GCS_RESULTSTR, HIMC, IACE_DEFAULT, IME_COMPOSITION_STRING,
    ISC_SHOWUICOMPOSITIONWINDOW, ImmAssociateContextEx, ImmGetCompositionStringW, ImmGetContext,
    ImmNotifyIME, ImmReleaseContext, ImmSetCandidateWindow, ImmSetCompositionWindow,
    NI_COMPOSITIONSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, WM_IME_CHAR, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
    WM_IME_SETCONTEXT, WM_IME_STARTCOMPOSITION, WM_NCDESTROY,
};

use super::{PhysicalRect, Win32ImeEvent};

const SUBCLASS_ID: usize = 0;

thread_local! {
    // Win32 receives no Rust pointer. In-flight callbacks upgrade a weak reference before
    // dispatch can destroy the HWND or drop its adapter.
    static SUBCLASSES: RefCell<BTreeMap<usize, Weak<WindowState>>> = const {
        RefCell::new(BTreeMap::new())
    };
}

pub(super) struct Imm32 {
    state: Rc<WindowState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Activation {
    Inactive,
    Enabling,
    Active,
    Disabling,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Composition {
    Idle,
    Started,
    Preedit,
}

struct WindowState {
    hwnd: Cell<Option<HWND>>,
    activation: Cell<Activation>,
    composition: Cell<Composition>,
    composition_revision: Cell<u64>,
    caret: Cell<Option<PhysicalRect>>,
    positioning: Cell<bool>,
    stamp: Cell<super::Stamp>,
    events: RefCell<VecDeque<(super::Stamp, Win32ImeEvent)>>,
}

impl Imm32 {
    pub(super) fn new(hwnd: HWND) -> Option<Self> {
        // SAFETY: These queries take only a handle value and no caller-owned output buffer.
        if unsafe { GetWindowThreadProcessId(hwnd, None) != GetCurrentThreadId() } {
            return None;
        }
        let state = Rc::new(WindowState {
            hwnd: Cell::new(Some(hwnd)),
            activation: Cell::new(Activation::Inactive),
            composition: Cell::new(Composition::Idle),
            composition_revision: Cell::new(0),
            caret: Cell::new(None),
            positioning: Cell::new(false),
            stamp: Cell::default(),
            events: RefCell::new(VecDeque::new()),
        });
        SUBCLASSES
            .try_with(
                |subclasses| match subclasses.borrow_mut().entry(hwnd.0.addr()) {
                    Entry::Vacant(entry) => {
                        entry.insert(Rc::downgrade(&state));
                        Some(())
                    }
                    Entry::Occupied(_) => None,
                },
            )
            .ok()??;
        // SAFETY: The HWND belongs to this thread. The static callback looks up its state
        // on this same thread, and no data pointer is registered with Win32.
        let installed = unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0) };
        if !installed.as_bool() {
            state.remove_subclass();
            return None;
        }
        state.hwnd.get()?;
        Some(Self { state })
    }

    pub(super) fn enable(&self, area: Option<PhysicalRect>) -> bool {
        let state = &self.state;
        let Some(hwnd) = state.hwnd.get() else {
            return false;
        };
        let activation = state.activation.get();
        if matches!(activation, Activation::Enabling | Activation::Disabling) {
            return false;
        }
        state.caret.set(area);
        if activation == Activation::Inactive {
            state.activation.set(Activation::Enabling);
            // SAFETY: This live HWND belongs to this thread. IACE_DEFAULT associates
            // the thread's default context and may dispatch IME messages synchronously.
            let associated = unsafe { ImmAssociateContextEx(hwnd, HIMC::default(), IACE_DEFAULT) };
            if state.hwnd.get().is_none() {
                return false;
            }
            if !associated.as_bool() {
                state.activation.set(Activation::Inactive);
                state.cancel_composition();
                return false;
            }
            state.activation.set(Activation::Active);
        }
        // Some IMEs only accept positioning once a composition starts. Remember the point
        // for WM_IME_STARTCOMPOSITION and report whether the input context was enabled.
        state.position_caret();
        state.activation.get() == Activation::Active
    }

    pub(super) fn finish_composition(&self, complete: bool) {
        let state = &self.state;
        // The default HIMC may already belong to another window on this thread.
        if let Some(hwnd) = state.hwnd.get()
            && state.activation.get() != Activation::Inactive
            && has_focus(hwnd)
            && let Some(context) = state.context()
            && has_focus(hwnd)
        {
            let action = if complete { CPS_COMPLETE } else { CPS_CANCEL };
            // SAFETY: The guarded context belongs to this still-focused HWND. No queue
            // borrow crosses this call, which may synchronously send a result string.
            let _ = unsafe { ImmNotifyIME(context.himc, NI_COMPOSITIONSTR, action, 0) };
        }
    }

    pub(super) fn disable(&self) -> bool {
        let state = &self.state;
        let Some(hwnd) = state.hwnd.get() else {
            return true;
        };
        match state.activation.get() {
            Activation::Inactive => return true,
            Activation::Active => state.activation.set(Activation::Disabling),
            Activation::Enabling | Activation::Disabling => return false,
        }
        // No owner remains at disable time. Cancel any residual composition and
        // discard even a nonconforming IME's synchronous result on this path.
        self.finish_composition(false);
        state.events.borrow_mut().clear();
        state.caret.set(None);
        if state.hwnd.get().is_none() {
            return true;
        }
        // SAFETY: The HWND is still live on this thread. A null HIMC with flags 0
        // disassociates only this window.
        let disassociated = unsafe { ImmAssociateContextEx(hwnd, HIMC::default(), 0) };
        if state.hwnd.get().is_none() {
            return true;
        }
        if !disassociated.as_bool() {
            state.activation.set(Activation::Active);
            return false;
        }
        state.activation.set(Activation::Inactive);
        state.cancel_composition();
        state.events.borrow_mut().clear();
        true
    }

    pub(super) fn set_cursor_area(&self, area: Option<PhysicalRect>) -> bool {
        if self.state.activation.get() != Activation::Active {
            return false;
        }
        self.state.caret.set(area);
        if area.is_none() {
            return true;
        }
        self.state.position_caret()
    }

    pub(super) fn set_stamp(&self, stamp: super::Stamp) {
        self.state.stamp.set(stamp);
    }
    #[cfg(test)]
    fn pop_event(&self) -> Option<Win32ImeEvent> {
        self.pop_stamped().map(|(_, event)| event)
    }
    pub(super) fn pop_stamped(&self) -> Option<(super::Stamp, Win32ImeEvent)> {
        self.state.events.borrow_mut().pop_front()
    }
}

impl Drop for Imm32 {
    fn drop(&mut self) {
        self.disable();
        self.state.remove_subclass();
    }
}

impl WindowState {
    fn remove_subclass(&self) {
        let Some(hwnd) = self.hwnd.take() else {
            return;
        };
        self.activation.set(Activation::Inactive);
        self.events.borrow_mut().clear();
        // SAFETY: This is the callback and ID used on the owning thread. Keep the lookup
        // entry until removal returns so a nested call cannot replace it.
        let _ = unsafe { RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID) };
        let _ = SUBCLASSES.try_with(|subclasses| subclasses.borrow_mut().remove(&hwnd.0.addr()));
    }

    fn position_caret(&self) -> bool {
        let Some(area) = self.caret.get() else {
            return false;
        };
        if self.positioning.replace(true) {
            return false;
        }
        let positioned = self
            .context()
            .is_some_and(|context| context.position(area));
        self.positioning.set(false);
        positioned && self.can_position(area)
    }

    fn can_position(&self, area: PhysicalRect) -> bool {
        matches!(
            self.activation.get(),
            Activation::Enabling | Activation::Active
        ) && self.caret.get() == Some(area)
    }

    fn context(&self) -> Option<Context<'_>> {
        let hwnd = self.hwnd.get()?;
        // SAFETY: The subclass tracks destruction of this HWND on its owning thread.
        let himc = unsafe { ImmGetContext(hwnd) };
        if himc.is_invalid() {
            return None;
        }
        let context = Context {
            window: self,
            hwnd,
            himc,
        };
        self.hwnd.get()?;
        Some(context)
    }

    fn enqueue(&self, events: impl IntoIterator<Item = Win32ImeEvent>) {
        let Some(hwnd) = self.hwnd.get() else {
            return;
        };
        let added = {
            let mut queue = self.events.borrow_mut();
            let previous_len = queue.len();
            queue.extend(events.into_iter().map(|event| (self.stamp.get(), event)));
            queue.len() > previous_len
        };
        if added {
            // SAFETY: The HWND is still live on this thread. With no rectangle or erasure,
            // this schedules a WM_PAINT so winit wakes the host to drain the queue.
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
        }
    }

    fn advance_composition(&self) -> u64 {
        let revision = self.composition_revision.get().wrapping_add(1);
        self.composition_revision.set(revision);
        revision
    }

    fn composition_is_current(&self, revision: u64) -> bool {
        self.activation.get() != Activation::Inactive && self.composition_revision.get() == revision
    }

    fn start_composition(&self) {
        self.advance_composition();
        self.composition.set(Composition::Started);
        self.enqueue([Win32ImeEvent::Enabled]);
        if matches!(
            self.activation.get(),
            Activation::Enabling | Activation::Active
        ) {
            self.position_caret();
        }
    }

    fn update_composition(&self, flags: u32) {
        self.read_composition(flags, |revision, refresh| {
            let context = self.context()?;
            let result = (flags & GCS_RESULTSTR.0 != 0)
                .then(|| context.result())
                .flatten();
            let preedit = if refresh && self.composition_is_current(revision) {
                context.preedit()
            } else {
                None
            };
            Some((result, preedit))
        });
    }

    fn read_composition(
        &self,
        flags: u32,
        read: impl FnOnce(u64, bool) -> Option<(Option<String>, Option<Win32ImeEvent>)>,
    ) {
        let was_idle = self.composition.get() == Composition::Idle;
        if flags == 0 {
            if was_idle {
                return;
            }
            self.advance_composition();
            self.enqueue([Win32ImeEvent::Preedit {
                text: String::new(),
                selection_utf16: None,
                clauses: Vec::new(),
            }]);
            return;
        }
        let has_result = flags & GCS_RESULTSTR.0 != 0;
        let has_comp = flags & GCS_COMPSTR.0 != 0;
        // Direct commits (Win+. Emoji, Win+H Voice, CJK punctuation) and some IMEs
        // deliver WM_IME_COMPOSITION without a preceding WM_IME_STARTCOMPOSITION.
        if was_idle && !has_result && !has_comp {
            return;
        }
        let revision = self.advance_composition();
        let refresh = if was_idle {
            has_comp
        } else {
            flags & (GCS_COMPSTR.0 | GCS_CURSORPOS.0 | GCS_COMPATTR.0) != 0
        };
        let Some((result, preedit)) = read(revision, refresh) else {
            return;
        };
        // Native calls can synchronously supersede this message or destroy the window.
        if !self.composition_is_current(revision) {
            return;
        }
        if preedit.is_some() {
            self.composition.set(Composition::Preedit);
        } else if result.is_some() && !was_idle {
            self.composition.set(Composition::Started);
        }
        // Google Japanese Input and ATOK can commit and start the next preedit together.
        self.enqueue(result.map(Win32ImeEvent::Commit).into_iter().chain(preedit));
    }

    fn end_composition(&self) {
        let previous = self.composition.replace(Composition::Idle);
        if previous == Composition::Idle {
            return;
        }
        let revision = self.advance_composition();
        // Hangul IMEs can send WM_IME_COMPOSITION after END. Read the result now while
        // a preedit is outstanding, and ignore the trailing update once idle.
        let result = if previous == Composition::Preedit {
            self.context().and_then(|context| context.result())
        } else {
            None
        };
        if self.composition_is_current(revision) {
            self.enqueue(
                result
                    .map(Win32ImeEvent::Commit)
                    .into_iter()
                    .chain([Win32ImeEvent::Cancel]),
            );
        }
    }

    fn cancel_composition(&self) {
        self.advance_composition();
        if self.composition.replace(Composition::Idle) != Composition::Idle {
            self.enqueue([Win32ImeEvent::Cancel]);
        }
    }
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    mut lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    crate::ffi_guard::catch_ffi_unwind(LRESULT(0), || {
        if matches!(
            message,
            WM_NCDESTROY
                | WM_IME_STARTCOMPOSITION
                | WM_IME_COMPOSITION
                | WM_IME_ENDCOMPOSITION
                | WM_IME_SETCONTEXT
                | WM_IME_CHAR
        ) && let Some(state) = SUBCLASSES
            .try_with(|subclasses| {
                subclasses
                    .borrow()
                    .get(&hwnd.0.addr())
                    .and_then(Weak::upgrade)
            })
            .ok()
            .flatten()
        {
            if message == WM_NCDESTROY {
                state.remove_subclass();
            } else if message == WM_IME_SETCONTEXT {
                // Keep the floating OS composition window suppressed whenever the
                // subclass is attached (including initial focus before activation),
                // while leaving native candidate UI flags intact.
                lparam.0 &= !(ISC_SHOWUICOMPOSITIONWINDOW as isize);
            } else if state.activation.get() != Activation::Inactive {
                // winit gates IME events on capabilities set via its own IME request API.
                // IMM32 owns composition and leaves the native candidate UI available.
                match message {
                    WM_IME_STARTCOMPOSITION => state.start_composition(),
                    WM_IME_COMPOSITION => {
                        state.update_composition(lparam.0 as u32);
                        return LRESULT(0);
                    }
                    WM_IME_ENDCOMPOSITION => state.end_composition(),
                    // DefWindowProc would translate this into WM_CHAR after our commit.
                    WM_IME_CHAR => return LRESULT(0),
                    _ => {}
                }
                if state.hwnd.get().is_none() {
                    return LRESULT(0);
                }
            }
        }
        // SAFETY: The subclass helper invoked this callback with these message arguments.
        // During WM_NCDESTROY it still permits forwarding after removing the subclass.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    })
}

fn has_focus(hwnd: HWND) -> bool {
    // SAFETY: GetFocus takes no arguments and returns this UI thread's focused window.
    unsafe { GetFocus() == hwnd }
}

struct Context<'a> {
    window: &'a WindowState,
    hwnd: HWND,
    himc: HIMC,
}

impl Context<'_> {
    fn position(&self, area: PhysicalRect) -> bool {
        if !self.window.can_position(area) {
            return false;
        }
        let left = area.left.min(area.right);
        let right = area.left.max(area.right);
        let top = area.top.min(area.bottom);
        let bottom = area.top.max(area.bottom);
        let point = POINT { x: left, y: bottom };
        let exclude = RECT {
            left,
            top,
            right,
            bottom,
        };
        let composition = COMPOSITIONFORM {
            dwStyle: CFS_POINT,
            ptCurrentPos: point,
            ..Default::default()
        };
        let candidate = CANDIDATEFORM {
            dwIndex: 0,
            dwStyle: CFS_EXCLUDE,
            ptCurrentPos: point,
            rcArea: exclude,
        };
        // SAFETY: The HIMC was borrowed from the live HWND, and IMM reads a complete
        // COMPOSITIONFORM for the duration of this call.
        let composition_set = unsafe { ImmSetCompositionWindow(self.himc, &composition) };
        if !self.window.can_position(area) {
            return false;
        }
        // SAFETY: The HWND survived the first call, the HIMC is still borrowed,
        // and IMM reads a complete CANDIDATEFORM for the duration of this call.
        let candidate_set = unsafe { ImmSetCandidateWindow(self.himc, &candidate) };
        composition_set.as_bool() && candidate_set.as_bool()
    }

    fn result(&self) -> Option<String> {
        self.text(GCS_RESULTSTR).filter(|text| !text.is_empty())
    }

    fn preedit(&self) -> Option<Win32ImeEvent> {
        let text = self.text(GCS_COMPSTR)?;
        let attributes = self.attributes();
        let clauses = super::attribute_clauses(&text, attributes.as_deref().unwrap_or_default());
        let selection_utf16 = targeted_range(&clauses).or_else(|| {
            let cursor = self.query(GCS_CURSORPOS, &mut [])?;
            Some([cursor_utf16(&text, cursor); 2])
        });
        Some(Win32ImeEvent::Preedit {
            clauses,
            text,
            selection_utf16,
        })
    }

    fn text(&self, index: IME_COMPOSITION_STRING) -> Option<String> {
        let length = self.query(index, &mut [])?;
        if length == 0 {
            return Some(String::new());
        }
        if !length.is_multiple_of(2) {
            return None;
        }
        let mut units = Vec::<u16>::new();
        units.try_reserve_exact(length / 2).ok()?;
        units.resize(length / 2, 0);
        // SAFETY: u8 can view every initialized byte in the aligned u16 buffer.
        // Any byte written into it leaves its u16 value valid.
        let (_, bytes, _) = unsafe { units.align_to_mut::<u8>() };
        let written = self.query(index, bytes)?;
        if !written.is_multiple_of(2) {
            return None;
        }
        String::from_utf16(units.get(..written / 2)?).ok()
    }

    fn attributes(&self) -> Option<Vec<u8>> {
        let length = self.query(GCS_COMPATTR, &mut [])?;
        let mut attributes = Vec::new();
        if length == 0 {
            return Some(attributes);
        }
        attributes.try_reserve_exact(length).ok()?;
        attributes.resize(length, 0);
        let written = self.query(GCS_COMPATTR, &mut attributes)?;
        if written > length {
            return None;
        }
        attributes.truncate(written);
        Some(attributes)
    }

    fn query(&self, index: IME_COMPOSITION_STRING, bytes: &mut [u8]) -> Option<usize> {
        self.window.hwnd.get()?;
        let length = u32::try_from(bytes.len()).ok()?;
        let buffer = (!bytes.is_empty()).then(|| bytes.as_mut_ptr().cast());
        // SAFETY: The HIMC is held for a live window. When present, the buffer
        // contains length writable bytes and stays alive until the call returns.
        let value = unsafe { ImmGetCompositionStringW(self.himc, index, buffer, length) };
        usize::try_from(value).ok()
    }
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // SAFETY: This releases exactly the pair acquired by ImmGetContext, once.
        // Handles are passed as opaque values even if a nested message destroyed the HWND.
        let _ = unsafe { ImmReleaseContext(self.hwnd, self.himc) };
    }
}

fn targeted_range(clauses: &[super::Clause]) -> Option<[usize; 2]> {
    clauses.iter().find_map(|(range, style)| {
        (*style == super::PreeditClauseStyle::TargetSelected).then_some([range.start, range.end])
    })
}

fn cursor_utf16(text: &str, cursor: usize) -> usize {
    let mut offset = 0;
    for ch in text.chars() {
        if offset + ch.len_utf16() > cursor {
            break;
        }
        offset += ch.len_utf16();
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::Ime::{
        ATTR_TARGET_CONVERTED, ATTR_TARGET_NOTCONVERTED, ImmGetCandidateWindow,
        ImmGetCompositionWindow,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, IsWindow, SendMessageW, WS_POPUP,
    };
    use windows::core::w;

    const CARET: PhysicalRect = PhysicalRect {
        left: 5,
        top: 7,
        right: 6,
        bottom: 17,
    };
    const FORWARDED: LRESULT = LRESULT(12);
    const DESTROY_ON_START: WPARAM = WPARAM(1);

    #[test]
    fn preedit_offsets_respect_surrogate_pairs() {
        let preedit = "a😀界";
        let target =
            |attrs: &[u8]| targeted_range(&super::super::attribute_clauses(preedit, attrs));
        let attrs = [
            0,
            ATTR_TARGET_CONVERTED as u8,
            ATTR_TARGET_CONVERTED as u8,
            0,
        ];
        assert_eq!(target(&attrs), Some([1, 3]));
        assert_eq!(
            target(&[0, 0, 0, ATTR_TARGET_NOTCONVERTED as u8]),
            Some([3, 4])
        );
        assert_eq!(target(&[0; 4]), None);
        assert_eq!(cursor_utf16(preedit, 2), 1);
        assert_eq!(cursor_utf16(preedit, 3), 3);
        assert_eq!(cursor_utf16(preedit, 30), 4);
    }

    #[test]
    fn cursor_and_attribute_only_messages_refresh_the_preedit() {
        let window = TestWindow::new();
        let ime = Imm32::new(window.0).unwrap();
        assert!(ime.enable(None));
        ime.state.start_composition();
        assert_eq!(ime.pop_event(), Some(Win32ImeEvent::Enabled));
        let event = |selection| Win32ImeEvent::Preedit {
            text: "abc".into(),
            selection_utf16: Some(selection),
            clauses: Vec::new(),
        };
        for (flags, selection) in [(GCS_CURSORPOS.0, [1, 1]), (GCS_COMPATTR.0, [1, 3])] {
            ime.state.read_composition(flags, |_, refresh| {
                Some((None, refresh.then(|| event(selection))))
            });
            assert_eq!(ime.pop_event(), Some(event(selection)));
        }
        ime.state.read_composition(GCS_CURSORPOS.0, |_, refresh| {
            ime.state.advance_composition();
            Some((None, refresh.then(|| event([0, 0]))))
        });
        assert_eq!(ime.pop_event(), None);
    }

    #[test]
    fn invalidated_caret_is_not_reused_on_composition_start() {
        let window = TestWindow::new();
        let ime = Imm32::new(window.0).unwrap();
        assert!(ime.enable(Some(CARET)));
        assert!(ime.set_cursor_area(None));
        window.send(WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
        assert_eq!(ime.state.caret.get(), None);
        assert!(!ime.state.position_caret());
    }

    #[test]
    fn subclass_routes_composition_only_while_enabled() {
        let window = TestWindow::new();
        let ime = Imm32::new(window.0).expect("subclass attaches");
        assert!(Imm32::new(window.0).is_none());
        assert_eq!(
            window.send(WM_IME_COMPOSITION, WPARAM(0), LPARAM(0)),
            FORWARDED
        );
        assert_eq!(window.send(WM_IME_CHAR, WPARAM(65), LPARAM(0)), FORWARDED);
        assert_eq!(ime.pop_event(), None);

        assert!(ime.enable(None));
        assert!(ime.disable());
        assert!(ime.state.context().is_none());
        assert!(ime.enable(None));
        assert_eq!(ime.state.caret.get(), None);
        assert!(ime.set_cursor_area(Some(CARET)));
        {
            let context = ime.state.context().expect("default context is associated");
            let mut composition = COMPOSITIONFORM::default();
            let mut candidate = CANDIDATEFORM::default();
            // SAFETY: Both output forms are writable and the context guard is still live.
            unsafe {
                assert!(ImmGetCompositionWindow(context.himc, &mut composition).as_bool());
                assert!(ImmGetCandidateWindow(context.himc, 0, &mut candidate).as_bool());
            }
            let expected_point = POINT { x: 5, y: 17 };
            let expected_rect = RECT {
                left: 5,
                top: 7,
                right: 6,
                bottom: 17,
            };
            assert_eq!(composition.dwStyle, CFS_POINT);
            assert_eq!(composition.ptCurrentPos, expected_point);
            assert_eq!(candidate.dwStyle, CFS_EXCLUDE);
            assert_eq!(candidate.ptCurrentPos, expected_point);
            assert_eq!(candidate.rcArea, expected_rect);
        }
        window.send(WM_IME_STARTCOMPOSITION, WPARAM(0), LPARAM(0));
        assert_eq!(
            window.send(WM_IME_COMPOSITION, WPARAM(0), LPARAM(0)),
            LRESULT(0)
        );
        window.send(WM_IME_ENDCOMPOSITION, WPARAM(0), LPARAM(0));
        // A late composition update is consumed without emitting a second event.
        window.send(
            WM_IME_COMPOSITION,
            WPARAM(0),
            LPARAM(GCS_RESULTSTR.0 as isize),
        );
        assert_eq!(window.send(WM_IME_CHAR, WPARAM(65), LPARAM(0)), LRESULT(0));
        assert_eq!(ime.pop_event(), Some(Win32ImeEvent::Enabled));
        assert_eq!(
            ime.pop_event(),
            Some(Win32ImeEvent::Preedit {
                text: String::new(),
                selection_utf16: None,
                clauses: Vec::new(),
            })
        );
        assert_eq!(ime.pop_event(), Some(Win32ImeEvent::Cancel));
        assert_eq!(ime.pop_event(), None);

        assert!(ime.disable());
        assert_eq!(window.send(WM_IME_CHAR, WPARAM(65), LPARAM(0)), FORWARDED);
        assert!(ime.state.context().is_none());
        drop(ime);
        // SAFETY: The HWND is still live on this thread. Removal reports whether the
        // adapter left a registration for this callback and ID.
        let removed = unsafe { RemoveWindowSubclass(window.0, Some(subclass_proc), SUBCLASS_ID) };
        assert!(!removed.as_bool());
    }

    #[test]
    fn direct_commit_and_preedit_while_idle_are_not_swallowed() {
        let window = TestWindow::new();
        let ime = Imm32::new(window.0).unwrap();
        assert!(ime.enable(None));
        assert!(ime.state.composition.get() == Composition::Idle);

        // Direct commit (e.g. Win+. Emoji, Win+H Voice, CJK punctuation) without STARTCOMPOSITION.
        ime.state
            .read_composition(GCS_RESULTSTR.0, |_, refresh| {
                assert!(!refresh);
                Some((Some("🎉".into()), None))
            });
        assert_eq!(ime.pop_event(), Some(Win32ImeEvent::Commit("🎉".into())));
        assert!(ime.state.composition.get() == Composition::Idle);

        // Cursor-only updates while Idle are ignored.
        ime.state
            .read_composition(GCS_CURSORPOS.0, |_, _| panic!("idle cursor-only ignored"));
        assert_eq!(ime.pop_event(), None);

        // Preedit arriving without STARTCOMPOSITION transitions cleanly into Preedit.
        let preedit = Win32ImeEvent::Preedit {
            text: "ni".into(),
            selection_utf16: Some([2, 2]),
            clauses: Vec::new(),
        };
        ime.state
            .read_composition(GCS_COMPSTR.0, |_, refresh| {
                assert!(refresh);
                Some((None, Some(preedit.clone())))
            });
        assert_eq!(ime.pop_event(), Some(preedit));
        assert!(ime.state.composition.get() == Composition::Preedit);
    }

    #[test]
    fn setcontext_strips_composition_window_while_subclass_attached() {
        use windows::Win32::UI::Input::Ime::ISC_SHOWUICANDIDATEWINDOW;
        let window = TestWindow::new();
        let ime = Imm32::new(window.0).expect("subclass attaches");
        let flags = (ISC_SHOWUICOMPOSITIONWINDOW | ISC_SHOWUICANDIDATEWINDOW) as isize;
        // Even while Inactive, the attached subclass strips ISC_SHOWUICOMPOSITIONWINDOW
        // while keeping native candidate UI flags intact.
        assert_eq!(
            window.send(WM_IME_SETCONTEXT, WPARAM(1), LPARAM(flags)),
            LRESULT(ISC_SHOWUICANDIDATEWINDOW as isize)
        );
        assert!(ime.enable(None));
        assert_eq!(
            window.send(WM_IME_SETCONTEXT, WPARAM(1), LPARAM(flags)),
            LRESULT(ISC_SHOWUICANDIDATEWINDOW as isize)
        );
    }

    #[test]
    fn subclass_handles_destruction_during_dispatch() {
        let window = TestWindow::new();
        let ime = Imm32::new(window.0).expect("subclass attaches");
        assert!(ime.enable(Some(CARET)));
        assert_eq!(
            window.send(WM_IME_STARTCOMPOSITION, DESTROY_ON_START, LPARAM(0)),
            LRESULT(1)
        );
        assert_eq!(ime.pop_event(), None);
        assert!(!ime.set_cursor_area(Some(CARET)));
        assert!(!ime.enable(Some(CARET)));
        assert!(ime.disable());
    }

    struct TestWindow(HWND);

    impl TestWindow {
        fn new() -> Self {
            // SAFETY: STATIC is a system window class. All arguments are values or
            // static strings, and the window is hidden and owned by this test thread.
            let hwnd = unsafe {
                CreateWindowExW(
                    Default::default(),
                    w!("STATIC"),
                    w!(""),
                    WS_POPUP,
                    0,
                    0,
                    20,
                    20,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("create hidden window");
            let window = Self(hwnd);
            // SAFETY: The HWND was created above on this thread. The callback is static
            // and uses no borrowed reference data.
            assert!(unsafe { SetWindowSubclass(hwnd, Some(probe_proc), 0, 0) }.as_bool());
            window
        }

        fn send(&self, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            // SAFETY: Each test sends only value parameters to its own live window.
            unsafe { SendMessageW(self.0, message, Some(wparam), Some(lparam)) }
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            // SAFETY: The handle was created on this test thread. A test may already
            // have destroyed it from the probe callback.
            unsafe {
                if IsWindow(Some(self.0)).as_bool() {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
    }

    unsafe extern "system" fn probe_proc(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        match message {
            WM_IME_STARTCOMPOSITION if wparam == DESTROY_ON_START => {
                // SAFETY: The callback is dispatching on the test window's owning thread.
                LRESULT(unsafe { DestroyWindow(hwnd) }.is_ok() as isize)
            }
            WM_IME_SETCONTEXT => LRESULT(lparam.0),
            WM_IME_CHAR | WM_IME_COMPOSITION | WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION => {
                FORWARDED
            }
            _ => {
                // SAFETY: These arguments were supplied by the subclass dispatch helper.
                unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
            }
        }
    }
}
