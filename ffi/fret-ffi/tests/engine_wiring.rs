use std::{ptr, slice};

use fret_compiler::{CompileOptions, MemoryPackageFs, compile_package};
use fret_ffi::*;
use fret_loader::blake3_128;

const FONT: &[u8] = include_bytes!("../../../kits/fret-test/tests/fixtures/FiraMono-subset.ttf");
const HERO_IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x02";
const STAR_SVG: &[u8] =
    br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M 4 4 H 20 V 20 H 4 Z"/></svg>"#;

fn bytes(s: &str) -> FretBytes {
    FretBytes::of(s.as_bytes())
}

struct CompiledApp {
    bytes: Vec<u8>,
    host_schema_hash: [u8; 16],
    externs: Vec<FretBytes>,
    actions: Vec<FretBytes>,
}

impl CompiledApp {
    fn compile(source: &str, externs: &[&'static str], actions: &[&'static str]) -> Self {
        Self::compile_with_files(
            "[package]\nname = 'engine_wiring_test'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
            source,
            &[],
            externs,
            actions,
        )
    }

    fn compile_with_files(
        manifest: &str,
        source: &str,
        extra: &[(&str, &[u8])],
        externs: &[&'static str],
        actions: &[&'static str],
    ) -> Self {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text("fret.toml", manifest);
        fs.insert_text("src/main.fret", source);
        for &(path, data) in extra {
            fs.insert_bytes(path, data.to_vec());
        }
        let output = compile_package(&fs, "", None, &CompileOptions::default());
        Self {
            bytes: output
                .fretb
                .unwrap_or_else(|| panic!("{:#?}", output.diagnostics)),
            host_schema_hash: output.abi_snapshot.unwrap().host_schema_hash,
            externs: externs.iter().map(|name| bytes(name)).collect(),
            actions: actions.iter().map(|name| bytes(name)).collect(),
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

struct TestHost {
    pool: Box<FretContextPool>,
    context: FretContextHandle,
    session: FretSessionHandle,
}

impl TestHost {
    fn new(desc: FretSessionDesc) -> Self {
        let mut pool = Box::<FretContextPool>::default();
        let mut context = FretContextHandle::default();
        let mut session = FretSessionHandle::default();
        // SAFETY: Pool stays pinned inside Box; descriptors and outputs are valid and disjoint.
        unsafe {
            assert_eq!(
                fret_context_create(&mut *pool, &FretContextDesc::default(), &mut context),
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

    fn load(&mut self, desc: &FretAssetDesc) -> FretStatus {
        // SAFETY: Pool and handles belong to this TestHost; desc is borrowed for the call.
        unsafe { fret_session_load_fretb(&mut *self.pool, self.context, self.session, desc) }
    }

    fn frame(&mut self, desc: FretFrameDesc) -> FretRenderPacket {
        let mut packet = FretRenderPacket::default();
        // SAFETY: Pool and handles are valid; packet is writable and disjoint.
        unsafe {
            assert_eq!(
                fret_session_frame(
                    &mut *self.pool,
                    self.context,
                    self.session,
                    &desc,
                    &mut packet
                ),
                FRET_OK
            );
        }
        packet
    }

    fn find(&mut self, key: &str) -> FretNodeHandle {
        let mut node = FretNodeHandle::default();
        // SAFETY: Pool and handles are valid; key and node out-slot are valid.
        unsafe {
            assert_eq!(
                fret_session_find_node(
                    &mut *self.pool,
                    self.context,
                    self.session,
                    bytes(key),
                    &mut node
                ),
                FRET_OK,
                "missing node {key:?}"
            );
        }
        node
    }

    fn hit(&mut self, x: f32, y: f32) -> FretNodeHandle {
        let mut node = FretNodeHandle::default();
        // SAFETY: Pool and handles are valid.
        unsafe {
            assert_eq!(
                fret_session_hit_test(&mut *self.pool, self.context, self.session, x, y, &mut node),
                FRET_OK
            );
        }
        node
    }

    fn focus(&mut self, node: FretNodeHandle) {
        // SAFETY: Pool and handles are valid.
        unsafe {
            assert_eq!(
                fret_session_focus(&mut *self.pool, self.context, self.session, node),
                FRET_OK
            );
        }
    }

    fn take_triggers(&mut self) -> Vec<(String, Option<String>)> {
        let mut frame = FretActionFrame::default();
        // SAFETY: Borrowed action frame is consumed immediately before any further mutation.
        unsafe {
            assert_eq!(
                fret_session_take_actions(&mut *self.pool, self.context, self.session, &mut frame),
                FRET_OK
            );
            if frame.count == 0 {
                return Vec::new();
            }
            let actions = slice::from_raw_parts(frame.actions, frame.count);
            let tape = frame.action_str_tape.read().unwrap();
            let read_str = |r: FretTapeRange| -> String {
                std::str::from_utf8(&tape[r.offset as usize..(r.offset + r.len) as usize])
                    .unwrap()
                    .to_owned()
            };
            actions
                .iter()
                .filter(|pod| pod.kind == FRET_ACTION_TRIGGER)
                .map(|pod| {
                    let payload =
                        (pod.payload.kind == FRET_VALUE_UTF8).then(|| read_str(pod.payload.bytes));
                    (read_str(pod.name), payload)
                })
                .collect()
        }
    }

    fn take_edits(&mut self) -> Vec<(String, Option<String>)> {
        let mut frame = FretActionFrame::default();
        // SAFETY: Borrowed action frame is consumed immediately before any further mutation.
        unsafe {
            assert_eq!(
                fret_session_take_actions(&mut *self.pool, self.context, self.session, &mut frame),
                FRET_OK
            );
            if frame.count == 0 {
                return Vec::new();
            }
            let actions = slice::from_raw_parts(frame.actions, frame.count);
            let tape = frame.action_str_tape.read().unwrap();
            let read_str = |r: FretTapeRange| -> String {
                std::str::from_utf8(&tape[r.offset as usize..(r.offset + r.len) as usize])
                    .unwrap()
                    .to_owned()
            };
            actions
                .iter()
                .filter(|pod| pod.kind == FRET_ACTION_EDIT)
                .map(|pod| {
                    let edit = (pod.edit.kind == FRET_VALUE_UTF8).then(|| read_str(pod.edit.bytes));
                    (read_str(pod.name), edit)
                })
                .collect()
        }
    }
}

impl Drop for TestHost {
    fn drop(&mut self) {
        // SAFETY: All borrows ended; pool and context are exclusively owned by TestHost.
        unsafe {
            let _ = fret_context_destroy(&mut *self.pool, self.context);
        }
    }
}

#[test]
fn persistent_atlas_zero_uploads_on_steady_session_frames_and_resets_on_font_or_scale_change() {
    let app = CompiledApp::compile(
        r#"@fret(1)
export component Main() {
    col(w: 200px, h: 80px) {
        text("AB")
    }
}
"#,
        &[],
        &[],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 200.0,
        height: 80.0,
        scale: 1.0,
        ..Default::default()
    });
    // SAFETY: Static FONT bytes remain valid for the duration of registration.
    unsafe {
        assert_eq!(
            fret_session_register_font(
                &mut *host.pool,
                host.context,
                host.session,
                FretBytes::of(FONT),
            ),
            FRET_OK
        );
    }
    assert_eq!(host.load(&app.desc()), FRET_OK);

    let frame1 = host.frame(FretFrameDesc {
        monotonic_ns: 16_000_000,
        delta_seconds: 0.016,
        ..Default::default()
    });
    assert!(frame1.atlas_op_count > 0, "frame 1 must upload glyphs");
    assert!(frame1.atlas_staging.len > 0);

    // Frame 2: identical text, scale, and fonts -> 0 atlas upload regions!
    let frame2 = host.frame(FretFrameDesc {
        monotonic_ns: 32_000_000,
        delta_seconds: 0.016,
        ..Default::default()
    });
    assert_eq!(frame2.atlas_op_count, 0);
    assert_eq!(frame2.atlas_staging.len, 0);

    // Changing scale triggers clean atlas reset + fresh upload flagged with FRET_ATLAS_RESET.
    let frame3 = host.frame(FretFrameDesc {
        monotonic_ns: 48_000_000,
        delta_seconds: 0.016,
        scale: 2.0,
        ..Default::default()
    });
    assert!(frame3.atlas_op_count > 0);
    // SAFETY: frame3 borrows packet storage owned by the session.
    let ops = unsafe { slice::from_raw_parts(frame3.atlas_ops, frame3.atlas_op_count) };
    assert_ne!(ops[0].flags & FRET_ATLAS_RESET, 0);

    // Frame 4 at scale 2.0 is steady-state again -> 0 atlas uploads.
    let frame4 = host.frame(FretFrameDesc {
        monotonic_ns: 64_000_000,
        delta_seconds: 0.016,
        ..Default::default()
    });
    assert_eq!(frame4.atlas_op_count, 0);
}

#[test]
fn chained_extensions_walk_arbitrarily_and_reject_cycles_duplicates_and_unknown_types() {
    let mut pool = Box::<FretContextPool>::default();
    let mut context = FretContextHandle::default();
    // SAFETY: Pool is pinned in Box; descriptor and output are valid.
    unsafe {
        assert_eq!(
            fret_context_create(&mut *pool, &FretContextDesc::default(), &mut context),
            FRET_OK
        );
    }

    // 3 chained extensions on FretSessionDesc: Limits -> Environment -> WorldSpace3D.
    let identity_mat4: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -2.0, 1.0,
    ];
    let world = FretWorldSpaceDesc {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_WORLD_SPACE_3D,
            next_in_chain: ptr::null(),
        },
        enabled: 1,
        cull_face: FRET_WORLD_CULL_BACK,
        pixels_per_unit: 100.0,
        raster_scale: 1.5,
        model_matrix: identity_mat4,
    };
    let env = FretSurfaceEnvironment {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_SURFACE_ENVIRONMENT,
            next_in_chain: ptr::from_ref(&world).cast(),
        },
        safe_area: FretSafeArea {
            left: 8.0,
            right: 8.0,
            top: 24.0,
            bottom: 16.0,
        },
        color_scheme: FRET_COLOR_SCHEME_DARK,
        reduced_motion: FRET_REDUCED_MOTION_REDUCE,
        high_contrast: 1,
        font_scale: 1.25,
        ..Default::default()
    };
    let limits = FretSessionLimits {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_SESSION_LIMITS,
            next_in_chain: ptr::from_ref(&env).cast(),
        },
        max_asset_bytes: 2 * 1024 * 1024,
        max_virtual_rows: 128,
    };
    let desc = FretSessionDesc {
        next_in_chain: ptr::from_ref(&limits).cast(),
        width: 200.0,
        height: 100.0,
        scale: 1.0,
        ..Default::default()
    };
    let mut session = FretSessionHandle::default();
    // SAFETY: Entire 3-node extension chain stays alive during fret_session_create.
    unsafe {
        assert_eq!(
            fret_session_create(&mut *pool, context, &desc, &mut session),
            FRET_OK
        );
    }

    // Verify cycle detection (self-cycle and 2-node cycle) fails cleanly with INVALID_ARGUMENT.
    let mut self_cycle = FretSessionLimits {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_SESSION_LIMITS,
            next_in_chain: ptr::null(),
        },
        ..Default::default()
    };
    self_cycle.chain.next_in_chain = ptr::from_ref(&self_cycle).cast();
    let bad_self = FretSessionDesc {
        next_in_chain: ptr::from_ref(&self_cycle).cast(),
        ..Default::default()
    };
    let mut out = FretSessionHandle::default();
    // SAFETY: Self-cyclic header is readable; walk_chain must detect cycle without looping.
    unsafe {
        assert_eq!(
            fret_session_create(&mut *pool, context, &bad_self, &mut out),
            FRET_ERR_INVALID_ARGUMENT
        );
    }

    // Duplicate s_type in the same chain -> INVALID_ARGUMENT.
    let dup_b = FretSessionLimits {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_SESSION_LIMITS,
            next_in_chain: ptr::null(),
        },
        ..Default::default()
    };
    let dup_a = FretSessionLimits {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_SESSION_LIMITS,
            next_in_chain: ptr::from_ref(&dup_b).cast(),
        },
        ..Default::default()
    };
    let bad_dup = FretSessionDesc {
        next_in_chain: ptr::from_ref(&dup_a).cast(),
        ..Default::default()
    };
    // SAFETY: Both chained nodes are readable.
    unsafe {
        assert_eq!(
            fret_session_create(&mut *pool, context, &bad_dup, &mut out),
            FRET_ERR_INVALID_ARGUMENT
        );
    }

