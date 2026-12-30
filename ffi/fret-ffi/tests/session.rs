use std::{
    alloc::{self, Layout},
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_ffi::*;

const SOURCE: &str = r#"@fret(1)
extern title: String = "host.title"
action probe(String) = "test.probe"
action exact(u64) = "test.exact"
action empty() = "test.empty"
action nullable(String?) = "test.nullable"

export component Main() {
    out ready: Bool = true
    col {
        button &target(w: 40px, h: 25px, bg: #38afca, a11y_label: "Telemetry target") {
            on click => {
                emit probe(title)
                emit exact(18446744073709551615u64)
                emit empty()
                emit nullable(null)
            }
        }
    }
}
"#;

const EDIT_SOURCE: &str = r#"@fret(1)
extern amount: Number? = "host.amount"

component Scrub(inout value: Number?) wraps headless::DragNumber {
    row(
        value <=> value,
        allow_empty: true,
        relative: true,
        soft_min: -100,
        soft_max: 100,
        step: 1,
        drag_speed: 1,
    ) {
        row(w: 120px, h: 25px, bg: #dae5f2) @wire(headless::DragNumber::Handle) as part handle
        text_input(w: 120px, h: 25px) @wire(headless::DragNumber::Input) as part input
    }
}

export component Main() {
    col {
        button &target(w: 40px, h: 25px, bg: #38afca, a11y_label: "Telemetry target")
        Scrub(value <=> amount)
    }
}
"#;

struct Asset {
    bytes: Vec<u8>,
    host_schema_hash: [u8; 16],
    externs: Vec<FretBytes>,
    actions: Vec<FretBytes>,
}

impl Asset {
    fn compile() -> Self {
        Self::compile_source(
            SOURCE,
            &["host.title"],
            &["test.probe", "test.exact", "test.empty", "test.nullable"],
        )
    }

    fn compile_source(source: &str, externs: &[&'static str], actions: &[&'static str]) -> Self {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "fret.toml",
            "[package]\nname = 'ffi_test'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
        );
        fs.insert_text("src/main.fret", source);
        let output = compile_package(&fs, "", None, &CompileOptions::default());
        Self {
            bytes: output
                .fretb
                .unwrap_or_else(|| panic!("{:#?}", output.diagnostics)),
            host_schema_hash: output.abi_snapshot.unwrap().host_schema_hash,
            externs: externs.iter().map(|name| text(name)).collect(),
            actions: actions.iter().map(|name| text(name)).collect(),
        }
    }

    fn desc(&self) -> FretAssetDesc {
        FretAssetDesc {
            bytes: FretBytes::of(&self.bytes),
            host_schema_hash: self.host_schema_hash,
            externs: FretNameList {
                names: self.externs.as_ptr(),
                count: self.externs.len(),
            },
            actions: FretNameList {
                names: self.actions.as_ptr(),
                count: self.actions.len(),
            },
            ..Default::default()
        }
    }
}

struct Host {
    pool: Box<FretContextPool>,
    context: FretContextHandle,
    session: FretSessionHandle,
}

#[test]
fn finds_ordinary_keys_across_a_wide_tree() {
    use std::{collections::HashSet, fmt::Write};

    let mut source = String::from("@fret(1)\nexport component Main() { col {\n");
    let keys: Vec<_> = (0..256).map(|index| format!("ordinary-{index}")).collect();
    for key in &keys {
        writeln!(source, "frame(key: \"{key}\")").unwrap();
    }
    source.push_str("} }\n");
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(
        host.load(&Asset::compile_source(&source, &[], &[])),
        FRET_OK
    );
    let mut handles = HashSet::new();
    let found: Vec<_> = keys
        .iter()
        .map(|key| {
            let handle = host.find(key);
            assert!(handles.insert(handle.id));
            handle
        })
        .collect();
    for (key, expected) in keys.iter().zip(found).rev() {
        assert_eq!(host.find(key), expected);
    }
}

impl Host {
    fn new(desc: FretSessionDesc) -> Self {
        Self::with_context(desc, FretContextDesc::default())
    }

    fn with_context(desc: FretSessionDesc, context_desc: FretContextDesc) -> Self {
        let mut pool = Box::<FretContextPool>::default();
        let mut context = FretContextHandle::default();
        let mut session = FretSessionHandle::default();
        // SAFETY: Calls use the same stable pool, readable descriptors and exclusive outputs.
        unsafe {
            assert_eq!(
                fret_context_create(&mut *pool, &context_desc, &mut context),
                FRET_OK
            );
            assert_eq!(
                fret_session_create(&mut *pool, context, &desc, &mut session),
                FRET_OK
            );
        }
        Self {
            pool,
            context,
            session,
        }
    }

    fn load(&mut self, asset: &Asset) -> FretStatus {
        self.load_desc(&asset.desc())
    }

    fn load_desc(&mut self, desc: &FretAssetDesc) -> FretStatus {
        unsafe { fret_session_load_fretb(&mut *self.pool, self.context, self.session, desc) }
    }

    fn frame(&mut self) -> FretRenderPacket {
        self.try_frame(FretFrameDesc::default()).unwrap()
    }

    fn try_frame(&mut self, desc: FretFrameDesc) -> Result<FretRenderPacket, FretStatus> {
        let mut packet = FretRenderPacket::default();
        let status = unsafe {
            fret_session_frame(
                &mut *self.pool,
                self.context,
                self.session,
                &desc,
                &mut packet,
            )
        };
        (status == FRET_OK).then_some(packet).ok_or(status)
    }

    fn find(&mut self, key: &str) -> FretNodeHandle {
        let mut node = FretNodeHandle::default();
        unsafe {
            assert_eq!(
                fret_session_find_node(
                    &mut *self.pool,
                    self.context,
                    self.session,
                    text(key),
                    &mut node
                ),
                FRET_OK,
                "expected a live node for {key:?}"
            );
        }
        node
    }

    fn hit(&mut self, x: f32, y: f32) -> FretNodeHandle {
        let mut node = FretNodeHandle::default();
        unsafe {
            assert_eq!(
                fret_session_hit_test(&mut *self.pool, self.context, self.session, x, y, &mut node),
                FRET_OK
            );
        }
        node
    }

    fn ingress(&mut self) -> *const FretTelemetryIngress {
        let mut ingress = ptr::null();
        unsafe {
            assert_eq!(
                fret_session_telemetry(&mut *self.pool, self.context, self.session, &mut ingress),
                FRET_OK
            );
        }
        ingress
    }

    fn bind(&mut self, node: FretNodeHandle) {
        unsafe {
            assert_eq!(
                fret_session_bind_telemetry(&mut *self.pool, self.context, self.session, 0, node),
                FRET_OK
            );
        }
    }

    fn tick(&mut self) -> u32 {
        let mut mask = 0;
        unsafe {
            assert_eq!(
                fret_session_tick_telemetry(&mut *self.pool, self.context, self.session, &mut mask),
                FRET_OK
            );
        }
        mask
    }

    fn intern(&mut self, s: &str) -> FretSymbolId {
        self.try_intern(s).unwrap()
    }

    fn try_intern(&mut self, s: &str) -> Result<FretSymbolId, FretStatus> {
        let mut id = FretSymbolId::default();
        let status = unsafe {
            fret_session_intern(
                &mut *self.pool,
                self.context,
                self.session,
                text(s),
                &mut id,
            )
        };
        (status == FRET_OK).then_some(id).ok_or(status)
    }

    fn patch(&mut self, tape: &[u8]) -> FretStatus {
        unsafe {
            fret_session_apply_patch(
                &mut *self.pool,
                self.context,
                self.session,
                FretBytes::of(tape),
            )
        }
    }

    fn pointer(&mut self, phase: u32, x: f32, y: f32, dx: f32) -> FretStatus {
        let mut consumed = 0;
        unsafe {
            fret_session_pointer(
                &mut *self.pool,
                self.context,
                self.session,
                phase,
                x,
                y,
                dx,
                0.0,
                &mut consumed,
            )
        }
    }

    fn actions(&mut self) -> (Vec<FretActionPod>, Vec<u8>) {
        let mut frame = FretActionFrame::default();
        unsafe {
            assert_eq!(
                fret_session_take_actions(&mut *self.pool, self.context, self.session, &mut frame),
                FRET_OK
            );
            let list = if frame.count == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(frame.actions, frame.count).to_vec()
            };
            (list, frame.action_str_tape.read().unwrap().to_vec())
        }
    }

    fn alerts(&mut self) -> Vec<(u32, String)> {
        let mut alerts = FretA11yAlerts::default();
        unsafe {
            assert_eq!(
                fret_session_pull_a11y(&mut *self.pool, self.context, self.session, &mut alerts),
                FRET_OK
            );
            if alerts.count == 0 {
                return Vec::new();
            }
            std::slice::from_raw_parts(alerts.alerts, alerts.count)
                .iter()
                .map(|alert| {
                    (
                        alert.kind,
                        String::from_utf8(alert.text.read().unwrap().to_vec()).unwrap(),
                    )
                })
                .collect()
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // SAFETY: A producer is always joined before Host leaves scope.
        unsafe { assert_eq!(fret_context_destroy(&mut *self.pool, self.context), FRET_OK) };
    }
}

fn text(s: &str) -> FretBytes {
    FretBytes::of(s.as_bytes())
}

fn bytes(tape: &[u8], range: FretTapeRange) -> &[u8] {
    let start = range.offset as usize;
    &tape[start..start + range.len as usize]
}

fn record(tape: &mut Vec<u8>, kind: u16, path: FretSymbolId, value: &[u8]) {
    tape.extend_from_slice(&kind.to_le_bytes());
    tape.extend_from_slice(&0u16.to_le_bytes());
    tape.extend_from_slice(&(4 + value.len() as u32).to_le_bytes());
    tape.extend_from_slice(&path.id.to_le_bytes());
    tape.extend_from_slice(value);
}

#[test]
fn resized_frame_uses_current_width_and_decoupled_hud_scale_in_layout_and_events() {
    let asset = Asset::compile_source(
        r#"@fret(1)
action width(Length)
action density(Number)
export component Main() {
    col(w: 100vw, h: 100vh, hit: .opaque) {
        hold_button(hold_duration: 50ms) {
            row &probe(w: $view.w - 20px, h: 20dp) @wire(headless::HoldButton::Trigger) as export part trigger {
                on press => {
                    emit width($view.w)
                    emit density($view.hud_scale)
                }
            }
        }
    }
}
"#,
        &[],
        &["width", "density"],
    );
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&asset), FRET_OK);
    host.frame();
    let probe = host.find("probe");
    assert_eq!(host.hit(600.0, 10.0), probe);
    assert_ne!(host.hit(10.0, 30.0), probe);
    assert_eq!(host.pointer(FRET_POINTER_DOWN, 10.0, 10.0, 0.0), FRET_OK);
    assert!(host.actions().0.is_empty());

    host.try_frame(FretFrameDesc {
        width: 320.0,
        height: 200.0,
        scale: 2.0,
        delta_seconds: 0.06,
        monotonic_ns: 60_000_000,
        ..Default::default()
    })
    .unwrap();
    // Display DPI scale updates raster density without double-scaling logical dp layout.
    assert_eq!(host.hit(299.0, 10.0), probe);
    assert_ne!(host.hit(299.0, 30.0), probe);
    assert_ne!(host.hit(301.0, 10.0), probe);
    let (actions, tape) = host.actions();
    let [width, density] = actions.as_slice() else {
        panic!("expected two measurements: {actions:?}");
    };
    assert_eq!(bytes(&tape, width.name), b"width");
    assert_eq!(width.payload.kind, FRET_VALUE_LENGTH);
    let mut encoded_width = vec![FRET_VALUE_LENGTH as u8, 1, 0];
    encoded_width.extend(320.0f32.to_le_bytes());
    assert_eq!(bytes(&tape, width.payload.bytes), encoded_width);
    assert_eq!(bytes(&tape, density.name), b"density");
    assert_eq!(density.payload.kind, FRET_VALUE_F64);
    assert_eq!(f64::from_bits(density.payload.bits), 1.0);
}

