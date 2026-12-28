//! COM ABI for the ACP store and composition sink.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ops::Range,
    rc::{Rc, Weak},
    slice,
    sync::atomic::{AtomicU64, Ordering},
    thread::{self, ThreadId},
};

use windows::Win32::{
    Foundation::{
        E_INVALIDARG, E_NOTIMPL, E_POINTER, E_UNEXPECTED, HWND, POINT, RECT, RPC_E_WRONG_THREAD,
        S_OK,
    },
    Graphics::Gdi::{ClientToScreen, InvalidateRect, ScreenToClient},
    System::{
        Com::{FORMATETC, IDataObject},
        Ole::{CONNECT_E_ADVISELIMIT, CONNECT_E_NOCONNECTION},
    },
    UI::{TextServices::*, WindowsAndMessaging::GetClientRect},
};
use windows_core::{
    BOOL, Error, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement,
};

use super::{defer_ime_locks, host_busy};
use crate::{
    PhysicalRect, Win32ImeEvent,
    store::{LayoutQuery, LockAccess, LockRequest, Measurement, StoreError, TextChange, TextStore},
};

const VIEW: u32 = 1;

thread_local! {
    static STORES: RefCell<BTreeMap<u64, Weak<TextStoreBridge>>> = const { RefCell::new(BTreeMap::new()) };
}

static NEXT_STORE_ID: AtomicU64 = AtomicU64::new(1);

struct Advice {
    identity: IUnknown,
    sink: ITextStoreACPSink,
    mask: u32,
}

pub(super) struct TextStoreBridge {
    id: u64,
    hwnd: HWND,
    pub(super) edit_cookie: Cell<Option<u32>>,
    state: RefCell<TextStore>,
    advice: RefCell<Option<Rc<Advice>>>,
}

impl TextStoreBridge {
    #[cfg(feature = "test-support")]
    pub(super) fn with_test_store(&self, f: impl FnOnce(&mut TextStore)) {
        f(&mut self.state.borrow_mut());
    }

    pub(super) fn new(hwnd: HWND) -> Self {
        Self {
            id: NEXT_STORE_ID.fetch_add(1, Ordering::Relaxed),
            hwnd,
            edit_cookie: Cell::default(),
            state: RefCell::default(),
            advice: RefCell::default(),
        }
    }

    pub(super) fn com_object(self: &Rc<Self>) -> IUnknown {
        STORES.with(|stores| {
            stores.borrow_mut().insert(self.id, Rc::downgrade(self));
        });
        ComTextStore {
            owner: thread::current().id(),
            id: self.id,
        }
        .into()
    }

    pub(super) fn enable(&self) {
        self.state.borrow_mut().enable();
    }

    pub(super) fn disable(&self) {
        self.edit_cookie.set(None);
        self.state.borrow_mut().disable();
    }

    pub(super) fn disconnect(&self) {
        let advice = self.advice.borrow_mut().take();
        drop(advice);
    }

    pub(super) fn event_count(&self) -> usize {
        self.state.borrow().event_count()
    }

    pub(super) fn mark_consumed_key(&self, first: usize) {
        self.state.borrow_mut().mark_consumed_key(first);
    }

    pub(super) fn set_stamp(&self, stamp: crate::store::Stamp) {
        self.state.borrow_mut().set_stamp(stamp);
    }
    pub(super) fn pop_stamped(&self) -> Option<(crate::store::Stamp, Win32ImeEvent)> {
        self.state.borrow_mut().pop_stamped()
    }
    pub(super) fn pop_event(&self) -> Option<Win32ImeEvent> {
        self.state.borrow_mut().pop_event()
    }