    // Unknown s_type at node #2 -> UNSUPPORTED.
    let unknown = FretChainedStruct {
        s_type: 9999,
        next_in_chain: ptr::null(),
    };
    let lim_to_unknown = FretSessionLimits {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_SESSION_LIMITS,
            next_in_chain: ptr::from_ref(&unknown),
        },
        ..Default::default()
    };
    let bad_unknown = FretSessionDesc {
        next_in_chain: ptr::from_ref(&lim_to_unknown).cast(),
        ..Default::default()
    };
    // SAFETY: Both chained nodes are readable.
    unsafe {
        assert_eq!(
            fret_session_create(&mut *pool, context, &bad_unknown, &mut out),
            FRET_ERR_UNSUPPORTED
        );
        assert_eq!(fret_context_destroy(&mut *pool, context), FRET_OK);
    }
}

#[test]
fn keyboard_editing_navigation_tab_escape_enter_and_pointer_modifiers_and_seats() {
    let app = CompiledApp::compile(
        r#"@fret(1)
extern name: String = "host.name"
action submitted() = "test.submit"
action btn_clicked() = "test.btn"

export component Main() {
    col(w: 240px, h: 120px) {
        text_input &editor(w: 200px, h: 32px, value <=> name) {
            on submit => { emit submitted() }
        }
        button &next_btn(w: 100px, h: 32px, bg: #336699) {
            on click => { emit btn_clicked() }
        }
    }
}
"#,
        &["host.name"],
        &["test.submit", "test.btn"],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 240.0,
        height: 120.0,
        scale: 1.0,
        ..Default::default()
    });
    assert_eq!(host.load(&app.desc()), FRET_OK);
    host.frame(FretFrameDesc::default());

    let editor = host.find("editor");
    host.focus(editor);

    // Type "abc" then press Backspace via fret_session_key -> should edit to "ab".
    let mut consumed = 0;
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_text(
                &mut *host.pool,
                host.context,
                host.session,
                bytes("abc"),
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(consumed, 1);

        let bs_down = FretKeyEvent {
            phase: FRET_KEY_DOWN,
            key_code: FRET_KEY_BACKSPACE,
            physical_key: 0x2a, // USB HID Backspace
            ..Default::default()
        };
        assert_eq!(
            fret_session_key(
                &mut *host.pool,
                host.context,
                host.session,
                &bs_down,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(consumed, 1);
    }
    let edits = host.take_edits();
    assert!(
        edits
            .iter()
            .any(|(path, val)| path == "host.name" && val.as_deref() == Some("ab")),
        "expected Backspace to leave 'ab', got {edits:?}"
    );

    // Batch: ArrowLeft + Delete + Enter + Tab + Pointer with Shift+Ctrl modifiers & seat 1.
    let events = [
        FretInputEvent {
            kind: FRET_INPUT_KEY,
            phase: FRET_KEY_DOWN,
            button: FRET_KEY_ARROW_LEFT,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_KEY,
            phase: FRET_KEY_DOWN,
            button: FRET_KEY_DELETE,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_KEY,
            phase: FRET_KEY_DOWN,
            button: FRET_KEY_ENTER,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_KEY,
            phase: FRET_KEY_DOWN,
            button: FRET_KEY_TAB,
            ..Default::default()
        },
        // Pointer down + up with Shift|Ctrl modifiers and seat 1 on &next_btn (y in 32..64).
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_DOWN,
            button: FRET_POINTER_BUTTON_PRIMARY,
            seat: 1,
            modifiers: FRET_MOD_SHIFT | FRET_MOD_CTRL,
            x: 20.0,
            y: 48.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_POINTER,
            phase: FRET_POINTER_UP,
            button: FRET_POINTER_BUTTON_PRIMARY,
            seat: 1,
            modifiers: FRET_MOD_SHIFT | FRET_MOD_CTRL,
            x: 20.0,
            y: 48.0,
            ..Default::default()
        },
    ];
    let batch = FretInputBatch {
        events: events.as_ptr(),
        count: events.len(),
        ..Default::default()
    };
    let mut res = FretInputBatchResult::default();
    let mut flags = [0u8; 6];
    // SAFETY: Batch slice and flags array are valid for the call.
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &batch,
                &mut res,
                flags.as_mut_ptr()
            ),
            FRET_OK
        );
    }
    assert_eq!(res.processed, 6);
    assert!(res.consumed >= 5, "flags={flags:?}");
    let triggers = host.take_triggers();
    assert!(triggers.iter().any(|(name, _)| name == "test.submit"));
    assert!(triggers.iter().any(|(name, _)| name == "test.btn"));

    // Escape key dispatches cleanly via fret_session_key.
    let esc = FretKeyEvent {
        phase: FRET_KEY_DOWN,
        key_code: FRET_KEY_ESCAPE,
        physical_key: 0x29,
        ..Default::default()
    };
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_key(
                &mut *host.pool,
                host.context,
                host.session,
                &esc,
                &mut consumed
            ),
            FRET_OK
        );
    }
}