#[test]
fn rejected_projection_and_action_allocation_retry_the_whole_batch_once() {
    let asset = Asset::compile_source(
        r#"@fret(1)
extern recover: Bool = "host.recover"
action changed(Bool)
action notice(String)
export component Main() {
    state checked: Bool = false
    state rows: List<Int> = [1]
    col {
        switch(value <=> checked) {
            row &toggle(w: 80px, h: 25px) @wire(headless::Switch::Trigger) as export part trigger {
                on click => {
                    set rows = [1, 2, 3]
                    emit changed(checked)
                    emit notice("The switch changed")
                }
            }
        }
        if !recover {
            for group in [0] key group {
                for item in rows key item @bounded(max: 2) { row(h: 4px) }
            }
        }
    }
}
"#,
        &["host.recover"],
        &["changed", "notice"],
    );
    let mut tracked = Allocations::default();
    let mut host = Host::with_context(
        FretSessionDesc {
            action_str_capacity: 16,
            ..Default::default()
        },
        FretContextDesc {
            allocator: FretAllocator {
                alloc_fn: Some(tracked_allocate),
                realloc_fn: Some(tracked_grow),
                free_fn: Some(tracked_free),
                user_data: ptr::from_mut(&mut tracked).cast(),
            },
            ..Default::default()
        },
    );
    assert_eq!(host.load(&asset), FRET_OK);
    let recover = host.intern("host.recover");
    let mut patch = Vec::new();
    record(&mut patch, FRET_PATCH_BOOL, recover, &[0]);
    assert_eq!(host.patch(&patch), FRET_OK);
    host.frame();
    assert!(
        host.actions()
            .0
            .iter()
            .all(|action| action.kind == FRET_ACTION_PATCH_RESULT)
    );
    assert_eq!(host.pointer(FRET_POINTER_DOWN, 10.0, 10.0, 0.0), FRET_OK);
    assert_eq!(
        host.pointer(FRET_POINTER_UP, 10.0, 10.0, 0.0),
        FRET_ERR_REJECTED
    );
    assert!(matches!(
        host.try_frame(FretFrameDesc::default()),
        Err(FRET_ERR_REJECTED)
    ));
    assert!(host.actions().0.is_empty());

    patch.clear();
    record(&mut patch, FRET_PATCH_BOOL, recover, &[1]);
    assert_eq!(host.patch(&patch), FRET_OK);
    // Both action names fit. Recording the second action's payload requires growth.
    tracked.reject_byte_growth = true;
    assert!(matches!(
        host.try_frame(FretFrameDesc::default()),
        Err(FRET_ERR_OUT_OF_MEMORY)
    ));
    let (actions, tape) = host.actions();
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert_eq!(actions[0].kind, FRET_ACTION_PATCH_RESULT);
    assert_eq!(actions[0].status, FRET_OK);
    assert!(tape.is_empty());

    tracked.reject_byte_growth = false;
    host.frame();
    let (actions, tape) = host.actions();
    let [changed, notice, settlement] = actions.as_slice() else {
        panic!("expected two actions and one local receipt: {actions:?}");
    };
    assert_eq!(changed.kind, FRET_ACTION_TRIGGER);
    assert_eq!(bytes(&tape, changed.name), b"changed");
    assert_eq!(changed.payload.kind, FRET_VALUE_BOOL);
    assert_eq!(notice.kind, FRET_ACTION_TRIGGER);
    assert_eq!(bytes(&tape, notice.name), b"notice");
    assert_eq!(notice.payload.kind, FRET_VALUE_UTF8);
    assert_eq!(bytes(&tape, notice.payload.bytes), b"The switch changed");
    assert_eq!(settlement.kind, FRET_ACTION_SETTLEMENT);
    assert_eq!(settlement.status, FRET_OK);
    assert_ne!(settlement.tx, 0);
    assert_ne!(settlement.revision, 0);
    host.frame();
    assert!(host.actions().0.is_empty());

    assert_eq!(host.pointer(FRET_POINTER_DOWN, 10.0, 10.0, 0.0), FRET_OK);
    assert_eq!(host.pointer(FRET_POINTER_UP, 10.0, 10.0, 0.0), FRET_OK);
    let (next, _) = host.actions();
    let [next_changed, _, next_settlement] = next.as_slice() else {
        panic!("expected the switch to open a fresh edit: {next:?}");
    };
    assert_eq!(next_changed.payload.kind, FRET_VALUE_BOOL);
    assert_ne!(next_changed.payload.bits, changed.payload.bits);
    assert_eq!(next_settlement.kind, FRET_ACTION_SETTLEMENT);
    assert_eq!(next_settlement.status, FRET_OK);
    assert_ne!(next_settlement.tx, settlement.tx);
    assert!(next_settlement.revision > settlement.revision);
    drop(host);
    assert_eq!(tracked.live_bytes, 0);
}

#[test]
fn numeric_patch_receipts_preserve_signed_zero_and_reject_nan() {
    let asset = Asset::compile_source(EDIT_SOURCE, &["host.amount"], &[]);
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&asset), FRET_OK);
    let path = host.intern("host.amount");
    let mut tape = Vec::new();
    for value in [0.0_f64, -0.0, -0.0, 0.0, 0.0] {
        record(&mut tape, FRET_PATCH_F64, path, &value.to_le_bytes());
    }
    assert_eq!(host.patch(&tape), FRET_OK);
    let (receipts, _) = host.actions();
    assert_eq!(receipts.len(), 5);
    let initial = receipts[0].revision;
    for (receipt, delta) in receipts.iter().zip([0, 1, 1, 2, 2]) {
        assert_eq!(receipt.kind, FRET_ACTION_PATCH_RESULT);
        assert_eq!(receipt.status, FRET_OK);
        assert_eq!(receipt.revision, initial + delta);
    }

    tape.clear();
    record(&mut tape, FRET_PATCH_F64, path, &(-0.0_f64).to_le_bytes());
    record(&mut tape, FRET_PATCH_F64, path, &f64::NAN.to_le_bytes());
    assert_eq!(host.patch(&tape), FRET_ERR_INVALID_ARGUMENT);
    assert!(host.actions().0.is_empty());
    tape.clear();
    record(&mut tape, FRET_PATCH_F64, path, &0.0_f64.to_le_bytes());
    assert_eq!(host.patch(&tape), FRET_OK);
    let (receipts, _) = host.actions();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].status, FRET_OK);
    assert_eq!(receipts[0].revision, initial + 2);
}

#[test]
fn null_patches_validate_uninitialized_extern_contracts() {
    let asset = Asset::compile_source(
        r#"@fret(1)
extern title: String = "host.title"
extern note: String? = "host.note"
export component Main() { col { text(title); text(note ?? "") } }
"#,
        &["host.title", "host.note"],
        &[],
    );
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&asset), FRET_OK);
    let mut tape = Vec::new();
    record(&mut tape, FRET_PATCH_NULL, host.intern("host.title"), &[]);
    record(&mut tape, FRET_PATCH_NULL, host.intern("host.note"), &[]);
    assert_eq!(host.patch(&tape), FRET_OK);
    let (receipts, _) = host.actions();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0].kind, FRET_ACTION_PATCH_RESULT);
    assert_eq!(receipts[0].status, FRET_ERR_REJECTED);
    assert_eq!(receipts[1].kind, FRET_ACTION_PATCH_RESULT);
    assert_eq!(receipts[1].status, FRET_OK);
}

unsafe fn sample(ingress: *const FretTelemetryIngress, x: f32, y: f32) -> FretStatus {
    let mut write = ptr::null_mut();
    // SAFETY: The single producer owns both calls and initializes every lane while reserved.
    unsafe {
        let status = fret_telemetry_begin_write(ingress, &mut write);
        if status != FRET_OK {
            return status;
        }
        let mut frame = FretTelemetryBuffer::default();
        frame.translation[0] = [x, y];
        write.write(frame);
        fret_telemetry_publish(ingress)
    }
}