    pub(super) fn wake(&self) {
        // SAFETY: hwnd was supplied by the owning window on this thread. Invalidating
        // the client posts a paint opportunity without invoking the host from COM.
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    fn wake_for_events(&self) {
        if self.state.borrow().has_events() {
            self.wake();
        }
    }

    pub(super) fn publish(&self, text: &str, selection: [usize; 2]) -> bool {
        let Some(changes) = self.state.borrow_mut().publish(text, selection) else {
            return false;
        };
        self.notify_snapshot(changes)
    }

    pub(super) fn reconcile(
        &self,
        draft: &str,
        selection: [usize; 2],
        mark: Option<Range<usize>>,
    ) -> crate::store::Reconciliation {
        use crate::store::Reconciliation;
        if self.state.borrow().pending_projection() {
            return Reconciliation::Deferred;
        }
        let Some(changes) = self.state.borrow_mut().reconcile(draft, selection, mark) else {
            return Reconciliation::Rejected;
        };
        self.notify_snapshot(changes);
        Reconciliation::Published
    }
    fn notify_snapshot(&self, changes: crate::store::SnapshotChanges) -> bool {
        let advice = self.advice.borrow().clone();
        if let Some(advice) = advice {
            let _busy = defer_ime_locks();
            if let Some(text) = changes
                .text
                .filter(|_| advice.mask & TS_AS_TEXT_CHANGE != 0)
            {
                // SAFETY: The advised sink is retained for this call and the change is an ACP value.
                let _ = unsafe {
                    advice
                        .sink
                        .OnTextChange(TEXT_STORE_TEXT_CHANGE_FLAGS(0), &abi_change(text))
                };
            }
            // OnTextChange can revoke or replace the connection, even with the same IUnknown.
            if changes.selection
                && self.advice.borrow().as_ref().is_some_and(|current| {
                    Rc::ptr_eq(current, &advice) && current.mask & TS_AS_SEL_CHANGE != 0
                })
            {
                // SAFETY: The advised sink is retained on its owning apartment for this call.
                let _ = unsafe { advice.sink.OnSelectionChange() };
            }
        }
        true
    }

    pub(super) fn set_area(&self, area: Option<PhysicalRect>) {
        let area = area.filter(|area| area.right >= area.left && area.bottom > area.top);
        let changed = self.state.borrow_mut().set_area(area);
        self.notify_layout(changed);
    }

    pub(super) fn set_grapheme_validator(&self, validate: fn(&str, [usize; 2]) -> bool) {
        self.state.borrow_mut().set_grapheme_validator(validate);
    }

    pub(super) fn measure_layout(&self, measure: impl FnMut(LayoutQuery) -> Option<Measurement>) {
        let changed = self.state.borrow_mut().measure_layout(measure);
        self.notify_layout(changed);
    }

    fn notify_layout(&self, changed: bool) {
        let advice = self.advice.borrow().clone();
        if changed
            && let Some(advice) = advice.filter(|advice| advice.mask & TS_AS_LAYOUT_CHANGE != 0)
        {
            let _busy = defer_ime_locks();
            // SAFETY: The advised sink is retained for this call and VIEW is the live TSF view.
            let _ = unsafe { advice.sink.OnLayoutChange(TS_LC_CHANGE, VIEW) };
        }
    }

    pub(super) fn flush_async_locks(&self) {
        let advice = self.advice.borrow().clone();
        if let Some(advice) = advice {
            let access = self.state.borrow_mut().take_deferred_lock(host_busy());
            if let Some(access) = access {
                let _ = self.grant(&advice, access);
            }
        }
    }

    fn grant(&self, advice: &Advice, access: LockAccess) -> HRESULT {
        let access = match access {
            LockAccess::Read => TS_LF_READ,
            LockAccess::ReadWrite => TS_LF_READWRITE,
        };
        // SAFETY: The active grant is recorded and all RefCell borrows are released.
        // TSF may synchronously call back into this store using this lock.
        let result = unsafe { advice.sink.OnLockGranted(access) };
        self.state.borrow_mut().finish_lock();
        self.wake_for_events();
        result.map_or_else(|error| error.code(), |()| S_OK)
    }

    fn replace(&self, range: Range<usize>, pointer: PCWSTR, count: u32) -> Result<TS_TEXTCHANGE> {
        if count > i32::MAX as u32 || count as usize > isize::MAX as usize / size_of::<u16>() {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        let text = if count == 0 {
            &[]
        } else if pointer.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        } else {
            // SAFETY: The COM caller provides count readable UTF-16 units for this call.
            unsafe { slice::from_raw_parts(pointer.as_ptr(), count as usize) }
        };
        Ok(abi_change(self.state.borrow_mut().replace(range, text)?))
    }

    fn text_ext(&self, range: Range<usize>) -> Result<(RECT, bool)> {
        let area = self.state.borrow_mut().text_extent(range)?;
        let Some((area, clipped)) = area else {
            self.wake_for_events();
            return Err(Error::from_hresult(TS_E_NOLAYOUT));
        };
        Ok((screen_rect(self.hwnd, area)?, clipped))
    }
}

impl Drop for TextStoreBridge {
    fn drop(&mut self) {
        let _ = STORES.try_with(|stores| stores.borrow_mut().remove(&self.id));
    }
}

// The COM object's identity may outlive an editor and can be released on a
// different thread. Only the HWND's thread may resolve or access the store.
#[implement(ITextStoreACP, ITfContextOwnerCompositionSink, Agile = false)]
struct ComTextStore {
    owner: ThreadId,
    id: u64,
}

impl ComTextStore {
    fn bridge(&self) -> Result<Rc<TextStoreBridge>> {
        if self.owner != thread::current().id() {
            return Err(Error::from_hresult(RPC_E_WRONG_THREAD));
        }
        STORES
            .try_with(|stores| stores.borrow().get(&self.id).and_then(Weak::upgrade))
            .ok()
            .flatten()
            .ok_or_else(|| Error::from_hresult(TS_E_NOLOCK))
    }
}

impl ITextStoreACP_Impl for ComTextStore_Impl {
    fn AdviseSink(&self, riid: *const GUID, punk: Ref<IUnknown>, dwmask: u32) -> Result<()> {
        let bridge = self.bridge()?;
        if riid.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        // SAFETY: A non-null riid points to an initialized IID for this COM call.
        if unsafe { *riid } != ITextStoreACPSink::IID {
            return Err(Error::from_hresult(TS_E_NOINTERFACE));
        }
        let unknown = punk.ok()?;
        let identity: IUnknown = unknown.cast()?;
        // Both QueryInterface calls may reenter AdviseSink.
        let sink = unknown.cast()?;
        let previous = bridge.advice.borrow().clone();
        if previous.is_some_and(|advice| advice.identity.as_raw() != identity.as_raw()) {
            return Err(Error::from_hresult(CONNECT_E_ADVISELIMIT));
        }

        let retired = bridge.advice.replace(Some(Rc::new(Advice {
            identity,
            sink,
            mask: dwmask,
        })));
        drop(retired);
        Ok(())
    }