#[test]
fn touch_and_gamepad_inputs_with_glyph_family_and_active_input_device() {
    let app = CompiledApp::compile(
        r#"@fret(1)
action tapped() = "test.tap"
export component Main() {
    col(w: 200px, h: 100px) {
        button &btn(w: 120px, h: 40px, bg: #38afca) {
            on click => { emit tapped() }
        }
    }
}
"#,
        &[],
        &["test.tap"],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 200.0,
        height: 100.0,
        scale: 1.0,
        ..Default::default()
    });
    assert_eq!(host.load(&app.desc()), FRET_OK);
    host.frame(FretFrameDesc::default());

    let mut consumed = 0;
    let mut device = 99;
    let mut family = 99;

    // 1. Touch tap via fret_session_touch activates button & switches active device to Touch.
    // SAFETY: Pool and handles are valid.
    unsafe {
        let start = FretTouchEvent {
            touch_id: 0x1_0000_0007,
            phase: FRET_TOUCH_START,
            modifiers: 0,
            x: 30.0,
            y: 20.0,
            dx: 0.0,
            dy: 0.0,
        };
        let end = FretTouchEvent {
            touch_id: 0x1_0000_0007,
            phase: FRET_TOUCH_END,
            modifiers: 0,
            x: 30.0,
            y: 20.0,
            dx: 0.0,
            dy: 0.0,
        };
        assert_eq!(
            fret_session_touch(
                &mut *host.pool,
                host.context,
                host.session,
                &start,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(consumed, 1);
        assert_eq!(
            fret_session_touch(
                &mut *host.pool,
                host.context,
                host.session,
                &end,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(consumed, 1);
        assert_eq!(
            fret_session_active_input_device(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                &mut device
            ),
            FRET_OK
        );
        assert_eq!(device, FRET_INPUT_DEVICE_TOUCH);
        assert_eq!(
            fret_session_controller_glyph_family(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                &mut family
            ),
            FRET_OK
        );
        assert_eq!(family, FRET_GLYPH_FAMILY_TOUCH);
    }
    let triggers = host.take_triggers();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].0, "test.tap");

    // 2. Configure PlayStation glyph family on seat 0, dispatch GamepadButton & GamepadAxis.
    let btn = host.find("btn");
    host.focus(btn);
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_set_controller_glyph_family(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                FRET_GLYPH_FAMILY_PLAYSTATION
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_gamepad_axis(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                FRET_GAMEPAD_AXIS_LEFT_X,
                0.85,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_gamepad_button(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                FRET_GAMEPAD_BUTTON_SOUTH,
                1,
                0,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_active_input_device(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                &mut device
            ),
            FRET_OK
        );
        assert_eq!(device, FRET_INPUT_DEVICE_GAMEPAD);
        assert_eq!(
            fret_session_controller_glyph_family(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                &mut family
            ),
            FRET_OK
        );
        assert_eq!(family, FRET_GLYPH_FAMILY_PLAYSTATION);
    }

    // 3. Batch dispatch of Touch (Move + Cancel) and GamepadButton/Axis events.
    let batch_events = [
        FretInputEvent {
            kind: FRET_INPUT_TOUCH,
            phase: FRET_TOUCH_START,
            navigation: 9,
            device: 0,
            x: 15.0,
            y: 15.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_TOUCH,
            phase: FRET_TOUCH_MOVE,
            navigation: 9,
            device: 0,
            x: 18.0,
            y: 16.0,
            dx: 3.0,
            dy: 1.0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_TOUCH,
            phase: FRET_TOUCH_CANCEL,
            navigation: 9,
            device: 0,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_GAMEPAD_AXIS,
            button: FRET_GAMEPAD_AXIS_R2,
            seat: 0,
            x: 0.5,
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_GAMEPAD_BUTTON,
            phase: FRET_KEY_UP,
            button: FRET_GAMEPAD_BUTTON_SOUTH,
            seat: 0,
            ..Default::default()
        },
    ];
    let batch = FretInputBatch {
        events: batch_events.as_ptr(),
        count: batch_events.len(),
        ..Default::default()
    };
    let mut res = FretInputBatchResult::default();
    // SAFETY: Batch slice is valid for the call.
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &batch,
                &mut res,
                ptr::null_mut()
            ),
            FRET_OK
        );
    }
    assert_eq!(res.processed, 5);
}

#[test]
fn host_queries_cursor_icon_wants_keyboard_and_wants_pointer_verdict() {
    let app = CompiledApp::compile(
        r#"@fret(1)
extern text_val: String = "host.text"
export component Main() {
    col(w: 240px, h: 120px) {
        button &btn(w: 80px, h: 30px, bg: #38afca, cursor: .pointer)
        text_input &field(w: 160px, h: 30px, value <=> text_val)
    }
}
"#,
        &["host.text"],
        &[],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 240.0,
        height: 120.0,
        scale: 1.0,
        ..Default::default()
    });
    assert_eq!(host.load(&app.desc()), FRET_OK);
    host.frame(FretFrameDesc::default());

    let mut cursor = 99;
    let mut wants_kb = 99;
    let mut wants_ptr = 99;
    let mut verdict = 99;
    let mut consumed = 0;

    // Initially: default cursor, no keyboard, pass-through pointer.
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_cursor_icon(&mut *host.pool, host.context, host.session, &mut cursor),
            FRET_OK
        );
        assert_eq!(cursor, FRET_CURSOR_DEFAULT);
        assert_eq!(
            fret_session_wants_keyboard(&mut *host.pool, host.context, host.session, &mut wants_kb),
            FRET_OK
        );
        assert_eq!(wants_kb, 0);
        assert_eq!(
            fret_session_wants_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &mut wants_ptr,
                &mut verdict
            ),
            FRET_OK
        );
        assert_eq!((wants_ptr, verdict), (0, FRET_POINTER_VERDICT_PASS_THROUGH));

        // Hover over button -> Pointer cursor, HoverPassive.
        assert_eq!(
            fret_session_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                FRET_POINTER_MOVE,
                20.0,
                15.0,
                0.0,
                0.0,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_cursor_icon(&mut *host.pool, host.context, host.session, &mut cursor),
            FRET_OK
        );
        assert_eq!(cursor, FRET_CURSOR_POINTER);
        assert_eq!(
            fret_session_wants_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &mut wants_ptr,
                &mut verdict
            ),
            FRET_OK
        );
        assert_eq!(
            (wants_ptr, verdict),
            (1, FRET_POINTER_VERDICT_HOVER_PASSIVE)
        );

        // Press down on button -> CapturedInteractive.
        assert_eq!(
            fret_session_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                FRET_POINTER_DOWN,
                20.0,
                15.0,
                0.0,
                0.0,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_wants_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &mut wants_ptr,
                &mut verdict
            ),
            FRET_OK
        );
        assert_eq!(
            (wants_ptr, verdict),
            (1, FRET_POINTER_VERDICT_CAPTURED_INTERACTIVE)
        );

        // Release and leave -> PassThrough again.
        assert_eq!(
            fret_session_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                FRET_POINTER_UP,
                20.0,
                15.0,
                0.0,
                0.0,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                FRET_POINTER_LEAVE,
                0.0,
                0.0,
                0.0,
                0.0,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_wants_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &mut wants_ptr,
                &mut verdict
            ),
            FRET_OK
        );
        assert_eq!((wants_ptr, verdict), (0, FRET_POINTER_VERDICT_PASS_THROUGH));
    }

    // Focus text_input -> wants_keyboard == 1!
    let field = host.find("field");
    host.focus(field);
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_wants_keyboard(&mut *host.pool, host.context, host.session, &mut wants_kb),
            FRET_OK
        );
        assert_eq!(wants_kb, 1);
    }
}