#[test]
fn default_chains_and_generational_reuse() {
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(fret_abi_version(), FRET_ABI_VERSION);
    assert_eq!(host.frame().target_extent, [640, 480]);
    let ext = FretSessionLimits {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_SESSION_LIMITS,
            next_in_chain: ptr::null(),
        },
        max_asset_bytes: 8,
        max_virtual_rows: 2,
    };
    let desc = FretSessionDesc {
        next_in_chain: &ext.chain,
        ..Default::default()
    };
    let old_session = host.session;
    let old_context = host.context;
    unsafe {
        assert_eq!(
            fret_session_destroy(&mut *host.pool, host.context, old_session),
            FRET_OK
        );
        assert_eq!(
            fret_session_destroy(&mut *host.pool, host.context, old_session),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(
            fret_session_create(&mut *host.pool, host.context, &desc, &mut host.session),
            FRET_OK
        );
        assert_eq!(old_session.id as u32, host.session.id as u32);
        assert_ne!(old_session, host.session);
        let asset = FretAssetDesc {
            bytes: FretBytes::of(&[0; 9]),
            ..Default::default()
        };
        assert_eq!(
            fret_session_load_fretb(&mut *host.pool, host.context, host.session, &asset),
            FRET_ERR_CAPACITY
        );
        let mut packet = FretRenderPacket::default();
        assert_eq!(
            fret_session_frame(
                &mut *host.pool,
                host.context,
                old_session,
                ptr::null(),
                &mut packet
            ),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(
            fret_session_frame(
                &mut *host.pool,
                host.context,
                FretSessionHandle::default(),
                ptr::null(),
                &mut packet
            ),
            FRET_ERR_STALE_HANDLE
        );
        let unknown = FretChainedStruct {
            s_type: 123,
            next_in_chain: ptr::null(),
        };
        let bad = FretFrameDesc {
            next_in_chain: &unknown,
            ..Default::default()
        };
        assert_eq!(
            fret_session_frame(
                &mut *host.pool,
                host.context,
                host.session,
                &bad,
                &mut packet
            ),
            FRET_ERR_UNSUPPORTED
        );
        assert_eq!(fret_context_destroy(&mut *host.pool, host.context), FRET_OK);
        assert_eq!(
            fret_context_create(&mut *host.pool, ptr::null(), &mut host.context),
            FRET_OK
        );
        assert_ne!(old_context, host.context);
        assert_eq!(
            fret_session_create(&mut *host.pool, old_context, ptr::null(), &mut host.session),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(
            fret_session_create(
                &mut *host.pool,
                host.context,
                ptr::null(),
                &mut host.session
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_frame(
                &mut *host.pool,
                host.context,
                old_session,
                ptr::null(),
                &mut packet
            ),
            FRET_ERR_STALE_HANDLE
        );
    }
}

#[test]
fn unloading_a_mount_retires_its_node_handles_after_remount() {
    let mut host = Host::new(FretSessionDesc::default());
    let asset = Asset::compile();
    assert_eq!(host.load(&asset), FRET_OK);
    host.frame();
    let old_node = host.find("target");
    // SAFETY: The pool is exclusive and there is no outstanding telemetry producer.
    unsafe {
        assert_eq!(
            fret_session_unload_fretb(&mut *host.pool, host.context, host.session),
            FRET_OK
        );
        assert_eq!(
            fret_session_unload_fretb(&mut *host.pool, host.context, host.session),
            FRET_ERR_NOT_FOUND
        );
        assert_eq!(
            fret_session_bind_telemetry(&mut *host.pool, host.context, host.session, 0, old_node),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(
            fret_session_focus(&mut *host.pool, host.context, host.session, old_node),
            FRET_ERR_STALE_HANDLE
        );
    }
    assert_eq!(host.load(&asset), FRET_OK);
    assert_eq!(
        host.pointer(FRET_POINTER_DOWN, 10.0, 10.0, 0.0),
        FRET_ERR_BUSY
    );
    host.frame();
    let new_node = host.find("target");
    assert_eq!(old_node.id as u32, new_node.id as u32);
    assert_ne!(old_node, new_node);
    // SAFETY: Both lookups use the same exclusive pool and live session.
    unsafe {
        assert_eq!(
            fret_session_resume(&mut *host.pool, host.context, host.session),
            FRET_OK
        );
        assert_eq!(
            fret_session_focus(&mut *host.pool, host.context, host.session, old_node),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(
            fret_session_focus(&mut *host.pool, host.context, host.session, new_node),
            FRET_OK
        );
    }
}

#[test]
fn v1_load_checks_the_entry_port_hash_and_uses_the_host_direction() {
    let asset = Asset::compile();
    let changed = Asset::compile_source(
        &SOURCE.replace("    out ready: Bool = true\n", ""),
        &["host.title"],
        &["test.probe", "test.exact", "test.empty", "test.nullable"],
    );
    assert_ne!(asset.host_schema_hash, changed.host_schema_hash);
    let mut host = Host::new(FretSessionDesc {
        direction: FRET_DIRECTION_RTL,
        ..Default::default()
    });
    assert_eq!(
        host.load_desc(&FretAssetDesc {
            host_schema_hash: changed.host_schema_hash,
            ..asset.desc()
        }),
        FRET_ERR_ASSET
    );
    let mut mismatched_bus = changed.bytes;
    mismatched_bus[16..32].copy_from_slice(&asset.host_schema_hash);
    let digest = fret_loader::blake3_128_domain(
        fret_loader::DOMAIN_CONTENT,
        &mismatched_bus[..fret_loader::FRETB_DIGEST_OFFSET],
        &mismatched_bus[fret_loader::FRETB_HEADER_LEN..],
    );
    mismatched_bus[fret_loader::FRETB_DIGEST_OFFSET..fret_loader::FRETB_HEADER_LEN]
        .copy_from_slice(&digest);
    // The envelope matches the host. Only decoding the embedded bus reveals the mismatch.
    fret_loader::verify_fretb_envelope(
        &mismatched_bus,
        Some(asset.host_schema_hash),
        &fret_loader::MountProfile::default(),
        fret_loader::blake3_128_domain,
        |_, _| false,
    )
    .expect("resealed envelope must reach HostBus verification");
    assert_eq!(
        host.load_desc(&FretAssetDesc {
            bytes: FretBytes::of(&mismatched_bus),
            ..asset.desc()
        }),
        FRET_ERR_ASSET
    );
    let mut wrong_revision = asset.bytes.clone();
    wrong_revision[6] = 0;
    assert_eq!(
        host.load_desc(&FretAssetDesc {
            bytes: FretBytes::of(&wrong_revision),
            ..asset.desc()
        }),
        FRET_ERR_ASSET
    );
    assert_eq!(host.load(&asset), FRET_OK);
    host.frame();
    let target = host.find("target");
    assert_eq!(host.hit(630.0, 10.0), target);
    assert_ne!(host.hit(10.0, 10.0), target);
}

#[test]
fn two_cases_of_thirty_two_isolated_sessions() {
    let mut one_pool = Host::new(FretSessionDesc::default());
    let handles: Vec<_> = (0..32)
        .map(|n| {
            let mut handle = FretSessionHandle::default();
            let desc = FretSessionDesc {
                width: 128.0 + n as f32,
                height: 100.0,
                ..Default::default()
            };
            unsafe {
                assert_eq!(
                    fret_session_create(&mut *one_pool.pool, one_pool.context, &desc, &mut handle),
                    FRET_OK
                );
            }
            handle
        })
        .collect();
    for (n, handle) in handles.into_iter().enumerate().rev() {
        let mut packet = FretRenderPacket::default();
        unsafe {
            assert_eq!(
                fret_session_frame(
                    &mut *one_pool.pool,
                    one_pool.context,
                    handle,
                    ptr::null(),
                    &mut packet
                ),
                FRET_OK
            );
        }
        assert_eq!(packet.target_extent, [128 + n as u32, 100]);
    }
    let ready = std::sync::Barrier::new(32);
    thread::scope(|threads| {
        for n in 0..32 {
            let ready = &ready;
            threads.spawn(move || {
                let mut host = Host::new(FretSessionDesc {
                    width: 128.0 + n as f32,
                    height: 100.0,
                    ..Default::default()
                });
                ready.wait();
                assert_eq!(host.frame().target_extent, [128 + n, 100]);
                assert!(host.actions().0.is_empty());
            });
        }
    });
}

#[derive(Default)]
struct Allocations {
    allocate: usize,
    reallocate: usize,
    free: usize,
    live_bytes: usize,
    reject_after: Option<usize>,
    reject_growth: bool,
    reject_byte_growth: bool,
    misalign: bool,
}

unsafe extern "C" fn tracked_allocate(
    state: *mut c_void,
    size: usize,
    align: usize,
) -> *mut c_void {
    let state = unsafe { &mut *state.cast::<Allocations>() };
    if state.reject_growth
        || state.reject_after == Some(state.allocate)
        || state.reject_byte_growth && align == 1
    {
        return ptr::null_mut();
    }
    let offset = usize::from(state.misalign && align > 1);
    let result = unsafe { alloc::alloc(Layout::from_size_align(size + offset, align).unwrap()) };
    if !result.is_null() {
        state.allocate += 1;
        state.live_bytes += size;
        return unsafe { result.add(offset).cast() };
    }
    result.cast()
}

unsafe extern "C" fn tracked_grow(
    state: *mut c_void,
    p: *mut c_void,
    old: usize,
    new: usize,
    align: usize,
) -> *mut c_void {
    let tracking = unsafe { &mut *state.cast::<Allocations>() };
    if tracking.reject_growth || tracking.reject_byte_growth && align == 1 {
        return ptr::null_mut();
    }
    if tracking.misalign && align > 1 {
        let replacement = unsafe { tracked_allocate(state, new, align) };
        if !replacement.is_null() {
            unsafe {
                ptr::copy_nonoverlapping(p.cast::<u8>(), replacement.cast::<u8>(), old);
                tracked_free(state, p, old, align);
            }
        }
        return replacement;
    }
    let result =
        unsafe { alloc::realloc(p.cast(), Layout::from_size_align(old, align).unwrap(), new) };
    if !result.is_null() {
        tracking.reallocate += 1;
        tracking.live_bytes += new - old;
    }
    result.cast()
}

unsafe extern "C" fn tracked_free(state: *mut c_void, p: *mut c_void, size: usize, align: usize) {
    let state = unsafe { &mut *state.cast::<Allocations>() };
    state.free += 1;
    state.live_bytes -= size;
    let offset = usize::from(!(p as usize).is_multiple_of(align));
    unsafe {
        alloc::dealloc(
            p.cast::<u8>().sub(offset),
            Layout::from_size_align(size + offset, align).unwrap(),
        )
    };
}

#[test]
fn misaligned_symbol_growth_preserves_ids_and_pending_host_edit() {
    let mut tracked = Allocations::default();
    let mut host = Host::with_context(
        FretSessionDesc::default(),
        FretContextDesc {
            allocator: FretAllocator {
                alloc_fn: Some(tracked_allocate),
                realloc_fn: Some(tracked_grow),
                free_fn: Some(tracked_free),
                user_data: ptr::from_mut(&mut tracked).cast(),
            },
            ..Default::default()
        },
    );
    let asset = Asset::compile_source(EDIT_SOURCE, &["host.amount"], &[]);
    assert_eq!(host.load(&asset), FRET_OK);
    let names = ["host.amount", "second", "third", "fourth"];
    let ids = names.map(|name| host.intern(name));
    let mut patch = Vec::new();
    record(&mut patch, FRET_PATCH_F64, ids[0], &24.0f64.to_le_bytes());
    assert_eq!(host.patch(&patch), FRET_OK);
    host.frame();
    for (phase, x, dx) in [
        (FRET_POINTER_DOWN, 10.0, 0.0),
        (FRET_POINTER_MOVE, 30.0, 20.0),
        (FRET_POINTER_UP, 30.0, 0.0),
    ] {
        assert_eq!(host.pointer(phase, x, 37.0, dx), FRET_OK);
    }

    tracked.misalign = true;
    assert_eq!(
        host.try_intern("new symbol"),
        Err(FRET_ERR_INVALID_ARGUMENT)
    );
    tracked.misalign = false;
    let new = host.intern("new symbol");
    assert_eq!(new.id, 5);
    assert_eq!(names.map(|name| host.intern(name)), ids);
    let (actions, tape) = host.actions();
    let commit = actions
        .iter()
        .find(|action| action.phase == FRET_PHASE_COMMIT)
        .unwrap();
    assert_eq!(bytes(&tape, commit.name), b"host.amount");

    patch.clear();
    record(&mut patch, FRET_PATCH_F64, ids[0], &44.0f64.to_le_bytes());
    assert_eq!(host.patch(&patch), FRET_OK);
    let accept = |host: &mut Host| unsafe {
        fret_session_settle_edit(
            &mut *host.pool,
            host.context,
            host.session,
            commit.tx,
            1,
            text(""),
        )
    };
    assert_eq!(accept(&mut host), FRET_OK);
    let (actions, _) = host.actions();
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0].kind, FRET_ACTION_PATCH_RESULT);
    assert_eq!(actions[0].status, FRET_OK);
    assert_eq!(actions[1].kind, FRET_ACTION_SETTLEMENT);
    assert_eq!(actions[1].status, FRET_OK);
    assert_eq!(actions[1].tx, commit.tx);
    assert_eq!(accept(&mut host), FRET_ERR_STALE_HANDLE);
    drop(host);
    assert_eq!(tracked.live_bytes, 0);
}

#[test]
fn allocator_owns_boundary_storage_and_failed_growth_keeps_live_symbols() {
    let mut tracked = Allocations::default();
    let mut pool = FretContextPool::default();
    let mut context = FretContextHandle::default();
    let mut session = FretSessionHandle::default();
    let mut symbol = FretSymbolId::default();
    let allocator = FretAllocator {
        alloc_fn: Some(tracked_allocate),
        realloc_fn: Some(tracked_grow),
        free_fn: Some(tracked_free),
        user_data: ptr::from_mut(&mut tracked).cast(),
    };
    let desc = FretContextDesc {
        allocator,
        ..Default::default()
    };
    unsafe {
        let incomplete = FretContextDesc {
            allocator: FretAllocator {
                free_fn: None,
                ..allocator
            },
            ..Default::default()
        };
        assert_eq!(
            fret_context_create(&mut pool, &incomplete, &mut context),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(fret_context_create(&mut pool, &desc, &mut context), FRET_OK);
        assert_eq!(
            fret_session_create(&mut pool, context, ptr::null(), &mut session),
            FRET_OK
        );
        // Let the entry storage allocate, then fail the initial reverse index allocation.
        tracked.reject_after = Some(tracked.allocate + 1);
        assert_eq!(
            fret_session_intern(&mut pool, context, session, text("first"), &mut symbol),
            FRET_ERR_OUT_OF_MEMORY
        );
        assert_eq!(tracked.reject_after, Some(tracked.allocate));
        tracked.reject_after = None;
        assert_eq!(
            fret_session_intern(&mut pool, context, session, text("first"), &mut symbol),
            FRET_OK
        );
        assert_eq!(symbol.id, 1);
        tracked.reject_growth = true;
        assert_eq!(
            fret_session_intern(
                &mut pool,
                context,
                session,
                text("abcdefghijklmnop"),
                &mut symbol
            ),
            FRET_ERR_OUT_OF_MEMORY
        );
        assert_eq!(
            fret_session_intern(&mut pool, context, session, text("first"), &mut symbol),
            FRET_OK
        );
        assert_eq!(symbol.id, 1);
        tracked.reject_growth = false;
        assert_eq!(
            fret_session_intern(
                &mut pool,
                context,
                session,
                text("abcdefghijklmnop"),
                &mut symbol
            ),
            FRET_OK
        );
        assert_eq!(symbol.id, 2);

        let third = text("third symbol larger than the capacity of the byte buffer");
        // At two entries, the third insert must grow the index before touching the bytes.
        tracked.reject_growth = true;
        let allocated = tracked.allocate;
        assert_eq!(
            fret_session_intern(&mut pool, context, session, third, &mut symbol),
            FRET_ERR_OUT_OF_MEMORY
        );
        assert_eq!(tracked.allocate, allocated);
        tracked.reject_growth = false;
        tracked.reject_byte_growth = true;
        assert_eq!(
            fret_session_intern(&mut pool, context, session, third, &mut symbol),
            FRET_ERR_OUT_OF_MEMORY
        );
        assert_eq!(tracked.allocate, allocated + 1);
        for (name, id) in [("first", 1), ("abcdefghijklmnop", 2)] {
            assert_eq!(
                fret_session_intern(&mut pool, context, session, text(name), &mut symbol),
                FRET_OK
            );
            assert_eq!(symbol.id, id);
        }
        tracked.reject_byte_growth = false;
        assert_eq!(
            fret_session_intern(&mut pool, context, session, third, &mut symbol),
            FRET_OK
        );
        assert_eq!(symbol.id, 3);
        assert_eq!(fret_context_destroy(&mut pool, context), FRET_OK);
    }
    assert_eq!(tracked.reallocate, 0);
    assert!(tracked.allocate >= 7);
    assert_eq!(tracked.allocate, tracked.free);
    assert_eq!(tracked.live_bytes, 0);
}

#[test]
fn ring_is_bounded_and_zero_allocation_ticks_keep_hit_geometry_current() {
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&Asset::compile()), FRET_OK);
    host.frame();
    let target = host.find("target");
    assert_eq!(host.hit(10.0, 10.0), target);
    host.bind(target);
    let ingress = host.ingress();
    unsafe {
        let mut slot = ptr::null_mut();
        assert_eq!(fret_telemetry_begin_write(ingress, &mut slot), FRET_OK);
        assert_eq!(slot.addr() % 64, 0);
        assert_eq!(
            fret_telemetry_begin_write(ingress, &mut slot),
            FRET_ERR_BUSY
        );
        assert_eq!(fret_telemetry_discard(ingress), FRET_OK);
        assert_eq!(fret_telemetry_publish(ingress), FRET_ERR_INVALID_ARGUMENT);
        for n in 0..FRET_TELEMETRY_CAPACITY {
            assert_eq!(sample(ingress, n as f32, 0.0), FRET_OK);
        }
        assert_eq!(sample(ingress, 90.0, 0.0), FRET_ERR_CAPACITY);
        assert_eq!(host.tick(), 1);
        assert_eq!(host.hit(72.0, 10.0), target);
        assert_ne!(host.hit(10.0, 10.0), target);
        assert_eq!(sample(ingress, 63.03, 0.0), FRET_OK);
        assert_eq!(host.tick(), 0);
        let measured = allocation_counter::measure(|| {
            for step in 0..256 {
                assert_eq!(sample(ingress, 65.0 + step as f32 % 16.0, 0.0), FRET_OK);
                assert_eq!(host.tick(), 1);
            }
            assert_eq!(sample(ingress, 80.0, 0.0), FRET_OK);
            assert_eq!(host.tick(), 0);
        });
        assert_eq!(measured.bytes_total, 0, "{measured:?}");
    }
}

#[test]
fn spsc_publication_crosses_threads_and_wraps_in_order() {
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&Asset::compile()), FRET_OK);
    host.frame();
    let target = host.find("target");
    host.bind(target);
    let ingress = unsafe { &*host.ingress() };
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            for step in 0..4_096 {
                loop {
                    match unsafe { sample(ingress, 48.0 + (step % 128) as f32, 0.0) } {
                        FRET_OK => break,
                        FRET_ERR_CAPACITY => thread::yield_now(),
                        other => panic!("producer returned {other}"),
                    }
                }
            }
            done.store(true, Ordering::Release);
        });
        while !done.load(Ordering::Acquire) {
            host.tick();
        }
        host.tick();
    });
    assert_eq!(host.hit(184.0, 10.0), target);
    assert_ne!(host.hit(58.0, 10.0), target);
}