    fn UnadviseSink(&self, punk: Ref<IUnknown>) -> Result<()> {
        let bridge = self.bridge()?;
        let identity: IUnknown = punk.ok()?.cast()?;
        let matches = bridge
            .advice
            .borrow()
            .as_ref()
            .is_some_and(|advice| identity.as_raw() == advice.identity.as_raw());
        if !matches {
            return Err(Error::from_hresult(CONNECT_E_NOCONNECTION));
        }
        bridge.state.borrow_mut().cancel_deferred_lock();
        bridge.disconnect();
        Ok(())
    }

    fn RequestLock(&self, dwlockflags: u32) -> Result<HRESULT> {
        let bridge = self.bridge()?;
        let advice = bridge
            .advice
            .borrow()
            .clone()
            .ok_or_else(|| Error::from_hresult(E_UNEXPECTED))?;
        let access = match TEXT_STORE_LOCK_FLAGS(dwlockflags & !TS_LF_SYNC) {
            TS_LF_READ => LockAccess::Read,
            TS_LF_READWRITE => LockAccess::ReadWrite,
            _ => return Err(Error::from_hresult(E_INVALIDARG)),
        };
        let state = bridge.state.borrow_mut().request_lock(
            access,
            dwlockflags & TS_LF_SYNC != 0,
            host_busy(),
        );
        match state {
            LockRequest::Granted => Ok(bridge.grant(&advice, access)),
            LockRequest::Deferred => {
                bridge.wake();
                Ok(TS_S_ASYNC)
            }
            LockRequest::SynchronousDenied => Ok(TS_E_SYNCHRONOUS),
            LockRequest::Inactive => Err(Error::from_hresult(TS_E_NOLOCK)),
        }
    }

    fn GetStatus(&self) -> Result<TS_STATUS> {
        Ok(TS_STATUS {
            dwDynamicFlags: if self.bridge()?.state.borrow().is_enabled() {
                0
            } else {
                TS_SD_READONLY
            },
            dwStaticFlags: TS_SS_NOHIDDENTEXT,
        })
    }