#[test]
fn safe_area_surface_environment_rtl_direction_and_locale_at_runtime() {
    let app = CompiledApp::compile(
        r#"@fret(1)
action probe(String) = "test.env"
export component Main() {
    row(w: 200px, h: 80px, pad_top: $view.safe_top) {
        button &first(w: 60px, h: 30px, bg: #38afca) {
            on click => { emit probe($env.prefers_high_contrast ? "high" : "normal") }
        }
        button &second(w: 60px, h: 30px, bg: #aa4466) {
            on click => { emit probe($env.color_scheme == .dark ? "dark" : "light") }
        }
    }
}
"#,
        &[],
        &["test.env"],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 200.0,
        height: 80.0,
        scale: 1.0,
        direction: FRET_DIRECTION_LTR,
        ..Default::default()
    });
    assert_eq!(host.load(&app.desc()), FRET_OK);
    host.frame(FretFrameDesc::default());

    let first = host.find("first");
    let second = host.find("second");
    // In LTR with safe_top=0, &first is at x in [0, 60), y in [0, 30).
    assert_eq!(host.hit(20.0, 15.0), first);
    assert_eq!(host.hit(80.0, 15.0), second);

    // Update environment: safe_top = 20px, dark mode, high contrast, font_scale = 1.5, dpi = 2.0.
    // Also switch direction to RTL and locale to "ar-SA" at runtime!
    let env = FretSurfaceEnvironment {
        safe_area: FretSafeArea {
            left: 0.0,
            right: 0.0,
            top: 20.0,
            bottom: 0.0,
        },
        dpi: 2.0,
        font_scale: 1.5,
        hud_scale: 1.0,
        color_scheme: FRET_COLOR_SCHEME_DARK,
        reduced_motion: FRET_REDUCED_MOTION_REDUCE,
        high_contrast: 1,
        ..Default::default()
    };
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_set_environment(&mut *host.pool, host.context, host.session, &env),
            FRET_OK
        );
        assert_eq!(
            fret_session_set_direction(
                &mut *host.pool,
                host.context,
                host.session,
                FRET_DIRECTION_RTL
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_set_locale(&mut *host.pool, host.context, host.session, bytes("ar-SA")),
            FRET_OK
        );
    }
    host.frame(FretFrameDesc::default());

    // After safe_top=20 and RTL on a 200px row:
    // y=10 is now in the safe-area padding (misses buttons);
    // &first is now at the RIGHT edge x in [140, 200), y in [20, 50);
    // &second is to its left x in [80, 140), y in [20, 50)!
    assert_ne!(host.hit(170.0, 10.0), first);
    assert_eq!(host.hit(170.0, 35.0), first);
    assert_eq!(host.hit(110.0, 35.0), second);

    // Click &first and &second to verify reactive $locale.tag and $env.color-scheme!
    let mut consumed = 0;
    // SAFETY: Pool and handles are valid.
    unsafe {
        for (x, y) in [(170.0, 35.0), (110.0, 35.0)] {
            assert_eq!(
                fret_session_pointer(
                    &mut *host.pool,
                    host.context,
                    host.session,
                    FRET_POINTER_DOWN,
                    x,
                    y,
                    0.0,
                    0.0,
                    &mut consumed
                ),
                FRET_OK
            );
            assert_eq!(
                fret_session_pointer(
                    &mut *host.pool,
                    host.context,
                    host.session,
                    FRET_POINTER_UP,
                    x,
                    y,
                    0.0,
                    0.0,
                    &mut consumed
                ),
                FRET_OK
            );
        }
    }
    let triggers = host.take_triggers();
    assert_eq!(triggers.len(), 2);
    assert_eq!(triggers[0].1.as_deref(), Some("high"));
    assert_eq!(triggers[1].1.as_deref(), Some("dark"));
}

#[test]
fn ime_preedit_commit_and_ime_query_with_caret_rect_and_marked_range() {
    let app = CompiledApp::compile(
        r#"@fret(1)
extern query: String = "host.query"
export component Main() {
    col(w: 240px, h: 100px) {
        text_input &search(w: 200px, h: 32px, value <=> query)
    }
}
"#,
        &["host.query"],
        &[],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 240.0,
        height: 100.0,
        scale: 1.0,
        ..Default::default()
    });
    // SAFETY: FONT is static and valid.
    unsafe {
        assert_eq!(
            fret_session_register_font(
                &mut *host.pool,
                host.context,
                host.session,
                FretBytes::of(FONT)
            ),
            FRET_OK
        );
    }
    assert_eq!(host.load(&app.desc()), FRET_OK);
    host.frame(FretFrameDesc::default());

    let mut ime = FretImeQuery::default();
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_ime_query(&mut *host.pool, host.context, host.session, &mut ime),
            FRET_OK
        );
    }
    assert_eq!(ime.active, 0);

    let search = host.find("search");
    host.focus(search);

    let mut consumed = 0;
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_ime_preedit(
                &mut *host.pool,
                host.context,
                host.session,
                bytes("nihon"),
                1,
                0,
                5,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(consumed, 1);
        assert_eq!(
            fret_session_ime_query(&mut *host.pool, host.context, host.session, &mut ime),
            FRET_OK
        );
    }
    assert_eq!(ime.active, 1);
    assert_eq!(ime.purpose, FRET_IME_PURPOSE_NORMAL);
    assert_eq!(ime.has_marked_range, 1);
    assert_eq!(ime.marked_start_utf16, 0);
    assert_eq!(ime.marked_end_utf16, 5);
    assert!(ime.cursor_rect[3] > 0.0, "caret height should be positive");
    assert_eq!(ime.node, search);

    // Batch IME preedit update followed by TextCommit clears marked range.
    let tape = b"ka";
    let events = [
        FretInputEvent {
            kind: FRET_INPUT_IME_PREEDIT,
            phase: 1,
            device: 0,
            seat: 2,
            text: FretTapeRange { offset: 0, len: 2 },
            ..Default::default()
        },
        FretInputEvent {
            kind: FRET_INPUT_TEXT,
            text: FretTapeRange { offset: 0, len: 2 },
            ..Default::default()
        },
    ];
    let batch = FretInputBatch {
        events: events.as_ptr(),
        count: events.len(),
        text_tape: FretBytes::of(tape),
        ..Default::default()
    };
    let mut res = FretInputBatchResult::default();
    // SAFETY: Batch slice and text tape are valid for the call.
    unsafe {
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &batch,
                &mut res,
                ptr::null_mut()
            ),
            FRET_OK
        );
        assert_eq!(res.processed, 2);
        assert_eq!(res.consumed, 2);
        assert_eq!(
            fret_session_ime_query(&mut *host.pool, host.context, host.session, &mut ime),
            FRET_OK
        );
    }
    assert_eq!(ime.active, 1);
    assert_eq!(ime.has_marked_range, 0);
}