struct RowSource {
    rows: [FretVirtualRow; 3],
    last: Option<(u64, u32)>,
}

unsafe extern "C" fn pull_rows(
    state: *mut c_void,
    first: u64,
    count: u32,
    out: *mut FretVirtualRows,
) -> FretStatus {
    let state = unsafe { &mut *state.cast::<RowSource>() };
    state.last = Some((first, count));
    let rows = &state.rows[first as usize..][..count as usize];
    unsafe {
        out.write(FretVirtualRows {
            rows: rows.as_ptr(),
            count,
            reserved: 0,
        })
    };
    FRET_OK
}

#[test]
fn virtual_pull_borrows_only_the_bounded_window() {
    let mut source = RowSource {
        rows: std::array::from_fn(|index| FretVirtualRow {
            key: 100 + index as u64,
            label: text("row"),
        }),
        last: None,
    };
    let mut host = Host::new(FretSessionDesc {
        rows: FretVirtualSource {
            pull_fn: Some(pull_rows),
            user_data: ptr::from_mut(&mut source).cast(),
            count: 3,
        },
        ..Default::default()
    });
    let mut view = FretVirtualRows::default();
    unsafe {
        assert_eq!(
            fret_session_pull_virtual_rows(
                &mut *host.pool,
                host.context,
                host.session,
                1,
                400,
                &mut view
            ),
            FRET_OK
        );
        assert_eq!(source.last, Some((1, 2)));
        assert_eq!(view.rows, source.rows.as_ptr().add(1));
        assert_eq!(view.count, 2);
        assert_eq!(
            fret_session_pull_virtual_rows(
                &mut *host.pool,
                host.context,
                host.session,
                u64::MAX,
                1,
                &mut view
            ),
            FRET_OK
        );
    }
    assert!(view.rows.is_null());
    assert_eq!(source.last, Some((1, 2)));
}

#[test]
fn virtual_window_reconciles_retained_rows_through_the_abi() {
    let asset = Asset::compile_source(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<String>
export component Main() {
    col(w: 120px, h: 80px) {
        for row, _index in @virtual(rows, extent: 20px, capacity: 2, overscan: 0) {
            text(row, key: row, w: 120px, h: 20px)
        }
    }
}"#,
        &[],
        &[],
    );
    let labels = ["first", "second", "third"];
    let mut source = RowSource {
        rows: std::array::from_fn(|index| FretVirtualRow {
            key: index as u64,
            label: text(labels[index]),
        }),
        last: None,
    };
    let mut host = Host::new(FretSessionDesc {
        rows: FretVirtualSource {
            pull_fn: Some(pull_rows),
            user_data: ptr::from_mut(&mut source).cast(),
            count: 3,
        },
        ..Default::default()
    });
    let first = FretVirtualWindowDesc {
        adapter_id: text("rows"),
        generation: 1,
        revision: 1,
        visible_count: 2,
        row_height: 20.0,
        ..Default::default()
    };
    let stage = |host: &mut Host, desc: &FretVirtualWindowDesc| unsafe {
        fret_session_set_virtual_window(&mut *host.pool, host.context, host.session, desc)
    };
    assert_eq!(stage(&mut host, &first), FRET_OK);
    assert_eq!(stage(&mut host, &first), FRET_ERR_STALE_HANDLE);
    let wrong_entry = FretAssetDesc {
        entry_name: text("Missing"),
        ..asset.desc()
    };
    assert_eq!(host.load_desc(&wrong_entry), FRET_ERR_ASSET);
    assert_eq!(host.load(&asset), FRET_OK);
    host.frame();
    let old = host.find("first");
    let stable = host.find("second");
    assert_eq!(source.last, Some((0, 2)));

    let second = FretVirtualWindowDesc {
        first: 1,
        revision: 2,
        ..first
    };
    assert_eq!(stage(&mut host, &second), FRET_OK);
    assert_eq!(stage(&mut host, &first), FRET_ERR_STALE_HANDLE);
    host.frame();
    assert_eq!(host.find("second"), stable);
    assert_ne!(host.find("third"), old);
    assert_eq!(
        unsafe { fret_session_focus(&mut *host.pool, host.context, host.session, old) },
        FRET_ERR_STALE_HANDLE
    );
}

#[test]
fn three_string_tiers_and_action_payloads_round_trip() {
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&Asset::compile()), FRET_OK);
    let path = host.intern("host.title");
    let symbol = host.intern("symbol");
    assert_eq!(host.intern("symbol"), symbol);
    let mut formatted = [0u8; 12];
    formatted[0] = FRET_PATCH_F64 as u8;
    formatted[1] = 2;
    formatted[4..].copy_from_slice(&17.25f64.to_bits().to_le_bytes());
    let symbol_wire = symbol.id.to_le_bytes();
    for (kind, body, expected) in [
        (FRET_PATCH_SYMBOL, &symbol_wire[..], "symbol"),
        (FRET_PATCH_FORMAT_SCALAR, &formatted[..], "17.25"),
        (FRET_PATCH_UTF8, "測試".as_bytes(), "測試"),
        (FRET_PATCH_UTF8, "測試".as_bytes(), "測試"),
    ] {
        let mut tape = Vec::new();
        record(&mut tape, kind, path, body);
        assert_eq!(host.patch(&tape), FRET_OK);
        host.frame();
        assert_eq!(host.pointer(FRET_POINTER_DOWN, 10.0, 10.0, 0.0), FRET_OK);
        assert_eq!(host.pointer(FRET_POINTER_UP, 10.0, 10.0, 0.0), FRET_OK);
        let (items, tape) = host.actions();
        let receipt = items
            .iter()
            .find(|action| action.kind == FRET_ACTION_PATCH_RESULT)
            .unwrap();
        assert_eq!(receipt.status, FRET_OK);
        let actions: Vec<_> = items
            .iter()
            .filter(|action| action.kind == FRET_ACTION_TRIGGER)
            .collect();
        assert_eq!(actions.len(), 4, "{items:?}");
        assert_eq!(bytes(&tape, actions[0].name), b"test.probe");
        assert_eq!(actions[0].payload.kind, FRET_VALUE_UTF8);
        assert_eq!(bytes(&tape, actions[0].payload.bytes), expected.as_bytes());
        assert_eq!(actions[1].payload.kind, FRET_VALUE_U64);
        assert_eq!(actions[1].payload.bits, u64::MAX);
        assert_eq!(actions[2].payload.kind, FRET_VALUE_ABSENT);
        assert_eq!(actions[3].payload.kind, FRET_VALUE_NULL);
        assert!(host.actions().0.is_empty());
    }
    let mut malformed = Vec::new();
    record(&mut malformed, FRET_PATCH_UTF8, path, b"valid prefix");
    record(&mut malformed, FRET_PATCH_UTF8, path, &[0xff]);
    assert_eq!(host.patch(&malformed), FRET_ERR_INVALID_ARGUMENT);
    assert!(host.actions().0.is_empty());
    let mut rejected = Vec::new();
    record(
        &mut rejected,
        FRET_PATCH_F64,
        path,
        &1.0f64.to_bits().to_le_bytes(),
    );
    assert_eq!(host.patch(&rejected), FRET_OK);
    assert_eq!(host.actions().0[0].status, FRET_ERR_REJECTED);

    let mut unchanged = Vec::new();
    record(&mut unchanged, FRET_PATCH_UTF8, path, "測試".as_bytes());
    let mut frame = FretActionFrame::default();
    let measured = allocation_counter::measure(|| {
        for _ in 0..256 {
            assert_eq!(host.patch(&unchanged), FRET_OK);
            // SAFETY: The returned frame is read before the next mutating call on this pool.
            unsafe {
                assert_eq!(
                    fret_session_take_actions(
                        &mut *host.pool,
                        host.context,
                        host.session,
                        &mut frame
                    ),
                    FRET_OK
                );
                assert_eq!(frame.count, 1);
                assert_eq!((*frame.actions).status, FRET_OK);
            }
        }
    });
    assert_eq!(measured.bytes_total, 0, "{measured:?}");
}