    fn QueryInsert(
        &self,
        start: i32,
        end: i32,
        count: u32,
        out_start: *mut i32,
        out_end: *mut i32,
    ) -> Result<()> {
        if out_start.is_null() || out_end.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        let range = acp_range(start, end)?;
        self.bridge()?
            .state
            .borrow()
            .query_insert(range, count as usize)?;
        // SAFETY: COM supplies two writable ACP outputs, checked for null above.
        unsafe {
            out_start.write(start);
            out_end.write(end);
        }
        Ok(())
    }

    fn GetSelection(
        &self,
        index: u32,
        count: u32,
        out: *mut TS_SELECTION_ACP,
        fetched: *mut u32,
    ) -> Result<()> {
        if fetched.is_null() || (count != 0 && out.is_null()) {
            return Err(Error::from_hresult(E_POINTER));
        }
        let [anchor, caret] = self.bridge()?.state.borrow().selection()?;
        // SAFETY: COM supplies fetched and at least count writable selections when count is nonzero.
        unsafe {
            if count == 0 || (index != 0 && index != TS_DEFAULT_SELECTION) {
                fetched.write(0);
            } else {
                out.write(TS_SELECTION_ACP {
                    acpStart: anchor.min(caret) as i32,
                    acpEnd: anchor.max(caret) as i32,
                    style: TS_SELECTIONSTYLE {
                        ase: if caret < anchor {
                            TS_AE_START
                        } else {
                            TS_AE_END
                        },
                        fInterimChar: BOOL(0),
                    },
                });
                fetched.write(1);
            }
        }
        Ok(())
    }

    fn SetSelection(&self, count: u32, selection: *const TS_SELECTION_ACP) -> Result<()> {
        if count != 1 {
            return Err(Error::from_hresult(E_INVALIDARG));
        }
        if selection.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        // SAFETY: The COM caller provides one initialized selection for count == 1.
        let selection = unsafe { *selection };
        let range = acp_range(selection.acpStart, selection.acpEnd)?;
        let endpoints = if selection.style.ase == TS_AE_START {
            [range.end, range.start]
        } else {
            [range.start, range.end]
        };
        Ok(self.bridge()?.state.borrow_mut().set_selection(endpoints)?)
    }

    fn GetText(
        &self,
        start: i32,
        end: i32,
        plain: PWSTR,
        plain_cap: u32,
        plain_count: *mut u32,
        run: *mut TS_RUNINFO,
        run_cap: u32,
        run_count: *mut u32,
        next: *mut i32,
    ) -> Result<()> {
        if next.is_null()
            || (plain_cap != 0 && (plain.is_null() || plain_count.is_null()))
            || (run_cap != 0 && (run.is_null() || run_count.is_null()))
        {
            return Err(Error::from_hresult(E_POINTER));
        }
        let bridge = self.bridge()?;
        let state = bridge.state.borrow();
        let text = state.text()?;
        let end = if end == -1 { text.len() as i32 } else { end };
        let range = acp_range(start, end)?;
        let units = text
            .get(range.clone())
            .ok_or_else(|| Error::from_hresult(TS_E_INVALIDPOS))?;
        let copied = units.len().min(plain_cap as usize);
        let consumed = if plain_cap != 0 {
            copied
        } else if run_cap != 0 {
            units.len()
        } else {
            0
        };
        // SAFETY: Nonzero capacities describe writable COM buffers of those lengths.
        // ACP counts raw UTF-16 units, allowing consecutive reads with any capacity.
        unsafe {
            if copied != 0 {
                units
                    .as_ptr()
                    .copy_to_nonoverlapping(plain.as_ptr(), copied);
            }
            if !plain_count.is_null() {
                plain_count.write(copied as u32);
            }
            if run_cap != 0 && consumed != 0 {
                run.write(TS_RUNINFO {
                    uCount: consumed as u32,
                    r#type: TS_RT_PLAIN,
                });
            }
            if !run_count.is_null() {
                run_count.write(u32::from(run_cap != 0 && consumed != 0));
            }
            next.write((range.start + consumed) as i32);
        }
        Ok(())
    }

    fn SetText(
        &self,
        _flags: u32,
        start: i32,
        end: i32,
        text: &PCWSTR,
        count: u32,
    ) -> Result<TS_TEXTCHANGE> {
        self.bridge()?.replace(acp_range(start, end)?, *text, count)
    }