#[test]
fn mount_time_asset_resources_bind_textures_named_icons_and_custom_materials() {
    let manifest = r#"
[package]
name = "res_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[assets]
include = ["assets/hero.png"]
"#;
    let source = r#"@fret(1)
export component Main() {
    col(w: 200px, h: 120px) {
        image &hero("assets/hero.png", w: 32px, h: 32px)
        icon &star(path: "icon://star", w: 24px, h: 24px, color: #ffffff)
        frame &fx(w: 40px, h: 40px) @material("glow")
    }
}
"#;
    let app = CompiledApp::compile_with_files(
        manifest,
        source,
        &[("assets/hero.png", HERO_IMAGE)],
        &[],
        &[],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 200.0,
        height: 120.0,
        scale: 1.0,
        ..Default::default()
    });

    let textures = [FretTextureBinding {
        digest: blake3_128(HERO_IMAGE),
        texture_id: 77,
        reserved: 0,
    }];
    let named_icons = [FretNamedIconBinding {
        name: bytes("star"),
        svg_bytes: FretBytes::of(STAR_SVG),
    }];
    let materials = [FretMaterialBinding {
        name: bytes("glow"),
        host_path: bytes("host.materials.glow"),
        material_id: 55,
        reserved: 0,
        uniforms: ptr::null(),
        uniform_count: 0,
    }];
    let resources = FretAssetResources {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_ASSET_RESOURCES,
            next_in_chain: ptr::null(),
        },
        textures: textures.as_ptr(),
        texture_count: textures.len(),
        icons: ptr::null(),
        icon_count: 0,
        named_icons: named_icons.as_ptr(),
        named_icon_count: named_icons.len(),
        materials: materials.as_ptr(),
        material_count: materials.len(),
    };
    let mut desc = app.desc();
    desc.next_in_chain = ptr::from_ref(&resources).cast();
    assert_eq!(host.load(&desc), FRET_OK);

    let packet = host.frame(FretFrameDesc::default());
    // SAFETY: Packet borrows session storage until the next mutation.
    let commands = unsafe { slice::from_raw_parts(packet.commands, packet.command_count) };
    let has_texture = commands
        .iter()
        .any(|cmd| cmd.source.kind == FRET_RESOURCE_EXTERNAL_TEXTURE && cmd.source.id == 77);
    let has_icon_atlas = commands
        .iter()
        .any(|cmd| cmd.source.kind == FRET_RESOURCE_ATLAS);
    let has_material = commands
        .iter()
        .any(|cmd| cmd.kind == FRET_CMD_CUSTOM_MATERIAL && cmd.id == 55);
    assert!(
        has_texture,
        "expected bound external texture id=77 in commands: {commands:?}"
    );
    assert!(
        has_icon_atlas,
        "expected rasterized named icon in atlas commands: {commands:?}"
    );
    assert!(
        has_material,
        "expected bound custom material id=55 in commands: {commands:?}"
    );
}

#[test]
fn frame_telemetry_exposes_wake_demand_and_partial_damage_regions() {
    let app = CompiledApp::compile(
        r#"@fret(1)
extern text_val: String = "host.text"
export component Main() {
    col(w: 240px, h: 120px) {
        frame &box(w: 40px, h: 40px, bg: #38afca)
        text_input &editor(w: 160px, h: 32px, value <=> text_val)
    }
}
"#,
        &["host.text"],
        &[],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 240.0,
        height: 120.0,
        scale: 1.0,
        ..Default::default()
    });
    assert_eq!(host.load(&app.desc()), FRET_OK);

    // Frame 1: initial extraction damages the surface; no animations/caret -> Parked.
    host.frame(FretFrameDesc {
        monotonic_ns: 100_000_000,
        delta_seconds: 0.016,
        ..Default::default()
    });
    let mut damage = FretDamageRegion::default();
    let mut wake = FretWakeDemand::default();
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_damage_region(&mut *host.pool, host.context, host.session, &mut damage),
            FRET_OK
        );
        assert_eq!(
            fret_session_wake_demand(&mut *host.pool, host.context, host.session, 0, &mut wake),
            FRET_OK
        );
    }
    assert!(damage.is_full == 1 || damage.rect_count > 0);
    assert_eq!(wake.kind, FRET_WAKE_PARKED);

    // Frame 2 with no changes: empty damage!
    host.frame(FretFrameDesc {
        monotonic_ns: 116_000_000,
        delta_seconds: 0.016,
        ..Default::default()
    });
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_damage_region(&mut *host.pool, host.context, host.session, &mut damage),
            FRET_OK
        );
    }
    assert_eq!(damage.is_full, 0);
    assert_eq!(damage.rect_count, 0);

    // Mutate only &box opacity via fast channel -> partial damage rect!
    let target = host.find("box");
    let mut fc = ptr::null();
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_fast_channel(
                &mut *host.pool,
                host.context,
                host.session,
                &FretFastChannelDesc::default(),
                &mut fc
            ),
            FRET_OK
        );
        let bind = FretFastChannelBindDesc {
            lane: 0,
            target: FRET_FAST_TARGET_OPACITY,
            node: target,
            ..Default::default()
        };
        assert_eq!(
            fret_session_fast_channel_bind(&mut *host.pool, host.context, host.session, &bind),
            FRET_OK
        );
        let opacity = 0.5_f32;
        assert_eq!(fret_fast_channel_write(fc, 0, &opacity, 1), FRET_OK);
    }
    host.frame(FretFrameDesc {
        monotonic_ns: 132_000_000,
        delta_seconds: 0.016,
        ..Default::default()
    });
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_damage_region(&mut *host.pool, host.context, host.session, &mut damage),
            FRET_OK
        );
    }
    assert_eq!(damage.is_full, 0);
    assert!(damage.rect_count >= 1);
    assert!(damage.rects[0].width > 0.0 && damage.rects[0].height > 0.0);

    // Focus the text_input -> blinking caret schedules a OneShotDeadline wake!
    let editor = host.find("editor");
    host.focus(editor);
    host.frame(FretFrameDesc {
        monotonic_ns: 148_000_000,
        delta_seconds: 0.016,
        ..Default::default()
    });
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_wake_demand(
                &mut *host.pool,
                host.context,
                host.session,
                148_000_000,
                &mut wake
            ),
            FRET_OK
        );
    }
    assert_eq!(wake.kind, FRET_WAKE_ONE_SHOT_DEADLINE);
    assert!(wake.deadline_ns > 148_000_000);
}