#[test]
fn relative_edits_match_native_publication_and_allow_host_rejection() {
    use fret_base::BaseRuntime;
    use fret_core::{
        EditMode, EditPhase, PointerButton, PointerId, UiAction, UiTree,
        input::PointerPhase,
        layout::{LayoutPass, ViewportMetrics},
    };
    use fret_data::{DataStore, UiValue, parse_blueprint};

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut base = BaseRuntime::default();
    let amount = store.path("host.amount");
    assert!(store.set(amount, UiValue::F64(24.0)));
    let mut mount = base
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(EDIT_SOURCE).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
    base.sync_layout(&mut tree);

    let samples = [
        (
            FRET_POINTER_DOWN,
            PointerPhase::Down(PointerButton::Primary),
            10.0,
            0.0,
        ),
        (
            FRET_POINTER_MOVE,
            PointerPhase::Move([20.0, 0.0]),
            30.0,
            20.0,
        ),
        (
            FRET_POINTER_UP,
            PointerPhase::Up(PointerButton::Primary),
            30.0,
            0.0,
        ),
    ];
    let mut native = Vec::new();
    for (_, phase, x, _) in samples {
        base.dispatch(
            &mut tree,
            &mut store,
            mount.root(),
            phase.at(PointerId::Mouse, [x, 37.0]),
            Default::default(),
        );
        let published = store.publish_frame(&mut tree, [&mut mount]).unwrap();
        native.extend(
            published
                .actions
                .into_iter()
                .filter_map(|item| match item.action {
                    UiAction::SetPath {
                        mode: EditMode::RelativeDelta(delta),
                        phase,
                        ..
                    } => Some((
                        match phase {
                            EditPhase::Begin => FRET_PHASE_BEGIN,
                            EditPhase::Live => FRET_PHASE_LIVE,
                            EditPhase::Commit => FRET_PHASE_COMMIT,
                            EditPhase::Cancel => FRET_PHASE_CANCEL,
                        },
                        delta.to_bits(),
                    )),
                    _ => None,
                }),
        );
    }
    assert_eq!(
        native.iter().map(|(phase, _)| *phase).collect::<Vec<_>>(),
        [FRET_PHASE_BEGIN, FRET_PHASE_LIVE, FRET_PHASE_COMMIT,]
    );

    let mut host = Host::new(FretSessionDesc::default());
    let asset = Asset::compile_source(EDIT_SOURCE, &["host.amount"], &[]);
    assert_eq!(host.load(&asset), FRET_OK);
    let path = host.intern("host.amount");
    let mut tape = Vec::new();
    record(&mut tape, FRET_PATCH_F64, path, &24.0f64.to_le_bytes());
    assert_eq!(host.patch(&tape), FRET_OK);
    host.frame();
    for (wire, _, x, dx) in samples {
        assert_eq!(host.pointer(wire, x, 37.0, dx), FRET_OK);
    }
    let (actions, _) = host.actions();
    let edits: Vec<_> = actions
        .iter()
        .filter(|item| item.kind == FRET_ACTION_EDIT)
        .collect();
    assert!(edits.iter().all(|item| item.mode == FRET_EDIT_RELATIVE));
    assert_eq!(
        edits
            .iter()
            .map(|item| (item.phase, item.edit.bits))
            .collect::<Vec<_>>(),
        native
    );
    let tx = edits.last().unwrap().tx;
    let reject = |host: &mut Host| unsafe {
        fret_session_settle_edit(
            &mut *host.pool,
            host.context,
            host.session,
            tx,
            0,
            text("Host kept the original value"),
        )
    };
    assert_eq!(reject(&mut host), FRET_OK);
    let (actions, tape) = host.actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].kind, FRET_ACTION_SETTLEMENT);
    assert_eq!(actions[0].tx, tx);
    assert_eq!(actions[0].status, FRET_ERR_REJECTED);
    assert_eq!(
        bytes(&tape, actions[0].name),
        b"Host kept the original value"
    );
    assert_eq!(reject(&mut host), FRET_ERR_STALE_HANDLE);
}

#[test]
fn trc_cancellation_retires_relative_leases_and_tts_drains_in_order() {
    let mut host = Host::new(FretSessionDesc::default());
    let asset = Asset::compile_source(EDIT_SOURCE, &["host.amount"], &[]);
    assert_eq!(host.load(&asset), FRET_OK);
    let amount = host.intern("host.amount");
    let mut tape = Vec::new();
    record(
        &mut tape,
        FRET_PATCH_F64,
        amount,
        &24.0f64.to_bits().to_le_bytes(),
    );
    assert_eq!(host.patch(&tape), FRET_OK);
    host.frame();
    let target = host.find("target");
    unsafe {
        assert_eq!(
            fret_session_focus(&mut *host.pool, host.context, host.session, target),
            FRET_OK
        );
        assert_eq!(
            fret_session_announce(
                &mut *host.pool,
                host.context,
                host.session,
                text("Status ready"),
                FRET_A11Y_POLITE
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_announce(
                &mut *host.pool,
                host.context,
                host.session,
                text("Controller disconnected"),
                FRET_A11Y_ASSERTIVE
            ),
            FRET_OK
        );
    }
    assert_eq!(
        host.alerts(),
        [
            (FRET_A11Y_FOCUS, "Telemetry target".into()),
            (FRET_A11Y_POLITE, "Status ready".into()),
            (FRET_A11Y_ASSERTIVE, "Controller disconnected".into()),
        ]
    );
    assert!(host.alerts().is_empty());
    assert_eq!(host.pointer(FRET_POINTER_DOWN, 10.0, 37.0, 0.0), FRET_OK);
    assert_eq!(host.pointer(FRET_POINTER_MOVE, 30.0, 37.0, 20.0), FRET_OK);
    let (started, tape) = host.actions();
    let begin = started
        .iter()
        .find(|item| item.kind == FRET_ACTION_EDIT && item.phase == FRET_PHASE_BEGIN)
        .expect("relative scrub begins a host edit");
    let live = started
        .iter()
        .find(|item| item.kind == FRET_ACTION_EDIT && item.phase == FRET_PHASE_LIVE)
        .expect("relative scrub publishes live delta");
    assert_eq!(bytes(&tape, begin.name), b"host.amount");
    assert_eq!(begin.mode, FRET_EDIT_RELATIVE);
    assert_eq!(live.mode, FRET_EDIT_RELATIVE);
    assert_eq!(f64::from_bits(live.edit.bits), 20.0);
    let cancel = |host: &mut Host| unsafe {
        fret_session_cancel_all(
            &mut *host.pool,
            host.context,
            host.session,
            FRET_CANCEL_CONTROLLER_DISCONNECTED,
        )
    };
    assert_eq!(cancel(&mut host), FRET_OK);
    let (cancelled, _) = host.actions();
    let terminal: Vec<_> = cancelled
        .iter()
        .filter(|item| item.kind == FRET_ACTION_EDIT)
        .collect();
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0].tx, begin.tx);
    assert_eq!(terminal[0].phase, FRET_PHASE_CANCEL);
    assert_eq!(
        terminal[0].cancel_reason,
        FRET_CANCEL_CONTROLLER_DISCONNECTED
    );
    assert_eq!(cancel(&mut host), FRET_OK);
    assert!(host.actions().0.is_empty());
    assert_eq!(
        host.pointer(FRET_POINTER_UP, 30.0, 37.0, 0.0),
        FRET_ERR_BUSY
    );
    unsafe {
        assert_eq!(
            fret_session_resume(&mut *host.pool, host.context, host.session),
            FRET_OK
        );
    }
    assert_eq!(host.pointer(FRET_POINTER_UP, 30.0, 37.0, 0.0), FRET_OK);
    assert!(
        !host
            .actions()
            .0
            .iter()
            .any(|item| item.phase == FRET_PHASE_COMMIT)
    );
}

#[test]
fn named_input_roles_are_bound_on_the_asset_load() {
    let source = r#"@fret(1)
export component Main() {
    col {
        button &pilot @input_seat(.pilot)
        button &operator @input_seat(.operator)
    }
}
"#;
    let asset = Asset::compile_source(source, &[], &[]);
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&asset), FRET_ERR_ASSET);
    let bindings = [
        FretInputRole {
            name: text("pilot"),
            seat: 1,
        },
        FretInputRole {
            name: text("operator"),
            seat: 2,
        },
    ];
    let mut options = FretAssetInputRoles {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_ASSET_INPUT_ROLES,
            ..Default::default()
        },
        roles: bindings.as_ptr(),
        count: 1,
    };
    assert_eq!(
        host.load_desc(&FretAssetDesc {
            next_in_chain: &options.chain,
            ..asset.desc()
        }),
        FRET_ERR_ASSET
    );
    options.count = bindings.len();
    assert_eq!(
        host.load_desc(&FretAssetDesc {
            next_in_chain: &options.chain,
            ..asset.desc()
        }),
        FRET_OK
    );
    host.find("pilot");
    host.find("operator");
}

fn packet_instances(packet: FretRenderPacket) -> Vec<FretGpuInstance> {
    // SAFETY: Caller holds a live render packet from the current frame.
    let ssbo = unsafe { packet.instance_ssbo.read().unwrap() };
    let (instances, _) = ssbo.split_at(packet.auxiliary.start as usize);
    let (before, slice, after) = unsafe { instances.align_to::<FretGpuInstance>() };
    assert!(before.is_empty() && after.is_empty());
    slice.to_vec()
}