    fn GetFormattedText(&self, _start: i32, _end: i32) -> Result<IDataObject> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn GetEmbedded(
        &self,
        _position: i32,
        _service: *const GUID,
        _iid: *const GUID,
    ) -> Result<IUnknown> {
        Err(Error::from_hresult(TS_E_NOOBJECT))
    }

    fn QueryInsertEmbedded(
        &self,
        _service: *const GUID,
        _format: *const FORMATETC,
    ) -> Result<BOOL> {
        Ok(BOOL(0))
    }

    fn InsertEmbedded(
        &self,
        _flags: u32,
        _start: i32,
        _end: i32,
        _data: Ref<IDataObject>,
    ) -> Result<TS_TEXTCHANGE> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn InsertTextAtSelection(
        &self,
        flags: u32,
        text: &PCWSTR,
        count: u32,
        out_start: *mut i32,
        out_end: *mut i32,
        out_change: *mut TS_TEXTCHANGE,
    ) -> Result<()> {
        let bridge = self.bridge()?;
        let [anchor, caret] = bridge.state.borrow().selection()?;
        let range = anchor.min(caret)..anchor.max(caret);
        if flags & TS_IAS_QUERYONLY != 0 {
            bridge
                .state
                .borrow()
                .query_insert(range.clone(), count as usize)?;
            // SAFETY: Optional outputs are writable when provided by the COM caller.
            unsafe {
                if !out_start.is_null() {
                    out_start.write(range.start as i32);
                }
                if !out_end.is_null() {
                    out_end.write(range.end as i32);
                }
            }
            return Ok(());
        }
        let change = bridge.replace(range, *text, count)?;
        // SAFETY: The COM ABI allows omitted outputs. Each provided output is writable.
        unsafe {
            if flags & TS_IAS_NOQUERY == 0 {
                if !out_start.is_null() {
                    out_start.write(change.acpStart);
                }
                if !out_end.is_null() {
                    out_end.write(change.acpNewEnd);
                }
            }
            if !out_change.is_null() {
                out_change.write(change);
            }
        }
        Ok(())
    }

    fn InsertEmbeddedAtSelection(
        &self,
        _flags: u32,
        _data: Ref<IDataObject>,
        _start: *mut i32,
        _end: *mut i32,
        _change: *mut TS_TEXTCHANGE,
    ) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn RequestSupportedAttrs(&self, _flags: u32, _count: u32, _attrs: *const GUID) -> Result<()> {
        Ok(())
    }

    fn RequestAttrsAtPosition(
        &self,
        _position: i32,
        _count: u32,
        _attrs: *const GUID,
        _flags: u32,
    ) -> Result<()> {
        Ok(())
    }

    fn RequestAttrsTransitioningAtPosition(
        &self,
        _position: i32,
        _count: u32,
        _attrs: *const GUID,
        _flags: u32,
    ) -> Result<()> {
        Ok(())
    }

    fn FindNextAttrTransition(
        &self,
        _start: i32,
        halt: i32,
        _count: u32,
        _attrs: *const GUID,
        _flags: u32,
        next: *mut i32,
        found: *mut BOOL,
        found_offset: *mut i32,
    ) -> Result<()> {
        if next.is_null() || found.is_null() || found_offset.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        // SAFETY: The three non-null outputs are writable for this call.
        unsafe {
            next.write(halt);
            found.write(BOOL(0));
            found_offset.write(0);
        }
        Ok(())
    }

    fn RetrieveRequestedAttrs(
        &self,
        _count: u32,
        _attrs: *mut TS_ATTRVAL,
        fetched: *mut u32,
    ) -> Result<()> {
        if fetched.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        // SAFETY: COM provides a writable count for returning zero plain-text attributes.
        unsafe { fetched.write(0) };
        Ok(())
    }

    fn GetEndACP(&self) -> Result<i32> {
        Ok(self.bridge()?.state.borrow().text()?.len() as i32)
    }

    fn GetActiveView(&self) -> Result<u32> {
        Ok(VIEW)
    }

