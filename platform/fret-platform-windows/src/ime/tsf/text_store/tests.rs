use std::cell::Cell;
use std::ptr;

use super::*;
use crate::ime::window::tests::TestWindow;

#[derive(Default)]
struct Calls {
    read_length: Cell<i32>,
    nested_sync: Cell<HRESULT>,
    nested_async: Cell<HRESULT>,
    layout_deferral: Cell<HRESULT>,
    writes: Cell<u32>,
    selections: Cell<u32>,
    revoke: RefCell<Option<(IUnknown, bool)>>,
}

#[implement(ITextStoreACPSink, Agile = false)]
struct TestSink {
    store: ITextStoreACP,
    calls: Rc<Calls>,
}

impl ITextStoreACPSink_Impl for TestSink_Impl {
    fn OnTextChange(&self, _: TEXT_STORE_TEXT_CHANGE_FLAGS, _: *const TS_TEXTCHANGE) -> Result<()> {
        let action = self.calls.revoke.borrow_mut().take();
        if let Some((sink, renew)) = action {
            // SAFETY: The callback and the original advice are on this test's apartment.
            unsafe {
                self.store.UnadviseSink(&sink)?;
                if renew {
                    self.store
                        .AdviseSink(&ITextStoreACPSink::IID, &sink, TS_AS_SEL_CHANGE)?;
                }
            }
        }
        Ok(())
    }

    fn OnSelectionChange(&self) -> Result<()> {
        self.calls.selections.set(self.calls.selections.get() + 1);
        Ok(())
    }

    fn OnLayoutChange(&self, _: TsLayoutCode, _: u32) -> Result<()> {
        // SAFETY: The advised store remains alive on the owning test thread.
        self.calls
            .layout_deferral
            .set(unsafe { self.store.RequestLock(TS_LF_READWRITE.0)? });
        Ok(())
    }

    fn OnStatusChange(&self, _: u32) -> Result<()> {
        Ok(())
    }

    fn OnAttrsChange(&self, _: i32, _: i32, _: u32, _: *const GUID) -> Result<()> {
        Ok(())
    }

    fn OnLockGranted(&self, flags: TEXT_STORE_LOCK_FLAGS) -> Result<()> {
        // SAFETY: This test callback is invoked by the store under its granted lock.
        unsafe {
            if flags == TS_LF_READ {
                self.calls.read_length.set(self.store.GetEndACP()?);
                self.calls
                    .nested_sync
                    .set(self.store.RequestLock(TS_LF_READWRITE.0 | TS_LF_SYNC)?);
                self.calls
                    .nested_async
                    .set(self.store.RequestLock(TS_LF_READWRITE.0)?);
            } else {
                let writes = self.calls.writes.get();
                self.calls.writes.set(writes + 1);
                self.store.SetText(0, 1, 3, &[0x4e2d])?;
            }
        }
        Ok(())
    }

    fn OnStartEditTransaction(&self) -> Result<()> {
        Ok(())
    }