#[test]
fn input_batch_dispatches_mixed_events_with_flags_and_zero_steady_alloc() {
    let source = r#"@fret(1)
extern amount: Number? = "host.amount"
action clicked(String) = "test.clicked"
action context() = "test.context"

component Scrub(inout value: Number?) wraps headless::DragNumber {
    row(
        value <=> value,
        allow_empty: true,
        relative: true,
        soft_min: -100,
        soft_max: 100,
        step: 1,
        drag_speed: 1,
    ) {
        row(w: 120px, h: 25px, bg: #dae5f2) @wire(headless::DragNumber::Handle) as part handle
        text_input(key: "editor", w: 120px, h: 25px) @wire(headless::DragNumber::Input) as part input
    }
}

export component Main() {
    col {
        button &btn(w: 60px, h: 24px, bg: #38afca) {
            on click => { emit clicked("primary") }
            on context_menu => { emit context() }
        }
        button &nav_target(w: 60px, h: 24px, bg: #5599cc) {
            on click => { emit clicked("nav") }
        }
        Scrub(value <=> amount)
    }
}
"#;
    let asset = Asset::compile_source(source, &["host.amount"], &["test.clicked", "test.context"]);
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&asset), FRET_OK);
    let path = host.intern("host.amount");
    let mut patch = Vec::new();
    record(&mut patch, FRET_PATCH_F64, path, &10.0f64.to_le_bytes());
    assert_eq!(host.patch(&patch), FRET_OK);
    host.frame();
    let _ = host.actions();

    // Empty batch (both null descriptor and count == 0) succeeds cleanly.
    let mut result = FretInputBatchResult {
        processed: 99,
        consumed: 99,
    };
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null(),
                &mut result,
                ptr::null_mut(),
            ),
            FRET_OK
        );
        assert_eq!(result, FretInputBatchResult::default());
        let empty = FretInputBatch::default();
        result = FretInputBatchResult {
            processed: 77,
            consumed: 77,
        };
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &empty,
                &mut result,
                ptr::null_mut(),
            ),
            FRET_OK
        );
        assert_eq!(result, FretInputBatchResult::default());
    }

    // Focus editor via handle and commit UTF-8 chunks via shared text_tape alongside pointer/nav/wheel.
    let editor = host.find("editor");
    let nav_target = host.find("nav_target");
    let text_tape = "42€!".as_bytes();
    let mixed = [
        // 0: idle move outside any button (unconsumed)
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_MOVE,
            x: 500.0,
            y: 400.0,
            dx: 2.0,
            dy: 0.0,
            ..Default::default()
        },
        // 1..2: primary click on &btn
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_DOWN,
            button: FRET_POINTER_BUTTON_PRIMARY,
            x: 20.0,
            y: 12.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_UP,
            button: FRET_POINTER_BUTTON_PRIMARY,
            x: 20.0,
            y: 12.0,
            ..Default::default()
        },
        // 3..4: secondary button press & release on &btn (triggers context_menu)
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_DOWN,
            button: FRET_POINTER_BUTTON_SECONDARY,
            x: 20.0,
            y: 12.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_UP,
            button: FRET_POINTER_BUTTON_SECONDARY,
            x: 20.0,
            y: 12.0,
            ..Default::default()
        },
        // 5: wheel event with shift modifier
        FretInputEvent {
            kind: FRET_INPUT_WHEEL,
            modifiers: FRET_MOD_SHIFT,
            x: 20.0,
            y: 12.0,
            dx: 0.0,
            dy: -30.0,
            ..Default::default()
        },
        // 6: keyboard navigation down to &nav_target
        FretInputEvent {
            kind: FRET_INPUT_NAVIGATE,
            navigation: FRET_NAV_DOWN,
            device: FRET_INPUT_DEVICE_KEYBOARD,
            seat: 0,
            ..Default::default()
        },
        // 7: gamepad confirm on &nav_target
        FretInputEvent {
            kind: FRET_INPUT_NAVIGATE,
            navigation: FRET_NAV_CONFIRM,
            device: FRET_INPUT_DEVICE_GAMEPAD,
            seat: 0,
            ..Default::default()
        },
    ];
    // Pass genuinely uninitialized storage for out_consumed_flags to verify sound MaybeUninit writes.
    let mut raw_flags = [const { std::mem::MaybeUninit::<u8>::uninit() }; 8];
    let batch = FretInputBatch {
        events: mixed.as_ptr(),
        count: mixed.len(),
        text_tape: FretBytes::of(text_tape),
        ..Default::default()
    };
    unsafe {
        assert_eq!(
            fret_session_focus(
                &mut *host.pool,
                host.context,
                host.session,
                host.find("btn")
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &batch,
                &mut result,
                raw_flags.as_mut_ptr().cast::<u8>(),
            ),
            FRET_OK
        );
    }
    assert_eq!(result.processed, mixed.len());
    // SAFETY: All `result.processed == 8` slots were written on success.
    let flags = raw_flags.map(|slot| unsafe { slot.assume_init() });
    assert_eq!(flags[0], 0);
    assert_eq!(flags[1], 1);
    assert_eq!(flags[2], 1);
    assert_eq!(
        result.consumed,
        flags.iter().map(|&f| usize::from(f)).sum::<usize>()
    );
    let (actions, tape) = host.actions();
    let names: Vec<&[u8]> = actions
        .iter()
        .filter(|pod| pod.kind == FRET_ACTION_TRIGGER)
        .map(|pod| bytes(&tape, pod.name))
        .collect();
    assert!(names.contains(&&b"test.clicked"[..]), "{actions:?}");
    assert!(names.contains(&&b"test.context"[..]), "{actions:?}");
    let _ = nav_target;

    // TextCommit batch referencing distinct slices of one UTF-8 text tape.
    unsafe {
        assert_eq!(
            fret_session_focus(&mut *host.pool, host.context, host.session, editor),
            FRET_OK
        );
    }
    let text_events = [
        FretInputEvent {
            kind: FRET_INPUT_TEXT,
            text: FretTapeRange { offset: 0, len: 2 }, // "42"
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_TEXT,
            text: FretTapeRange { offset: 2, len: 4 }, // "€!"
            ..Default::default()
        },
    ];
    let text_batch = FretInputBatch {
        events: text_events.as_ptr(),
        count: text_events.len(),
        text_tape: FretBytes::of(text_tape),
        ..Default::default()
    };
    let mut text_flags = [const { std::mem::MaybeUninit::<u8>::uninit() }; 2];
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &text_batch,
                &mut result,
                text_flags.as_mut_ptr().cast::<u8>(),
            ),
            FRET_OK
        );
    }
    assert_eq!(
        result,
        FretInputBatchResult {
            processed: 2,
            consumed: 2,
        }
    );
    assert_eq!(text_flags.map(|slot| unsafe { slot.assume_init() }), [1, 1]);

    // Steady-state pointer-move batch allocates zero bytes.
    let steady_moves = [
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_MOVE,
            x: 500.0,
            y: 400.0,
            dx: 1.0,
            dy: 0.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_MOVE,
            x: 505.0,
            y: 400.0,
            dx: 5.0,
            dy: 0.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_MOVE,
            x: 510.0,
            y: 400.0,
            dx: 5.0,
            dy: 0.0,
            ..Default::default()
        },
    ];
    let steady_batch = FretInputBatch {
        events: steady_moves.as_ptr(),
        count: steady_moves.len(),
        ..Default::default()
    };
    let mut steady_flags = [const { std::mem::MaybeUninit::<u8>::uninit() }; 3];
    // Warm once, then assert zero allocations across 128 batched frames.
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &steady_batch,
                &mut result,
                steady_flags.as_mut_ptr().cast::<u8>(),
            ),
            FRET_OK
        );
    }
    let measured = allocation_counter::measure(|| {
        for _ in 0..128 {
            unsafe {
                assert_eq!(
                    fret_session_dispatch_input_batch(
                        &mut *host.pool,
                        host.context,
                        host.session,
                        &steady_batch,
                        &mut result,
                        steady_flags.as_mut_ptr().cast::<u8>(),
                    ),
                    FRET_OK
                );
            }
            assert_eq!(
                result,
                FretInputBatchResult {
                    processed: 3,
                    consumed: 0,
                }
            );
        }
    });
    assert_eq!(measured.bytes_total, 0, "{measured:?}");
}

#[test]
fn input_batch_rejects_invalid_events_atomically_with_zero_partial_mutation() {
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&Asset::compile()), FRET_OK);
    let title = host.intern("host.title");
    let mut patch = Vec::new();
    record(&mut patch, FRET_PATCH_UTF8, title, b"ready");
    assert_eq!(host.patch(&patch), FRET_OK);
    host.frame();
    let _ = host.actions();

    let valid_click_down = FretInputEvent {
        kind: FRET_INPUT_POINTER,
        phase: FRET_POINTER_DOWN,
        x: 10.0,
        y: 10.0,
        ..Default::default()
    };
    let valid_click_up = FretInputEvent {
        kind: FRET_INPUT_POINTER,
        phase: FRET_POINTER_UP,
        x: 10.0,
        y: 10.0,
        ..Default::default()
    };

    let bad_events = [
        // NaN coordinate mid-batch
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_MOVE,
            x: f32::NAN,
            y: 10.0,
            ..Default::default()
        },
        // Infinite delta
        FretInputEvent {
            kind: FRET_INPUT_WHEEL,
            x: 10.0,
            y: 10.0,
            dy: f32::INFINITY,
            ..Default::default()
        },
        // Zero / unknown kind
        FretInputEvent::default(),
        // Unknown pointer button
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_DOWN,
            button: 99,
            x: 10.0,
            y: 10.0,
            ..Default::default()
        },
        // Non-zero button on pointer move
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_MOVE,
            button: FRET_POINTER_BUTTON_SECONDARY,
            x: 10.0,
            y: 10.0,
            ..Default::default()
        },
        // Invalid modifier bit on wheel
        FretInputEvent {
            kind: FRET_INPUT_WHEEL,
            modifiers: 1 << 20,
            x: 10.0,
            y: 10.0,
            ..Default::default()
        },
        // Invalid navigation device
        FretInputEvent {
            kind: FRET_INPUT_NAVIGATE,
            navigation: FRET_NAV_DOWN,
            device: 7,
            ..Default::default()
        },
        // Non-zero reserved field
        FretInputEvent {
            kind: FRET_INPUT_NAVIGATE,
            navigation: FRET_NAV_DOWN,
            reserved: 1,
            ..Default::default()
        },
        // Out-of-bounds FretTapeRange
        FretInputEvent {
            kind: FRET_INPUT_TEXT,
            text: FretTapeRange { offset: 2, len: 10 },
            ..Default::default()
        },
        // Overflowing FretTapeRange
        FretInputEvent {
            kind: FRET_INPUT_TEXT,
            text: FretTapeRange {
                offset: u32::MAX,
                len: 2,
            },
            ..Default::default()
        },
        // Invalid UTF-8 in FretTapeRange (byte 4 is 0xFF)
        FretInputEvent {
            kind: FRET_INPUT_TEXT,
            text: FretTapeRange { offset: 3, len: 2 },
            ..Default::default()
        },
        // Non-zero unused delta on PointerDown
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_DOWN,
            x: 10.0,
            y: 10.0,
            dx: 1.0,
            ..Default::default()
        },
        // Non-zero unused coord on PointerLeave
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_LEAVE,
            x: 1.0,
            ..Default::default()
        },
        // Non-zero unused coord on Navigate
        FretInputEvent {
            kind: FRET_INPUT_NAVIGATE,
            navigation: FRET_NAV_DOWN,
            x: 2.0,
            ..Default::default()
        },
        // Non-zero unused coord on TextCommit
        FretInputEvent {
            kind: FRET_INPUT_TEXT,
            y: 3.0,
            text: FretTapeRange { offset: 0, len: 2 },
            ..Default::default()
        },
    ];
    let mixed_tape = [b'o', b'k', b'!', 0xC3, 0xFF];

    for bad in bad_events {
        let seq = [valid_click_down, valid_click_up, bad];
        let batch = FretInputBatch {
            events: seq.as_ptr(),
            count: seq.len(),
            text_tape: FretBytes::of(&mixed_tape),
            ..Default::default()
        };
        let mut result = FretInputBatchResult {
            processed: 0xDEAD,
            consumed: 0xBEEF,
        };
        let mut flags = [0x5Au8; 3];
        unsafe {
            assert_eq!(
                fret_session_dispatch_input_batch(
                    &mut *host.pool,
                    host.context,
                    host.session,
                    &batch,
                    &mut result,
                    flags.as_mut_ptr(),
                ),
                FRET_ERR_INVALID_ARGUMENT,
                "expected atomic rejection for {bad:?}"
            );
        }
        // Output buffers and session state must remain completely untouched.
        assert_eq!(
            result,
            FretInputBatchResult {
                processed: 0xDEAD,
                consumed: 0xBEEF,
            }
        );
        assert_eq!(flags, [0x5A; 3]);
        assert!(host.actions().0.is_empty());
    }

    // Non-null next_in_chain is rejected with FRET_ERR_UNSUPPORTED without partial mutation.
    let unknown = FretChainedStruct {
        s_type: 999,
        next_in_chain: ptr::null(),
    };
    let seq = [valid_click_down, valid_click_up];
    let chained = FretInputBatch {
        next_in_chain: &unknown,
        events: seq.as_ptr(),
        count: seq.len(),
        ..Default::default()
    };
    let mut result = FretInputBatchResult {
        processed: 0x1234,
        consumed: 0x5678,
    };
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &chained,
                &mut result,
                ptr::null_mut(),
            ),
            FRET_ERR_UNSUPPORTED
        );
    }
    assert_eq!(
        result,
        FretInputBatchResult {
            processed: 0x1234,
            consumed: 0x5678,
        }
    );
    assert!(host.actions().0.is_empty());

    // Suspended session rejects batches atomically.
    unsafe {
        assert_eq!(
            fret_session_cancel_all(
                &mut *host.pool,
                host.context,
                host.session,
                FRET_CANCEL_HOST,
            ),
            FRET_OK
        );
        let valid_batch = FretInputBatch {
            events: seq.as_ptr(),
            count: seq.len(),
            ..Default::default()
        };
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &valid_batch,
                &mut result,
                ptr::null_mut(),
            ),
            FRET_ERR_BUSY
        );
        assert_eq!(
            result,
            FretInputBatchResult {
                processed: 0x1234,
                consumed: 0x5678,
            }
        );
        assert_eq!(
            fret_session_resume(&mut *host.pool, host.context, host.session),
            FRET_OK
        );
    }
    assert!(host.actions().0.is_empty());

    // Valid batch succeeds immediately after all rejected attempts.
    let valid_batch = FretInputBatch {
        events: seq.as_ptr(),
        count: seq.len(),
        ..Default::default()
    };
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &valid_batch,
                &mut result,
                ptr::null_mut(),
            ),
            FRET_OK
        );
    }
    assert_eq!(
        result,
        FretInputBatchResult {
            processed: 2,
            consumed: 2,
        }
    );
    assert_eq!(host.actions().0.len(), 4);
}