    fn GetACPFromPoint(&self, view: u32, point: *const POINT, flags: u32) -> Result<i32> {
        check_view(view)?;
        if point.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        let bridge = self.bridge()?;
        // SAFETY: COM supplies a readable point and the copy is writable on this thread.
        let mut point = unsafe { *point };
        // SAFETY: The HWND belongs to this store and the local POINT remains live.
        if !unsafe { ScreenToClient(bridge.hwnd, &mut point) }.as_bool() {
            return Err(Error::from_hresult(TS_E_INVALIDPOINT));
        }
        let hit = bridge
            .state
            .borrow_mut()
            .index_at([point.x, point.y], flags & GXFPF_NEAREST != 0)?;
        match hit {
            Some(Measurement::Index(Some(index))) => Ok(index as i32),
            Some(Measurement::Index(None)) => Err(Error::from_hresult(TS_E_INVALIDPOINT)),
            _ => {
                bridge.wake_for_events();
                Err(Error::from_hresult(TS_E_NOLAYOUT))
            }
        }
    }

    fn GetTextExt(
        &self,
        view: u32,
        start: i32,
        end: i32,
        out: *mut RECT,
        clipped: *mut BOOL,
    ) -> Result<()> {
        check_view(view)?;
        if out.is_null() || clipped.is_null() {
            return Err(Error::from_hresult(E_POINTER));
        }
        let (rect, is_clipped) = self.bridge()?.text_ext(acp_range(start, end)?)?;
        // SAFETY: COM supplies two non-null output pointers for the screen rect and clip flag.
        unsafe {
            out.write(rect);
            clipped.write(BOOL::from(is_clipped));
        }
        Ok(())
    }

    fn GetScreenExt(&self, view: u32) -> Result<RECT> {
        check_view(view)?;
        let hwnd = self.bridge()?.hwnd;
        let mut rect = RECT::default();
        // SAFETY: hwnd belongs to this store and rect is writable for GetClientRect.
        unsafe { GetClientRect(hwnd, &mut rect) }
            .map_err(|_| Error::from_hresult(TS_E_NOLAYOUT))?;
        screen_rect(
            hwnd,
            PhysicalRect {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            },
        )
    }

    fn GetWnd(&self, view: u32) -> Result<HWND> {
        check_view(view)?;
        Ok(self.bridge()?.hwnd)
    }
}

impl ITfContextOwnerCompositionSink_Impl for ComTextStore_Impl {
    fn OnStartComposition(&self, composition: Ref<ITfCompositionView>) -> Result<BOOL> {
        // SAFETY: The live composition view is borrowed from TSF on this thread.
        let range = unsafe { composition.ok()?.GetRange()? };
        let range = composition_extent(&range)?;
        let bridge = self.bridge()?;
        let started = bridge.state.borrow_mut().start_composition(range);
        bridge.wake_for_events();
        Ok(BOOL::from(started))
    }

    fn OnUpdateComposition(
        &self,
        composition: Ref<ITfCompositionView>,
        range: Ref<ITfRange>,
    ) -> Result<()> {
        let bridge = self.bridge()?;
        let current;
        let range = if let Some(range) = range.as_ref() {
            range
        } else if let Some(view) = composition.as_ref() {
            // SAFETY: TSF lends the active composition view for this notification.
            current = unsafe { view.GetRange()? };
            &current
        } else {
            return Ok(());
        };
        let extent = composition_extent(range)?;
        // Services may synchronously reenter the store while resolving display
        // attributes. Never hold a RefCell guard across those COM calls.
        let cookie = bridge.edit_cookie.get();
        let clauses = cookie.and_then(|cookie| display_clauses(range, extent.clone(), cookie));
        if bridge.edit_cookie.get() == cookie {
            let mut state = bridge.state.borrow_mut();
            state.update_composition(extent);
            if let Some(clauses) = clauses {
                let _ = state.set_clauses(clauses);
            }
            drop(state);
            bridge.wake_for_events();
        }
        Ok(())
    }