    fn OnEndEditTransaction(&self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn ime_com_grant_can_reenter_and_defers_an_upgrade_to_the_host_boundary() {
    let window = TestWindow::new();
    let bridge = Rc::new(TextStoreBridge::new(window.0));
    assert!(bridge.publish("a😀b", [3, 1]));
    bridge.enable();
    assert_eq!(bridge.pop_event(), Some(Win32ImeEvent::Enabled));
    let store: ITextStoreACP = bridge.com_object().cast().unwrap();
    let calls = Rc::new(Calls::default());
    let advice: IUnknown = TestSink {
        store: store.clone(),
        calls: calls.clone(),
    }
    .into();
    // SAFETY: Both interfaces and the IID are live, with all calls made on the owner thread.
    unsafe {
        store
            .AdviseSink(&ITextStoreACPSink::IID, &advice, TS_AS_LAYOUT_CHANGE)
            .unwrap();
        assert_eq!(store.GetEndACP().unwrap_err().code(), TS_E_NOLOCK);
        assert_eq!(store.RequestLock(TS_LF_READ.0 | TS_LF_SYNC).unwrap(), S_OK);
    }
    assert_eq!(calls.read_length.get(), 4);
    assert_eq!(calls.nested_sync.get(), TS_E_SYNCHRONOUS);
    assert_eq!(calls.nested_async.get(), TS_S_ASYNC);
    assert_eq!(calls.writes.get(), 0);
    bridge.set_area(Some(PhysicalRect {
        left: 1,
        top: 1,
        right: 2,
        bottom: 20,
    }));
    assert_eq!(calls.layout_deferral.get(), TS_S_ASYNC);
    {
        let _busy = defer_ime_locks();
        bridge.flush_async_locks();
        assert_eq!(calls.writes.get(), 0);
    }
    bridge.flush_async_locks();
    assert_eq!(calls.writes.get(), 1);
    assert_eq!(
        bridge.pop_event(),
        Some(Win32ImeEvent::ReplaceRange {
            range: 1..3,
            text: "中".into(),
            selection: [2, 2],
        })
    );
    // SAFETY: This is the original sink advised on this thread.
    unsafe { store.UnadviseSink(&advice).unwrap() };
}

#[test]
fn ime_com_extents_use_screen_pixels_and_pending_layout_returns_no_layout() {
    let window = TestWindow::new();
    let bridge = Rc::new(TextStoreBridge::new(window.0));
    bridge.enable();
    let store: ITextStoreACP = bridge.com_object().cast().unwrap();
    let mut rect = RECT::default();
    let mut clipped = BOOL(1);
    let mut plain_count = 0;
    let mut run_count = 0;
    let mut next = -1;
    assert!(bridge.publish("a😀z", [1, 1]));
    assert_eq!(
        bridge
            .state
            .borrow_mut()
            .request_lock(LockAccess::Read, true, false),
        LockRequest::Granted
    );
    // SAFETY: The live view and all supplied output buffers belong to this calling thread.
    unsafe {
        assert_eq!(
            store
                .GetTextExt(VIEW, 1, 1, &mut rect, &mut clipped)
                .unwrap_err()
                .code(),
            TS_E_NOLAYOUT
        );
        let screen = store.GetScreenExt(VIEW).unwrap();
        bridge.set_area(Some(PhysicalRect {
            left: 21,
            top: 14,
            right: 22,
            bottom: 29,
        }));
        store
            .GetTextExt(VIEW, 1, 1, &mut rect, &mut clipped)
            .unwrap();
        assert_eq!(
            [
                rect.left - screen.left,
                rect.top - screen.top,
                rect.right - screen.left,
                rect.bottom - screen.top
            ],
            [21, 14, 22, 29]
        );
        assert!(!clipped.as_bool());
        // A successful caret query must not stand in for an unrelated range or hit.
        let point = POINT {
            x: screen.left + 60,
            y: screen.top + 40,
        };
        assert_eq!(
            store
                .GetTextExt(VIEW, 0, 4, &mut rect, &mut clipped)
                .unwrap_err()
                .code(),
            TS_E_NOLAYOUT
        );
        assert_eq!(
            store
                .GetACPFromPoint(VIEW, &point, GXFPF_NEAREST)
                .unwrap_err()
                .code(),
            TS_E_NOLAYOUT
        );
        bridge.measure_layout(|query| match query {
            LayoutQuery::Range([0, 4]) => Some(Measurement::Bounds(
                PhysicalRect {
                    left: 2,
                    top: 10,
                    right: 70,
                    bottom: 50,
                },
                true,
            )),
            LayoutQuery::Point {
                client: [60, 40],
                nearest: true,
            } => Some(Measurement::Index(Some(3))),
            _ => None,
        });
        store
            .GetTextExt(VIEW, 0, 4, &mut rect, &mut clipped)
            .unwrap();
        assert!(clipped.as_bool());
        assert_eq!((rect.left - screen.left, rect.bottom - screen.top), (2, 50));
        assert_eq!(
            store.GetACPFromPoint(VIEW, &point, GXFPF_NEAREST).unwrap(),
            3
        );
        bridge.set_area(None);
        assert_eq!(
            store
                .GetTextExt(VIEW, 0, 4, &mut rect, &mut clipped)
                .unwrap_err()
                .code(),
            TS_E_NOLAYOUT
        );
        let mut unit = [0u16; 1];
        let mut run = [TS_RUNINFO::default(); 1];
        store
            .GetText(
                1,
                -1,
                &mut unit,
                &mut plain_count,
                &mut run,
                &mut run_count,
                &mut next,
            )
            .unwrap();
        assert_eq!((unit[0], plain_count, run_count, next), (0xd83d, 1, 1, 2));
        store
            .GetText(
                2,
                -1,
                &mut unit,
                &mut plain_count,
                &mut [],
                ptr::null_mut(),
                &mut next,
            )
            .unwrap();
        assert_eq!((unit[0], next), (0xde00, 3));
    }
    bridge.state.borrow_mut().finish_lock();
}

#[test]
fn ime_reentrant_unadvise_and_readvise_stop_the_old_notification_batch() {
    for renew in [false, true] {
        let window = TestWindow::new();
        let bridge = Rc::new(TextStoreBridge::new(window.0));
        bridge.enable();
        let store: ITextStoreACP = bridge.com_object().cast().unwrap();
        let calls = Rc::new(Calls::default());
        let sink: IUnknown = TestSink {
            store: store.clone(),
            calls: calls.clone(),
        }
        .into();
        *calls.revoke.borrow_mut() = Some((sink.clone(), renew));
        // SAFETY: Both interfaces belong to the calling test apartment.
        unsafe {
            store
                .AdviseSink(
                    &ITextStoreACPSink::IID,
                    &sink,
                    TS_AS_TEXT_CHANGE | TS_AS_SEL_CHANGE,
                )
                .unwrap();
        }
        assert!(bridge.publish("abc", [1, 1]));
        assert!(calls.revoke.borrow().is_none());
        assert_eq!(calls.selections.get(), 0);
        assert!(bridge.publish("abc", [2, 2]));
        assert_eq!(calls.selections.get(), u32::from(renew));
    }
}