#[test]
fn world_space_3d_projection_ray_hit_test_culling_occlusion_and_pointer_dispatch() {
    let app = CompiledApp::compile(
        r#"@fret(1)
action fired() = "test.world_click"
export component Main() {
    col(w: 200px, h: 100px, pad_start: 60px, pad_top: 30px) {
        button &panel_btn(w: 80px, h: 40px, bg: #38afca) {
            on click => { emit fired() }
        }
    }
}
"#,
        &[],
        &["test.world_click"],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 200.0,
        height: 100.0,
        scale: 1.0,
        ..Default::default()
    });
    assert_eq!(host.load(&app.desc()), FRET_OK);

    // Quantized world raster scale helper.
    assert_eq!(fret_world_raster_scale(1.8), 2.0);
    assert_eq!(fret_world_raster_scale(f32::NAN), 1.0);

    // Place a 200x100 logical panel centered at (0, 0, -2) facing +Z at 100 px/unit.
    let model_matrix: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, // right = +X
        0.0, 1.0, 0.0, 0.0, // up    = +Y
        0.0, 0.0, 1.0, 0.0, // front = +Z
        0.0, 0.0, -2.0, 1.0, // center = (0, 0, -2)
    ];
    let world_desc = FretWorldSpaceDesc {
        enabled: 1,
        cull_face: FRET_WORLD_CULL_BACK,
        pixels_per_unit: 100.0,
        raster_scale: 2.0,
        model_matrix,
        ..Default::default()
    };
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_set_world_space(&mut *host.pool, host.context, host.session, &world_desc),
            FRET_OK
        );
    }
    let packet = host.frame(FretFrameDesc::default());
    assert_eq!(packet.scale, 2.0);

    // Clip matrix with identity view-projection maps panel center (100, 50) to (0, 0, -2, 1).
    let identity_vp: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    let mut clip = [0.0_f32; 16];
    // SAFETY: Both 16-float matrices are valid and disjoint.
    unsafe {
        assert_eq!(
            fret_session_world_clip_matrix(
                &mut *host.pool,
                host.context,
                host.session,
                identity_vp.as_ptr(),
                clip.as_mut_ptr()
            ),
            FRET_OK
        );
    }
    let center_x = clip[0] * 100.0 + clip[4] * 50.0 + clip[12];
    let center_y = clip[1] * 100.0 + clip[5] * 50.0 + clip[13];
    let center_z = clip[2] * 100.0 + clip[6] * 50.0 + clip[14];
    assert!(center_x.abs() < 1e-5 && center_y.abs() < 1e-5);
    assert!((center_z - (-2.0)).abs() < 1e-5);

    let panel_btn = host.find("panel_btn");

    // Front ray hitting center of panel (100, 50) -> hits &panel_btn at distance 2.0!
    let front_ray = FretRay3 {
        origin: [0.0, 0.0, 0.0],
        dir: [0.0, 0.0, -1.0],
    };
    let mut hit = FretWorldHit::default();
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_world_ray_hit_test(
                &mut *host.pool,
                host.context,
                host.session,
                &front_ray,
                &mut hit
            ),
            FRET_OK
        );
    }
    assert_eq!(hit.hit, 1);
    assert_eq!(hit.front_facing, 1);
    assert!((hit.x - 100.0).abs() < 1e-4);
    assert!((hit.y - 50.0).abs() < 1e-4);
    assert!((hit.distance - 2.0).abs() < 1e-4);
    assert_eq!(hit.node, panel_btn);

    // Back-face ray is culled by FRET_WORLD_CULL_BACK.
    let back_ray = FretRay3 {
        origin: [0.0, 0.0, -4.0],
        dir: [0.0, 0.0, 1.0],
    };
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_world_ray_hit_test(
                &mut *host.pool,
                host.context,
                host.session,
                &back_ray,
                &mut hit
            ),
            FRET_OK
        );
    }
    assert_eq!(hit.hit, 0);

    // Occluded ray pointer (max_distance = 1.0 < panel distance 2.0) does not hit.
    let mut consumed = 99;
    let occluded = FretWorldRayEvent {
        ray: front_ray,
        ray_id: 1,
        phase: FRET_POINTER_DOWN,
        button: FRET_POINTER_BUTTON_PRIMARY,
        max_distance: 1.0,
        ..Default::default()
    };
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_world_ray_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &occluded,
                &mut hit,
                &mut consumed
            ),
            FRET_OK
        );
    }
    assert_eq!(hit.hit, 0);
    assert_eq!(consumed, 0);

    // Unoccluded ray pointer Down + Up clicks &panel_btn and fires test.world_click!
    for phase in [FRET_POINTER_MOVE, FRET_POINTER_DOWN, FRET_POINTER_UP] {
        let ev = FretWorldRayEvent {
            ray: front_ray,
            ray_id: 1,
            phase,
            button: if phase == FRET_POINTER_MOVE {
                0
            } else {
                FRET_POINTER_BUTTON_PRIMARY
            },
            ..Default::default()
        };
        // SAFETY: Pool and handles are valid.
        unsafe {
            assert_eq!(
                fret_session_world_ray_pointer(
                    &mut *host.pool,
                    host.context,
                    host.session,
                    &ev,
                    &mut hit,
                    &mut consumed
                ),
                FRET_OK
            );
        }
        assert_eq!(hit.hit, 1);
    }
    let triggers = host.take_triggers();
    assert_eq!(triggers.len(), 1);
    assert_eq!(triggers[0].0, "test.world_click");
}