    fn OnEndComposition(&self, _composition: Ref<ITfCompositionView>) -> Result<()> {
        let bridge = self.bridge()?;
        bridge.state.borrow_mut().end_composition();
        bridge.wake_for_events();
        Ok(())
    }
}

/// TSF display attributes are optional. A missing property, service or read
/// lock leaves the store's selection-derived emphasis in place.
fn display_clauses(
    range: &ITfRange,
    extent: Range<usize>,
    cookie: u32,
) -> Option<Vec<crate::store::Clause>> {
    use crate::store::PreeditClauseStyle as Style;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    let mut clauses = Vec::new();
    // SAFETY: The context owner cookie comes from this view's CreateContext.
    // All interfaces stay in the granting STA. Each COM output is an initialized
    // local or a one-element slice. windows-rs drops each returned VARIANT.
    unsafe {
        let property = range
            .GetContext()
            .ok()?
            .GetProperty(&GUID_PROP_ATTRIBUTE)
            .ok()?;
        let mut ranges = None;
        property.EnumRanges(cookie, &mut ranges, range).ok()?;
        let ranges = ranges?;
        let categories: ITfCategoryMgr =
            CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER).ok()?;
        let attributes: ITfDisplayAttributeMgr =
            CoCreateInstance(&CLSID_TF_DisplayAttributeMgr, None, CLSCTX_INPROC_SERVER).ok()?;
        for _ in 0..256 {
            let mut next = [None];
            let mut fetched = 0;
            ranges.Next(&mut next, &mut fetched).ok()?;
            let Some(run) = next[0].take() else { break };
            let covered = composition_extent(&run).ok()?;
            if covered.start < extent.start || covered.end > extent.end || covered.is_empty() {
                continue;
            }
            let value = property.GetValue(cookie, &run).ok()?;
            if value.is_empty() {
                continue;
            }
            let guid = categories.GetGUID(u32::try_from(&value).ok()?).ok()?;
            let mut info = None;
            let mut owner = GUID::zeroed();
            attributes
                .GetDisplayAttributeInfo(&guid, &mut info, &mut owner)
                .ok()?;
            let mut attr = TF_DISPLAYATTRIBUTE::default();
            info?.GetAttributeInfo(&mut attr).ok()?;
            let style = match attr.bAttr {
                TF_ATTR_CONVERTED | TF_ATTR_FIXEDCONVERTED => Style::Converted,
                TF_ATTR_TARGET_CONVERTED | TF_ATTR_TARGET_NOTCONVERTED => Style::TargetSelected,
                TF_ATTR_INPUT_ERROR => Style::Error,
                _ => Style::Raw,
            };
            clauses.push((
                covered.start - extent.start..covered.end - extent.start,
                style,
            ));
        }
    }
    Some(clauses)
}

fn composition_extent(range: &ITfRange) -> Result<Range<usize>> {
    let range: ITfRangeACP = range.cast()?;
    let mut start = 0i32;
    let mut length = 0i32;
    // SAFETY: Both outputs are initialized and writable for the live ACP range.
    unsafe { range.GetExtent(&mut start, &mut length)? };
    let end = start
        .checked_add(length)
        .ok_or_else(|| Error::from_hresult(TS_E_INVALIDPOS))?;
    acp_range(start, end)
}

fn screen_rect(hwnd: HWND, area: PhysicalRect) -> Result<RECT> {
    let mut origin = POINT {
        x: area.left,
        y: area.top,
    };
    let mut end = POINT {
        x: area.right,
        y: area.bottom,
    };
    // SAFETY: The two points are writable and hwnd identifies this store's client window.
    if unsafe {
        ClientToScreen(hwnd, &mut origin).as_bool() && ClientToScreen(hwnd, &mut end).as_bool()
    } {
        Ok(RECT {
            left: origin.x,
            top: origin.y,
            right: end.x,
            bottom: end.y,
        })
    } else {
        Err(Error::from_hresult(TS_E_NOLAYOUT))
    }
}

fn check_view(view: u32) -> Result<()> {
    (view == VIEW)
        .then_some(())
        .ok_or_else(|| Error::from_hresult(E_INVALIDARG))
}

fn acp_range(start: i32, end: i32) -> Result<Range<usize>> {
    if start < 0 || start > end {
        Err(Error::from_hresult(TS_E_INVALIDPOS))
    } else {
        Ok(start as usize..end as usize)
    }
}

fn abi_change(change: TextChange) -> TS_TEXTCHANGE {
    TS_TEXTCHANGE {
        acpStart: change.start as i32,
        acpOldEnd: change.old_end as i32,
        acpNewEnd: change.new_end as i32,
    }
}

impl From<StoreError> for Error {
    fn from(error: StoreError) -> Self {
        Self::from_hresult(match error {
            StoreError::NoLock => TS_E_NOLOCK,
            StoreError::InvalidPosition => TS_E_INVALIDPOS,
            StoreError::InvalidText => E_INVALIDARG,
        })
    }
}

#[cfg(test)]
mod tests;