#[test]
fn input_batch_reports_exact_prefix_on_mid_batch_oom_and_resumes_tail_once() {
    let source = r#"@fret(1)
action first(String) = "test.first"
action second(String) = "test.second"
export component Main() {
    col {
        button &b1(w: 80px, h: 24px, bg: #38afca) {
            on click => { emit first("payload exceeding initial 16 byte action tape") }
        }
        button &b2(w: 80px, h: 24px, bg: #44aa66) {
            on click => { emit second("tail") }
        }
    }
}
"#;
    let asset = Asset::compile_source(source, &[], &["test.first", "test.second"]);
    let mut tracked = Allocations::default();
    let mut host = Host::with_context(
        FretSessionDesc {
            action_str_capacity: 16,
            ..Default::default()
        },
        FretContextDesc {
            allocator: FretAllocator {
                alloc_fn: Some(tracked_allocate),
                realloc_fn: Some(tracked_grow),
                free_fn: Some(tracked_free),
                user_data: ptr::from_mut(&mut tracked).cast(),
            },
            ..Default::default()
        },
    );
    assert_eq!(host.load(&asset), FRET_OK);
    host.frame();

    let events = [
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_DOWN,
            x: 20.0,
            y: 12.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_UP,
            x: 20.0,
            y: 12.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_DOWN,
            x: 20.0,
            y: 36.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_UP,
            x: 20.0,
            y: 36.0,
            ..Default::default()
        },
    ];
    let batch = FretInputBatch {
        events: events.as_ptr(),
        count: events.len(),
        ..Default::default()
    };
    let mut result = FretInputBatchResult::default();
    let mut flags = [0xEEu8; 4];

    // Fail byte-tape growth mid-batch after click 1 activates &b1 (2 events processed).
    tracked.reject_byte_growth = true;
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &batch,
                &mut result,
                flags.as_mut_ptr(),
            ),
            FRET_ERR_OUT_OF_MEMORY
        );
    }
    assert_eq!(
        result,
        FretInputBatchResult {
            processed: 2,
            consumed: 2,
        }
    );
    assert_eq!(flags, [1, 1, 0xEE, 0xEE]);
    assert!(host.actions().0.is_empty());

    // Lift allocation cap and resume ONLY the remaining tail `events[result.processed..]`.
    tracked.reject_byte_growth = false;
    let tail = &events[result.processed..];
    let tail_batch = FretInputBatch {
        events: tail.as_ptr(),
        count: tail.len(),
        ..Default::default()
    };
    let mut tail_result = FretInputBatchResult::default();
    let mut tail_flags = [const { std::mem::MaybeUninit::<u8>::uninit() }; 2];
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &tail_batch,
                &mut tail_result,
                tail_flags.as_mut_ptr().cast::<u8>(),
            ),
            FRET_OK
        );
    }
    assert_eq!(
        tail_result,
        FretInputBatchResult {
            processed: 2,
            consumed: 2,
        }
    );
    assert_eq!(tail_flags.map(|s| unsafe { s.assume_init() }), [1, 1]);

    // Both `test.first` (from the retried pending publication) and `test.second` arrive once each.
    let (actions, tape) = host.actions();
    let names: Vec<&[u8]> = actions
        .iter()
        .filter(|pod| pod.kind == FRET_ACTION_TRIGGER)
        .map(|pod| bytes(&tape, pod.name))
        .collect();
    assert_eq!(names, [&b"test.first"[..], &b"test.second"[..]]);
    drop(host);
    assert_eq!(tracked.live_bytes, 0);
}