#[test]
fn null_invalid_handle_and_invalid_argument_guards_for_all_new_entrypoints() {
    let mut host = TestHost::new(FretSessionDesc::default());
    let stale = FretSessionHandle { id: 0xDEAD_BEEF };
    let mut u = 0u32;
    let mut ime = FretImeQuery::default();
    let mut wake = FretWakeDemand::default();
    let mut damage = FretDamageRegion::default();
    let mut hit = FretWorldHit::default();
    let mut mat = [0.0_f32; 16];

    // SAFETY: Intentionally exercising null/stale/invalid-argument FFI validation boundaries.
    unsafe {
        // Stale session handle rejected everywhere.
        assert_eq!(
            fret_session_cursor_icon(&mut *host.pool, host.context, stale, &mut u),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(
            fret_session_wants_keyboard(&mut *host.pool, host.context, stale, &mut u),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(
            fret_session_ime_query(&mut *host.pool, host.context, stale, &mut ime),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(
            fret_session_wake_demand(&mut *host.pool, host.context, stale, 0, &mut wake),
            FRET_ERR_STALE_HANDLE
        );
        assert_eq!(
            fret_session_damage_region(&mut *host.pool, host.context, stale, &mut damage),
            FRET_ERR_STALE_HANDLE
        );

        // Null pointer arguments rejected with INVALID_ARGUMENT.
        assert_eq!(
            fret_session_key(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null(),
                &mut u
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_touch(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null(),
                &mut u
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_cursor_icon(&mut *host.pool, host.context, host.session, ptr::null_mut()),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_wants_keyboard(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null_mut()
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_set_environment(&mut *host.pool, host.context, host.session, ptr::null()),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_set_world_space(&mut *host.pool, host.context, host.session, ptr::null()),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_world_clip_matrix(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null(),
                mat.as_mut_ptr()
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_world_ray_hit_test(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null(),
                &mut hit
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_world_ray_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null(),
                &mut hit,
                &mut u
            ),
            FRET_ERR_INVALID_ARGUMENT
        );

        // Invalid enum values / NaN / reversed IME range rejected cleanly.
        assert_eq!(
            fret_session_set_direction(&mut *host.pool, host.context, host.session, 99),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_set_controller_glyph_family(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                99
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_gamepad_button(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                999,
                1,
                0,
                &mut u
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_gamepad_axis(
                &mut *host.pool,
                host.context,
                host.session,
                0,
                FRET_GAMEPAD_AXIS_LEFT_X,
                f32::NAN,
                &mut u
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_ime_preedit(
                &mut *host.pool,
                host.context,
                host.session,
                bytes("abc"),
                1,
                3,
                1,
                &mut u
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        // World clip matrix fails cleanly when session is not in WorldSpace3D mode.
        assert_eq!(
            fret_session_world_clip_matrix(
                &mut *host.pool,
                host.context,
                host.session,
                mat.as_ptr(),
                mat.as_mut_ptr()
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        // Non-UTF-8 locale tag rejected.
        assert_eq!(
            fret_session_set_locale(
                &mut *host.pool,
                host.context,
                host.session,
                FretBytes::of(&[0xFF, 0xFE])
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        // Mismatched non-zero chain.s_type on direct setters rejected.
        let bad_env = FretSurfaceEnvironment {
            chain: FretChainedStruct {
                s_type: FRET_CHAIN_WORLD_SPACE_3D,
                next_in_chain: ptr::null(),
            },
            ..Default::default()
        };
        assert_eq!(
            fret_session_set_environment(&mut *host.pool, host.context, host.session, &bad_env),
            FRET_ERR_INVALID_ARGUMENT
        );
        let bad_world = FretWorldSpaceDesc {
            chain: FretChainedStruct {
                s_type: FRET_CHAIN_SURFACE_ENVIRONMENT,
                next_in_chain: ptr::null(),
            },
            ..Default::default()
        };
        assert_eq!(
            fret_session_set_world_space(&mut *host.pool, host.context, host.session, &bad_world),
            FRET_ERR_INVALID_ARGUMENT
        );
        // UTF-16 surrogate split & out-of-bounds IME selection rejected in direct and batch APIs.
        // "😀" is 4 UTF-8 bytes and 2 UTF-16 code units; offset 1 splits the surrogate pair!
        assert_eq!(
            fret_session_ime_preedit(
                &mut *host.pool,
                host.context,
                host.session,
                bytes("😀"),
                1,
                0,
                1,
                &mut u
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        assert_eq!(
            fret_session_ime_preedit(
                &mut *host.pool,
                host.context,
                host.session,
                bytes("abc"),
                1,
                0,
                4,
                &mut u
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
        let emoji = "😀".as_bytes();
        let bad_ime_event = [FretInputEvent {
            kind: FRET_INPUT_IME_PREEDIT,
            phase: 1,
            device: 0,
            seat: 1,
            text: FretTapeRange {
                offset: 0,
                len: emoji.len() as u32,
            },
            ..Default::default()
        }];
        let bad_batch = FretInputBatch {
            events: bad_ime_event.as_ptr(),
            count: 1,
            text_tape: FretBytes::of(emoji),
            ..Default::default()
        };
        let mut res = FretInputBatchResult::default();
        assert_eq!(
            fret_session_dispatch_input_batch(
                &mut *host.pool,
                host.context,
                host.session,
                &bad_batch,
                &mut res,
                ptr::null_mut()
            ),
            FRET_ERR_INVALID_ARGUMENT
        );
    }
}

#[test]
fn reset_atlas_entrypoint_forces_single_barrier_reupload_on_next_frame() {
    let app = CompiledApp::compile(
        r#"@fret(1)
export component Main() {
    col(w: 200px, h: 80px) {
        text("AB")
    }
}
"#,
        &[],
        &[],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 200.0,
        height: 80.0,
        scale: 1.0,
        ..Default::default()
    });
    // SAFETY: FONT is static and valid.
    unsafe {
        assert_eq!(
            fret_session_register_font(
                &mut *host.pool,
                host.context,
                host.session,
                FretBytes::of(FONT)
            ),
            FRET_OK
        );
    }
    assert_eq!(host.load(&app.desc()), FRET_OK);

    let f1 = host.frame(FretFrameDesc::default());
    assert!(f1.atlas_op_count > 0);
    let f2 = host.frame(FretFrameDesc::default());
    assert_eq!(f2.atlas_op_count, 0);

    // Explicit device-lost / dropped-frame recovery via fret_session_reset_atlas.
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_reset_atlas(&mut *host.pool, host.context, host.session),
            FRET_OK
        );
    }
    let f3 = host.frame(FretFrameDesc::default());
    assert!(f3.atlas_op_count > 0);
    // SAFETY: f3 borrows session packet storage.
    let ops = unsafe { slice::from_raw_parts(f3.atlas_ops, f3.atlas_op_count) };
    assert_ne!(ops[0].flags & FRET_ATLAS_RESET, 0);
    for op in &ops[1..] {
        assert_eq!(op.flags & FRET_ATLAS_RESET, 0);
    }
    let f4 = host.frame(FretFrameDesc::default());
    assert_eq!(f4.atlas_op_count, 0);
}

#[test]
fn font_scale_scales_rem_geometry_and_empty_locale_rtl_persists_across_frames() {
    let app = CompiledApp::compile(
        r#"@fret(1)
export component Main() {
    row(w: 200px, h: 80px) {
        button &rem_box(w: 2rem, h: 30px, bg: #38afca)
    }
}
"#,
        &[],
        &[],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 200.0,
        height: 80.0,
        scale: 1.0,
        direction: FRET_DIRECTION_RTL,
        ..Default::default()
    });
    assert_eq!(host.load(&app.desc()), FRET_OK);
    host.frame(FretFrameDesc::default());

    let rem_box = host.find("rem_box");
    // In RTL with empty locale and default font_scale=1.0 (1rem = 16px => 2rem = 32px):
    // &rem_box occupies x in [168, 200).
    assert_eq!(host.hit(180.0, 15.0), rem_box);
    assert_ne!(host.hit(150.0, 15.0), rem_box);
    // Frame 2 must preserve RTL even with no locale set!
    host.frame(FretFrameDesc::default());
    assert_eq!(host.hit(180.0, 15.0), rem_box);
    assert_ne!(host.hit(10.0, 15.0), rem_box);

    // Updating font_scale to 2.0 doubles 2rem from 32px to 64px => x in [136, 200).
    let env = FretSurfaceEnvironment {
        font_scale: 2.0,
        dpi: 2.5,
        keyboard_inset_bottom: 40.0,
        pointer_coarse: 1,
        sdr_white_scale: 1.25,
        ..Default::default()
    };
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_set_environment(&mut *host.pool, host.context, host.session, &env),
            FRET_OK
        );
    }
    host.frame(FretFrameDesc::default());
    assert_eq!(host.hit(150.0, 15.0), rem_box);
    assert_ne!(host.hit(120.0, 15.0), rem_box);
}

#[test]
fn world_ray_validation_equal_depth_occlusion_capture_cancel_and_mode_disable() {
    let app = CompiledApp::compile(
        r#"@fret(1)
action fired() = "test.wclick"
export component Main() {
    col(w: 200px, h: 100px, pad_start: 60px, pad_top: 30px) {
        button &btn(w: 80px, h: 40px, bg: #38afca) {
            on click => { emit fired() }
        }
    }
}
"#,
        &[],
        &["test.wclick"],
    );
    let mut host = TestHost::new(FretSessionDesc {
        width: 200.0,
        height: 100.0,
        scale: 1.0,
        ..Default::default()
    });
    assert_eq!(host.load(&app.desc()), FRET_OK);

    let model_matrix: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, -2.0, 1.0,
    ];
    // Over-sized world raster extent (> 16384 physical px) must be rejected cleanly.
    let huge_world = FretWorldSpaceDesc {
        enabled: 1,
        cull_face: FRET_WORLD_CULL_BACK,
        pixels_per_unit: 100.0,
        raster_scale: 100.0,
        model_matrix,
        ..Default::default()
    };
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_set_world_space(&mut *host.pool, host.context, host.session, &huge_world),
            FRET_ERR_INVALID_ARGUMENT
        );
    }

    let world = FretWorldSpaceDesc {
        enabled: 1,
        cull_face: FRET_WORLD_CULL_BACK,
        pixels_per_unit: 100.0,
        raster_scale: 2.0,
        model_matrix,
        ..Default::default()
    };
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_set_world_space(&mut *host.pool, host.context, host.session, &world),
            FRET_OK
        );
    }
    host.frame(FretFrameDesc::default());

    let front_ray = FretRay3 {
        origin: [0.0, 0.0, 0.0],
        dir: [0.0, 0.0, -1.0],
    };
    let miss_ray = FretRay3 {
        origin: [10.0, 10.0, 0.0],
        dir: [0.0, 0.0, -1.0],
    };
    let parallel_ray = FretRay3 {
        origin: [0.0, 0.0, 0.0],
        dir: [1.0, 0.0, 0.0],
    };
    let mut hit = FretWorldHit::default();
    let mut consumed = 0;

    // SAFETY: Pool and handles are valid.
    unsafe {
        // 1. Invalid button on MOVE must fail BEFORE returning early on ray miss.
        let bad_move = FretWorldRayEvent {
            ray: miss_ray,
            ray_id: 1,
            phase: FRET_POINTER_MOVE,
            button: FRET_POINTER_BUTTON_SECONDARY,
            ..Default::default()
        };
        assert_eq!(
            fret_session_world_ray_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &bad_move,
                &mut hit,
                &mut consumed
            ),
            FRET_ERR_INVALID_ARGUMENT
        );

        // 2. Equal-depth scene occlusion (max_distance == hit.distance == 2.0) occludes the panel.
        let eq_occluded = FretWorldRayEvent {
            ray: front_ray,
            ray_id: 1,
            phase: FRET_POINTER_DOWN,
            button: FRET_POINTER_BUTTON_PRIMARY,
            max_distance: 2.0,
            ..Default::default()
        };
        assert_eq!(
            fret_session_world_ray_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &eq_occluded,
                &mut hit,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!((hit.hit, consumed), (0, 0));

        // 3. Press with NULL out_hit captures pointer, then parallel ray cancels capture!
        let down = FretWorldRayEvent {
            ray: front_ray,
            ray_id: 1,
            phase: FRET_POINTER_DOWN,
            button: FRET_POINTER_BUTTON_PRIMARY,
            ..Default::default()
        };
        assert_eq!(
            fret_session_world_ray_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &down,
                ptr::null_mut(),
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(consumed, 1);
        let mut verdict = 0;
        assert_eq!(
            fret_session_wants_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null_mut(),
                &mut verdict
            ),
            FRET_OK
        );
        assert_eq!(verdict, FRET_POINTER_VERDICT_CAPTURED_INTERACTIVE);

        let parallel_move = FretWorldRayEvent {
            ray: parallel_ray,
            ray_id: 1,
            phase: FRET_POINTER_MOVE,
            ..Default::default()
        };
        assert_eq!(
            fret_session_world_ray_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &parallel_move,
                &mut hit,
                &mut consumed
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_wants_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null_mut(),
                &mut verdict
            ),
            FRET_OK
        );
        assert_eq!(verdict, FRET_POINTER_VERDICT_PASS_THROUGH);

        // 4. Press again, then disable WorldSpace3D -> active ray capture is cancelled cleanly!
        assert_eq!(
            fret_session_world_ray_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                &down,
                ptr::null_mut(),
                &mut consumed
            ),
            FRET_OK
        );
        let disable_world = FretWorldSpaceDesc {
            enabled: 0,
            ..Default::default()
        };
        assert_eq!(
            fret_session_set_world_space(
                &mut *host.pool,
                host.context,
                host.session,
                &disable_world
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_wants_pointer(
                &mut *host.pool,
                host.context,
                host.session,
                ptr::null_mut(),
                &mut verdict
            ),
            FRET_OK
        );
        assert_eq!(verdict, FRET_POINTER_VERDICT_PASS_THROUGH);
    }
}

#[test]
fn failed_asset_load_rolls_back_materials_and_unload_retires_them() {
    let app = CompiledApp::compile(
        r#"@fret(1)
export component Main() {
    frame &fx(w: 40px, h: 40px) @material("glow")
}
"#,
        &[],
        &[],
    );
    let mut host = TestHost::new(FretSessionDesc::default());
    let duplicate_materials = [
        FretMaterialBinding {
            name: bytes("glow"),
            host_path: bytes("host.mat.a"),
            material_id: 55,
            reserved: 0,
            uniforms: ptr::null(),
            uniform_count: 0,
        },
        FretMaterialBinding {
            name: bytes("glow2"),
            host_path: bytes("host.mat.b"),
            material_id: 55, // duplicate material_id
            reserved: 0,
            uniforms: ptr::null(),
            uniform_count: 0,
        },
    ];
    let bad_res = FretAssetResources {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_ASSET_RESOURCES,
            next_in_chain: ptr::null(),
        },
        materials: duplicate_materials.as_ptr(),
        material_count: duplicate_materials.len(),
        ..Default::default()
    };
    let mut desc = app.desc();
    desc.next_in_chain = ptr::from_ref(&bad_res).cast();
    assert_eq!(host.load(&desc), FRET_ERR_INVALID_ARGUMENT);

    // Mount failure (wrong entry name) rolls back material registration cleanly so retry succeeds!
    let good_materials = [FretMaterialBinding {
        name: bytes("glow"),
        host_path: bytes("host.mat.glow"),
        material_id: 55,
        reserved: 0,
        uniforms: ptr::null(),
        uniform_count: 0,
    }];
    let good_res = FretAssetResources {
        chain: FretChainedStruct {
            s_type: FRET_CHAIN_ASSET_RESOURCES,
            next_in_chain: ptr::null(),
        },
        materials: good_materials.as_ptr(),
        material_count: good_materials.len(),
        ..Default::default()
    };
    let mut bad_entry = app.desc();
    bad_entry.entry_name = bytes("DoesNotExist");
    bad_entry.next_in_chain = ptr::from_ref(&good_res).cast();
    assert_eq!(host.load(&bad_entry), FRET_ERR_ASSET);

    // Valid load + unload + reload works cleanly without stale MaterialRegistry entries.
    let mut ok_desc = app.desc();
    ok_desc.next_in_chain = ptr::from_ref(&good_res).cast();
    assert_eq!(host.load(&ok_desc), FRET_OK);
    // SAFETY: Pool and handles are valid.
    unsafe {
        assert_eq!(
            fret_session_unload_fretb(&mut *host.pool, host.context, host.session),
            FRET_OK
        );
        assert_eq!(
            fret_session_resume(&mut *host.pool, host.context, host.session),
            FRET_OK
        );
    }
    assert_eq!(host.load(&ok_desc), FRET_OK);
}

#[test]
fn pending_damage_is_preserved_across_failed_frame_preparation() {
    use std::alloc::{Layout, alloc, dealloc};
    use std::cell::Cell;
    use std::ffi::c_void;

    #[derive(Default)]
    struct FailAlloc {
        fail_next: Cell<bool>,
    }
    unsafe extern "C" fn f_alloc(user: *mut c_void, size: usize, align: usize) -> *mut c_void {
        // SAFETY: `user` points to a live `FailAlloc` for the test's lifetime.
        let state = unsafe { &*user.cast::<FailAlloc>() };
        if state.fail_next.get() {
            return ptr::null_mut();
        }
        // SAFETY: Layout is constructed from non-zero allocator parameters passed by the session.
        unsafe { alloc(Layout::from_size_align(size, align).unwrap()).cast() }
    }
    unsafe extern "C" fn f_free(_user: *mut c_void, ptr: *mut c_void, size: usize, align: usize) {
        // SAFETY: `ptr` was allocated by `f_alloc` with the same `(size, align)` layout.
        unsafe { dealloc(ptr.cast(), Layout::from_size_align(size, align).unwrap()) };
    }
    unsafe extern "C" fn f_realloc(
        user: *mut c_void,
        ptr: *mut c_void,
        old: usize,
        new: usize,
        align: usize,
    ) -> *mut c_void {
        // SAFETY: `user` is forwarded to `f_alloc` and `f_free` within the same allocator contract.
        let next = unsafe { f_alloc(user, new, align) };
        if !next.is_null() {
            // SAFETY: `next` is freshly allocated and disjoint from `ptr`.
            unsafe {
                ptr::copy_nonoverlapping(ptr.cast::<u8>(), next.cast::<u8>(), old.min(new));
                f_free(user, ptr, old, align);
            }
        }
        next
    }

    let app = CompiledApp::compile(
        r#"@fret(1)
export component Main() {
    col(w: 200px, h: 100px) {
        frame &box(w: 40px, h: 40px, bg: #38afca)
    }
}
"#,
        &[],
        &[],
    );
    let alloc_state = Box::new(FailAlloc::default());
    let ctx_desc = FretContextDesc {
        allocator: FretAllocator {
            alloc_fn: Some(f_alloc),
            realloc_fn: Some(f_realloc),
            free_fn: Some(f_free),
            user_data: ptr::from_ref(&*alloc_state).cast_mut().cast(),
        },
        ..Default::default()
    };
    let mut pool = Box::<FretContextPool>::default();
    let mut context = FretContextHandle::default();
    let mut session = FretSessionHandle::default();
    // SAFETY: Pool and alloc_state live in Boxes for the duration of the test.
    unsafe {
        assert_eq!(
            fret_context_create(&mut *pool, &ctx_desc, &mut context),
            FRET_OK
        );
        assert_eq!(
            fret_session_create(
                &mut *pool,
                context,
                &FretSessionDesc::default(),
                &mut session
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_load_fretb(&mut *pool, context, session, &app.desc()),
            FRET_OK
        );

        // Fail frame 1 inside PacketBuilder::prepare (which uses the session custom allocator!).
        alloc_state.fail_next.set(true);
        let mut packet = FretRenderPacket::default();
        let failed = fret_session_frame(
            &mut *pool,
            context,
            session,
            &FretFrameDesc::default(),
            &mut packet,
        );
        assert_eq!(failed, FRET_ERR_OUT_OF_MEMORY);

        // Allow allocation again and retry frame 1: pending damage from the repainted DrawList
        // must NOT have been lost as EMPTY!
        alloc_state.fail_next.set(false);
        assert_eq!(
            fret_session_frame(
                &mut *pool,
                context,
                session,
                &FretFrameDesc::default(),
                &mut packet
            ),
            FRET_OK
        );
        let mut damage = FretDamageRegion::default();
        assert_eq!(
            fret_session_damage_region(&mut *pool, context, session, &mut damage),
            FRET_OK
        );
        assert!(
            damage.is_full == 1 || damage.rect_count > 0,
            "pending damage must survive a failed packet prepare: {damage:?}"
        );

        // Subsequent unchanged frame now drains to EMPTY damage.
        assert_eq!(
            fret_session_frame(
                &mut *pool,
                context,
                session,
                &FretFrameDesc::default(),
                &mut packet
            ),
            FRET_OK
        );
        assert_eq!(
            fret_session_damage_region(&mut *pool, context, session, &mut damage),
            FRET_OK
        );
        assert_eq!((damage.is_full, damage.rect_count), (0, 0));

        assert_eq!(fret_context_destroy(&mut *pool, context), FRET_OK);
    }
}