#[test]
fn fast_channel_drives_render_packet_targets_with_allocator_ownership_and_zero_steady_alloc() {
    let mut tracked = Allocations::default();
    let mut host = Host::with_context(
        FretSessionDesc::default(),
        FretContextDesc {
            allocator: FretAllocator {
                alloc_fn: Some(tracked_allocate),
                realloc_fn: Some(tracked_grow),
                free_fn: Some(tracked_free),
                user_data: ptr::from_mut(&mut tracked).cast(),
            },
            ..Default::default()
        },
    );
    let asset = Asset::compile();
    assert_eq!(host.load(&asset), FRET_OK);
    host.frame();
    let target = host.find("target");

    // Binding before opening the fast channel returns FRET_ERR_NOT_FOUND.
    let mut ingress = ptr::null();
    unsafe {
        assert_eq!(
            fret_session_fast_channel_bind(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelBindDesc {
                    lane: 0,
                    target: FRET_FAST_TARGET_TRANSLATION,
                    node: target,
                    ..Default::default()
                },
            ),
            FRET_ERR_NOT_FOUND
        );
        // Invalid lane count (> 64) or non-zero reserved rejected.
        assert_eq!(
            fret_session_fast_channel(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelDesc {
                    lane_count: FRET_FAST_CHANNEL_MAX_LANES + 1,
                    ..Default::default()
                },
                &mut ingress,
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_fast_channel(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelDesc {
                    lane_count: 32,
                    ..Default::default()
                },
                &mut ingress,
            ),
            FRET_OK
        );
        assert_eq!(fret_fast_channel_lane_count(ingress), 32);
        assert_eq!(fret_fast_channel_lane_count(ptr::null()), 0);

        // Idempotent borrow with same count or 0 returns exact stable address; different count is BUSY.
        let mut again = ptr::null();
        assert_eq!(
            fret_session_fast_channel(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null(),
                &mut again,
            ),
            FRET_OK
        );
        assert_eq!(again, ingress);
        assert_eq!(
            fret_session_fast_channel(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelDesc {
                    lane_count: 16,
                    ..Default::default()
                },
                &mut again,
            ),
            FRET_ERR_BUSY
        );

        // Bind multiple disjoint targets on the same node simultaneously.
        let binds = [
            FretFastChannelBindDesc {
                lane: 0,
                target: FRET_FAST_TARGET_TRANSLATION,
                node: target,
                deadzone: 0.05,
                ..Default::default()
            },
            FretFastChannelBindDesc {
                lane: 1,
                target: FRET_FAST_TARGET_OPACITY,
                node: target,
                ..Default::default()
            },
            FretFastChannelBindDesc {
                lane: 2,
                target: FRET_FAST_TARGET_SCALE,
                node: target,
                ..Default::default()
            },
            FretFastChannelBindDesc {
                lane: 3,
                target: FRET_FAST_TARGET_ROTATION,
                node: target,
                ..Default::default()
            },
            FretFastChannelBindDesc {
                lane: 4,
                target: FRET_FAST_TARGET_BACKGROUND_COLOR,
                node: target,
                ..Default::default()
            },
        ];
        for desc in &binds {
            assert_eq!(
                fret_session_fast_channel_bind(&mut *host.pool, host.context, host.session, desc),
                FRET_OK
            );
        }

        // Duplicate (node, target) on a different lane conflicts with FRET_ERR_BUSY.
        assert_eq!(
            fret_session_fast_channel_bind(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelBindDesc {
                    lane: 10,
                    target: FRET_FAST_TARGET_OPACITY,
                    node: target,
                    ..Default::default()
                },
            ),
            FRET_ERR_BUSY
        );
        // Legacy telemetry cannot hijack a node whose translation is owned by FastChannel.
        assert_eq!(
            fret_session_bind_telemetry(&mut *host.pool, host.context, host.session, 0, target),
            FRET_ERR_BUSY
        );

        // Non-finite single write and atomic batch write are rejected without touching any lane.
        let bad_val = [f32::NAN, 1.0];
        assert_eq!(
            fret_fast_channel_write(ingress, 0, bad_val.as_ptr(), 2),
            FRET_ERR_INVALID_ARGUMENT
        );
        let bad_batch = [
            FretFastChannelWrite {
                lane: 0,
                count: 2,
                values: [100.0, 0.0, 0.0, 0.0],
            },
            FretFastChannelWrite {
                lane: 1,
                count: 1,
                values: [f32::INFINITY, 0.0, 0.0, 0.0],
            },
        ];
        assert_eq!(
            fret_fast_channel_write_batch(ingress, bad_batch.as_ptr(), bad_batch.len()),
            FRET_ERR_INVALID_ARGUMENT
        );
        let mut mask = 99u64;
        let mut count = 99u32;
        assert_eq!(
            fret_session_fast_channel_tick(
                &mut *host.pool,
                host.context,
                host.session,
                &mut mask,
                &mut count,
            ),
            FRET_OK
        );
        assert_eq!((mask, count), (0, 0));

        // Write valid translation, opacity, scale, rotation, and linear background color.
        let updates = [
            FretFastChannelWrite {
                lane: 0,
                count: 2,
                values: [80.0, 10.0, 0.0, 0.0],
            },
            FretFastChannelWrite {
                lane: 1,
                count: 1,
                values: [0.5, 0.0, 0.0, 0.0],
            },
            FretFastChannelWrite {
                lane: 2,
                count: 2,
                values: [2.0, 1.0, 0.0, 0.0],
            },
            FretFastChannelWrite {
                lane: 3,
                count: 1,
                values: [0.0, 0.0, 0.0, 0.0], // already 0.0 -> no transform change reported
            },
            FretFastChannelWrite {
                lane: 4,
                count: 4,
                values: [0.2, 0.4, 0.6, 0.8],
            },
        ];
        assert_eq!(
            fret_fast_channel_write_batch(ingress, updates.as_ptr(), updates.len()),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_tick(
                &mut *host.pool,
                host.context,
                host.session,
                &mut mask,
                &mut count,
            ),
            FRET_OK
        );
        assert_eq!(mask, (1 << 0) | (1 << 1) | (1 << 2) | (1 << 4));
        assert_eq!(count, 4);

        // Hit geometry reflects translation + 2x horizontal scale immediately (original 0..40 -> center 20,
        // scaled 2x around center => -20..60, translated +80 => 60..140, y: 10..35).
        assert_eq!(host.hit(130.0, 20.0), target);
        assert_ne!(host.hit(10.0, 10.0), target);

        // Render packet GPU instance reflects updated opacity and linear RGBA fill!
        let packet = host.frame();
        let instances = packet_instances(packet);
        let quad = instances
            .iter()
            .find(|inst| inst.color == [0.2, 0.4, 0.6, 0.8])
            .expect("rendered GPU instance must carry updated FastChannel background color");
        assert!((quad.params[0] - 0.5).abs() < 1e-6, "{quad:?}");
        assert!((quad.transform_x[0] - 2.0).abs() < 1e-6, "{quad:?}");

        // Sub-deadzone translation write produces 0 changes.
        let sub_deadzone = [80.02f32, 10.02];
        assert_eq!(
            fret_fast_channel_write(ingress, 0, sub_deadzone.as_ptr(), 2),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_tick(
                &mut *host.pool,
                host.context,
                host.session,
                &mut mask,
                ptr::null_mut(),
            ),
            FRET_OK
        );
        assert_eq!(mask, 0);

        // Steady-state multi-target ticks allocate zero bytes.
        let measured = allocation_counter::measure(|| {
            for step in 0..256 {
                let batch = [
                    FretFastChannelWrite {
                        lane: 0,
                        count: 2,
                        values: [82.0 + (step % 16) as f32, 10.0, 0.0, 0.0],
                    },
                    FretFastChannelWrite {
                        lane: 1,
                        count: 1,
                        values: [0.25 + (step % 4) as f32 * 0.2, 0.0, 0.0, 0.0],
                    },
                    FretFastChannelWrite {
                        lane: 4,
                        count: 4,
                        values: [0.1 + (step % 5) as f32 * 0.1, 0.4, 0.6, 0.9],
                    },
                ];
                assert_eq!(
                    fret_fast_channel_write_batch(ingress, batch.as_ptr(), batch.len()),
                    FRET_OK
                );
                assert_eq!(
                    fret_session_fast_channel_tick(
                        &mut *host.pool,
                        host.context,
                        host.session,
                        ptr::null_mut(),
                        &mut count,
                    ),
                    FRET_OK
                );
                assert_eq!(count, 3);
            }
        });
        assert_eq!(measured.bytes_total, 0, "{measured:?}");

        // Unbinding lane 0 lets legacy telemetry bind translation cleanly.
        assert_eq!(
            fret_session_fast_channel_unbind(&mut *host.pool, host.context, host.session, 0),
            FRET_OK
        );
        assert_eq!(
            fret_session_bind_telemetry(&mut *host.pool, host.context, host.session, 0, target),
            FRET_OK
        );

        // Unloading retires bindings cleanly while keeping the ingress pointer stable across remount.
        assert_eq!(
            fret_session_unload_fretb(&mut *host.pool, host.context, host.session),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_bind(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelBindDesc {
                    lane: 1,
                    target: FRET_FAST_TARGET_OPACITY,
                    node: target,
                    ..Default::default()
                },
            ),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(host.load(&asset), FRET_OK);
        let mut after_reload = ptr::null();
        assert_eq!(
            fret_session_fast_channel(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null(),
                &mut after_reload,
            ),
            FRET_OK
        );
        assert_eq!(after_reload, ingress);
        // Rebinding lane 1 onto the newly mounted node must NOT replay the old node's pre-reload opacity!
        host.frame();
        let reloaded_target = host.find("target");
        assert_eq!(
            fret_session_fast_channel_bind(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelBindDesc {
                    lane: 1,
                    target: FRET_FAST_TARGET_OPACITY,
                    node: reloaded_target,
                    ..Default::default()
                },
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_tick(
                &mut *host.pool,
                host.context,
                host.session,
                &mut mask,
                &mut count,
            ),
            FRET_OK
        );
        assert_eq!((mask, count), (0, 0));
        let reloaded_packet = host.frame();
        let reloaded_instances = packet_instances(reloaded_packet);
        assert!(
            reloaded_instances
                .iter()
                .all(|inst| (inst.params[0] - 1.0).abs() < 1e-6),
            "stale pre-reload opacity must not replay onto remounted node: {reloaded_instances:?}"
        );
    }

    drop(host);
    assert_eq!(tracked.live_bytes, 0);
}

#[test]
fn fast_channel_refreshes_after_declarative_patch_and_hover_reprojection() {
    let source = r#"@fret(1)
extern alpha: Number = "host.alpha"
skin HoverBox {
    bg: #224466
    when .hover { bg: #ff0000 }
}
export component Main() {
    col {
        button &box(skin: HoverBox, w: 80px, h: 40px, opacity: alpha, a11y_label: "Box")
    }
}
"#;
    let asset = Asset::compile_source(source, &["host.alpha"], &[]);
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&asset), FRET_OK);
    let alpha_path = host.intern("host.alpha");
    let mut patch = Vec::new();
    record(
        &mut patch,
        FRET_PATCH_F64,
        alpha_path,
        &1.0f64.to_le_bytes(),
    );
    assert_eq!(host.patch(&patch), FRET_OK);
    host.frame();

    let node = host.find("box");
    let mut ingress = ptr::null();
    let mut mask = 0u64;
    let mut count = 0u32;
    unsafe {
        assert_eq!(
            fret_session_fast_channel(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelDesc {
                    lane_count: 8,
                    ..Default::default()
                },
                &mut ingress,
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_bind(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelBindDesc {
                    lane: 0,
                    target: FRET_FAST_TARGET_OPACITY,
                    node,
                    deadzone: 0.05,
                    ..Default::default()
                },
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_bind(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelBindDesc {
                    lane: 1,
                    target: FRET_FAST_TARGET_BACKGROUND_COLOR,
                    node,
                    ..Default::default()
                },
            ),
            FRET_OK
        );

        // 1. FastChannel sets opacity = 0.4 and bg = [0.1, 0.2, 0.3, 1.0].
        assert_eq!(fret_fast_channel_write(ingress, 0, &0.4f32, 1), FRET_OK);
        let custom_bg = [0.1f32, 0.2, 0.3, 1.0];
        assert_eq!(
            fret_fast_channel_write(ingress, 1, custom_bg.as_ptr(), 4),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_tick(
                &mut *host.pool,
                host.context,
                host.session,
                &mut mask,
                &mut count,
            ),
            FRET_OK
        );
        assert_eq!((mask, count), (0b11, 2));

        // 2. Host patch overwrites opacity to 0.8, and hover reprojection overwrites bg to red!
        patch.clear();
        record(
            &mut patch,
            FRET_PATCH_F64,
            alpha_path,
            &0.8f64.to_le_bytes(),
        );
        assert_eq!(host.patch(&patch), FRET_OK);
        assert_eq!(host.pointer(FRET_POINTER_MOVE, 20.0, 20.0, 0.0), FRET_OK);
        let overwritten = packet_instances(host.frame());
        assert!(
            overwritten
                .iter()
                .any(|inst| (inst.params[0] - 0.8).abs() < 1e-6 && inst.color[0] > 0.9),
            "expected patch + hover reprojection to overwrite opacity & bg: {overwritten:?}"
        );

        // 3. Re-submitting the EXACT original FastChannel values (0.4 and [0.1, 0.2, 0.3, 1.0])
        //    must NOT be skipped by stale last_words cache; deadzone must also compare vs live 0.8!
        assert_eq!(fret_fast_channel_write(ingress, 0, &0.4f32, 1), FRET_OK);
        assert_eq!(
            fret_fast_channel_write(ingress, 1, custom_bg.as_ptr(), 4),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_tick(
                &mut *host.pool,
                host.context,
                host.session,
                &mut mask,
                &mut count,
            ),
            FRET_OK
        );
        assert_eq!((mask, count), (0b11, 2));
        let restored = packet_instances(host.frame());
        assert!(
            restored.iter().any(|inst| {
                (inst.params[0] - 0.4).abs() < 1e-6 && inst.color == [0.1, 0.2, 0.3, 1.0]
            }),
            "FastChannel must restore overwritten opacity & bg: {restored:?}"
        );
    }
}

#[test]
fn fast_channel_concurrent_producer_latest_wins_across_threads() {
    let mut host = Host::new(FretSessionDesc::default());
    assert_eq!(host.load(&Asset::compile()), FRET_OK);
    host.frame();
    let target = host.find("target");

    let mut ingress_ptr = ptr::null();
    unsafe {
        assert_eq!(
            fret_session_fast_channel(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelDesc {
                    lane_count: 64,
                    ..Default::default()
                },
                &mut ingress_ptr,
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_bind(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelBindDesc {
                    lane: 0,
                    target: FRET_FAST_TARGET_TRANSLATION,
                    node: target,
                    ..Default::default()
                },
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_fast_channel_bind(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelBindDesc {
                    lane: 63,
                    target: FRET_FAST_TARGET_OPACITY,
                    node: target,
                    ..Default::default()
                },
            ),
            FRET_OK
        );
    }

    let ingress = unsafe { &*ingress_ptr };
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            for step in 0..10_000u32 {
                let offset = (step % 200) as f32;
                let x = 20.0 + offset;
                let y = 10.0 + offset;
                let opacity = if step == 9_999 {
                    0.35
                } else {
                    0.2 + (step % 7) as f32 * 0.1
                };
                let writes = [
                    FretFastChannelWrite {
                        lane: 0,
                        count: 2,
                        values: [x, y, 0.0, 0.0],
                    },
                    FretFastChannelWrite {
                        lane: 63,
                        count: 1,
                        values: [opacity, 0.0, 0.0, 0.0],
                    },
                ];
                // Wait-free latest-wins: producer NEVER receives FRET_ERR_CAPACITY!
                unsafe {
                    assert_eq!(
                        fret_fast_channel_write_batch(ingress, writes.as_ptr(), writes.len()),
                        FRET_OK
                    );
                }
            }
            done.store(true, Ordering::Release);
        });
        while !done.load(Ordering::Acquire) {
            let mut mask = 0u64;
            unsafe {
                assert_eq!(
                    fret_session_fast_channel_tick(
                        &mut *host.pool,
                        host.context,
                        host.session,
                        &mut mask,
                        ptr::null_mut(),
                    ),
                    FRET_OK
                );
            }
        }
        // Final drain after producer completion guarantees latest sample is applied.
        unsafe {
            assert_eq!(
                fret_session_fast_channel_tick(
                    &mut *host.pool,
                    host.context,
                    host.session,
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                FRET_OK
            );
        }
    });

    // Final step 9999 -> offset = 199 => translate (219, 209), so 40x25 box occupies x:219..259, y:209..234.
    assert_eq!(host.hit(230.0, 220.0), target);
    assert_ne!(host.hit(10.0, 10.0), target);
    let packet = host.frame();
    let instances = packet_instances(packet);
    assert!(
        instances
            .iter()
            .any(|inst| (inst.params[0] - 0.35).abs() < 1e-6),
        "{instances:?}"
    );
}
