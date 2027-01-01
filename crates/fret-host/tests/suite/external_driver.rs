use fret_base::BaseRuntime;
use fret_core::{
    NodeKind, UiTree,
    behaviors::{
        Animation, AnimationIterations, KeepLifecycle, Layer, LayerKind, OpenPresentation,
    },
    semantics::SemanticsFlags,
};
use fret_data::{DataStore, UiValue, parse_blueprint, runtime::MountedBundle};
use fret_host::{
    AppHost, HostConfig, HostSession, SurfaceId, automation::*, session::HostedSurface,
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    time::Duration,
};

const QUERY: &str = "key:panel >> role:button[Save] >> nth=0";
const TCP: &str = "socket:tcp://127.0.0.1:0";
const WAIT: Duration = Duration::from_secs(5);

fn surface() -> (HostedSurface, MountedBundle) {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"@fret(1)
state count: Int = 0
export component Test() {
    col(key: "panel", w: 100px, h: 100px) {
        button(key: "save", test_id: "save-id", a11y_label: "Save", w: 80px, h: 20px) {
            on click => set count = count + 1
            text("Save")
        }
        frame(key: "private-key", test_id: "private-id", a11y_label: "private-label", w: 80px, h: 20px)
        frame(key: "hidden", w: 80px, h: 20px) {
            button(key: "nested", a11y_label: "Hidden child")
        }
        row(key: "overlay", w: 20px, h: 20px, overflow: .clip) {
            button(key: "clipped", a11y_label: "Clipped", w: clamp(60px, 60px, 60px), h: 20px)
        }
        button(key: "disabled", a11y_label: "Disabled", disabled: true, w: 80px, h: 20px)
    }
}
"#,
            )
            .unwrap(),
            "Test",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    (HostedSurface::new(tree, store, controls, root), mount)
}

fn session() -> (HostSession, MountedBundle) {
    let (ui, mount) = surface();
    (
        HostSession::new(HostConfig::new("Driver", 100, 100), ui),
        mount,
    )
}
fn config(value: &str) -> ExternalDriverConfig {
    ExternalDriverConfig::parse(Some(value)).unwrap().unwrap()
}

#[test]
fn opt_in_is_strict_and_limits_only_decrease() {
    for value in [None, Some("")] {
        assert!(ExternalDriverConfig::parse(value).unwrap().is_none());
    }
    if std::env::var_os("FRET_DRIVER").is_none_or(|value| value.is_empty()) {
        let (ui, _mount) = surface();
        assert!(
            AppHost::new(HostConfig::default(), ui)
                .into_session()
                .unwrap()
                .external_driver_config()
                .is_none()
        );
    }
    for invalid in [
        " ",
        "stdin ",
        "socket",
        "socket:udp://127.0.0.1:1",
        "socket:tcp://0.0.0.0:9999",
        "socket:tcp://192.0.2.1:9999",
        "socket:tcp://example.com:9999",
        "socket:tcp://[::]:0",
        "socket:tcp://127.0.0.1:65536",
        "socket:unix:",
    ] {
        assert!(
            ExternalDriverConfig::parse(Some(invalid)).is_err(),
            "{invalid}"
        );
    }
    assert_eq!(config("stdin").endpoint(), &ExternalDriverEndpoint::Stdin);
    for value in [TCP, "socket:tcp://[::1]:0"] {
        assert!(
            matches!(config(value).endpoint(),ExternalDriverEndpoint::Tcp(addr) if addr.ip().is_loopback())
        );
    }
    let mut tight = ExternalDriverLimits::default();
    tight.advance_ms = 20;
    tight.queued_requests = 2;
    assert_eq!(tight.tighten(Default::default()), tight);
    tight.queued_requests = 0;
    assert!(matches!(
        ExternalDriverRuntime::start(config(TCP).with_limits(tight)),
        Err(ExternalDriverError::InvalidLimits)
    ));
}

#[test]
fn tightened_message_limit_applies_to_observe_responses() {
    let mut limits = ExternalDriverLimits::default();
    limits.message_bytes = 96;
    let mut driver = ExternalDriverExecutor::with_limits(limits);
    let (mut host, _mount) = session();
    let response = exchange(
        &mut driver,
        &mut host,
        json!({"version":1,"id":42,"command":"observe"}),
    );
    assert_eq!(response.id, 42);
    assert_eq!(response.error, Some(DriverErrorCode::MessageTooLarge));
    assert!(serde_json::to_vec(&response).unwrap().len() <= limits.message_bytes);
}

fn exchange(
    driver: &mut ExternalDriverExecutor,
    host: &mut HostSession,
    request: Value,
) -> DriverResponse {
    let mut output = Vec::new();
    driver
        .serve_headless(host, format!("{request}\n").as_bytes(), &mut output)
        .unwrap();
    serde_json::from_slice(&output).unwrap()
}

fn invoke(query: &Value) -> Value {
    json!({"version":1,"command":"perform_action","action":"invoke","capture_id":query["capture_id"],"element_token":query["element_token"]})
}

fn click(query: &Value, point: [f32; 2]) -> Value {
    json!({"version":1,"command":"dispatch_input","capture_id":query["capture_id"],"input":{"kind":"click","point":point}})
}

#[test]
fn dispatch_explains_moved_targets_and_empty_hits() {
    let (mut host, _) = session();
    let mut driver = ExternalDriverExecutor::default();
    let query = json!({"version":1,"command":"query","selector":"test_id:save-id"});
    let before = exchange(&mut driver, &mut host, query.clone())
        .result
        .unwrap();
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let save = ui.tree.find_by_key(ui.root, "save").unwrap();
    ui.tree
        .node_mut(save)
        .unwrap()
        .set_bounds(fret_render::Rect::new(20., 35., 80., 20.))
        .unwrap();
    let moved = exchange(&mut driver, &mut host, click(&before, [5., 5.]));
    assert_eq!(moved.error, Some(DriverErrorCode::StaleCapture));
    assert_eq!(
        serde_json::to_value(moved).unwrap()["routing"]["moved_target"],
        true
    );

    let before_action = exchange(&mut driver, &mut host, query.clone())
        .result
        .unwrap();
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let save = ui.tree.find_by_key(ui.root, "save").unwrap();
    ui.tree
        .node_mut(save)
        .unwrap()
        .set_bounds(fret_render::Rect::new(40., 45., 80., 20.))
        .unwrap();
    let moved_action = exchange(&mut driver, &mut host, invoke(&before_action));
    assert_eq!(moved_action.error, Some(DriverErrorCode::StaleCapture));
    assert_eq!(
        serde_json::to_value(moved_action).unwrap()["routing"]["moved_target"],
        true
    );

    let current = exchange(&mut driver, &mut host, query).result.unwrap();
    let empty = exchange(&mut driver, &mut host, click(&current, [200., 200.]));
    assert_eq!(
        serde_json::to_value(empty).unwrap()["routing"]["blocked_by"],
        "hit_none"
    );
}

#[test]
fn dispatch_explains_clip_disabled_capture_and_focus_trap() {
    use fret_core::{
        PointerButton, PointerId,
        input::{CaptureRequest, PointerCapture},
    };

    let (mut host, _) = session();
    let mut driver = ExternalDriverExecutor::default();
    let query = |key| json!({"version":1,"command":"query","selector":format!("key:{key}")});
    for (key, offset, reason) in [("clipped", 35., "clip"), ("disabled", 5., "disabled")] {
        let target = exchange(&mut driver, &mut host, query(key)).result.unwrap();
        let bounds = target["element"]["bounds"].as_array().unwrap();
        let point = [
            bounds[0].as_f64().unwrap() as f32 + offset,
            bounds[1].as_f64().unwrap() as f32 + 5.,
        ];
        let outcome = exchange(&mut driver, &mut host, click(&target, point));
        let routing = outcome.routing.unwrap();
        assert_eq!(serde_json::to_value(routing.blocked_by).unwrap(), reason);
        assert_eq!(routing.clipped_target, key == "clipped");
    }

    let before = exchange(&mut driver, &mut host, query("save"))
        .result
        .unwrap();
    let down = json!({"version":1,"command":"dispatch_input","capture_id":before["capture_id"],"input":{"kind":"pointer_down","point":[5,5]}});
    assert_eq!(exchange(&mut driver, &mut host, down).error, None);
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let save = ui.tree.find_by_key(ui.root, "save").unwrap();
    assert!(
        ui.tree
            .capture_pointer(CaptureRequest::pointer(PointerCapture {
                id: PointerId::Mouse,
                button: PointerButton::Primary,
                target: save,
                pointer_lock: false,
                cancel_on_escape: true,
            }))
    );
    let during = exchange(&mut driver, &mut host, query("save"))
        .result
        .unwrap();
    let move_outside = json!({"version":1,"command":"dispatch_input","capture_id":during["capture_id"],"input":{"kind":"pointer_move","point":[94,60],"delta":[89,55]}});
    let response = exchange(&mut driver, &mut host, move_outside);
    assert_eq!(
        response.routing.unwrap().blocked_by,
        Some(DriverInputBlock::Capture)
    );

    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let modal = ui.tree.spawn(NodeKind::Box, Default::default());
    ui.tree
        .node_mut(modal)
        .unwrap()
        .set_bounds(fret_render::Rect::new(20., 20., 50., 50.))
        .unwrap();
    ui.tree
        .open_presentation(OpenPresentation::surface(
            ui.root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
    let observed = exchange(
        &mut driver,
        &mut host,
        json!({"version":1,"command":"observe"}),
    )
    .result
    .unwrap();
    let key = json!({"version":1,"command":"dispatch_input","capture_id":observed["capture_id"],"input":{"kind":"key_down","key":"q"}});
    let response = exchange(&mut driver, &mut host, key);
    assert_eq!(response.error, None);
    assert_eq!(
        response.routing.unwrap().blocked_by,
        Some(DriverInputBlock::FocusTrap)
    );
}

#[test]
fn denial_blocks_both_mutation_paths_and_ends_with_the_executor() {
    let (mut host, mount) = session();
    let mut driver = ExternalDriverExecutor::default();
    let query = json!({"version":1,"command":"query","selector":"test_id:save-id"});
    let deny = json!({"version":1,"command":"set_input_denied","window":1,"denied":true});
    let mut allow = deny.clone();
    allow["denied"] = json!(false);
    assert_eq!(exchange(&mut driver, &mut host, deny.clone()).error, None);
    for is_pointer in [true, false] {
        let target = exchange(&mut driver, &mut host, query.clone())
            .result
            .unwrap();
        let response = exchange(
            &mut driver,
            &mut host,
            if is_pointer {
                click(&target, [5., 5.])
            } else {
                invoke(&target)
            },
        );
        assert_eq!(
            serde_json::to_value(response).unwrap()["routing"]["blocked_by"],
            "input_denied"
        );
    }
    assert_eq!(exchange(&mut driver, &mut host, allow).error, None);
    let target = exchange(&mut driver, &mut host, query.clone())
        .result
        .unwrap();
    assert_eq!(
        exchange(&mut driver, &mut host, invoke(&target)).error,
        None
    );
    assert_eq!(exchange(&mut driver, &mut host, deny).error, None);
    drop(driver);
    let mut driver = ExternalDriverExecutor::default();
    let target = exchange(&mut driver, &mut host, query).result.unwrap();
    assert_eq!(
        exchange(&mut driver, &mut host, invoke(&target)).error,
        None
    );
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let save = ui.tree.find_by_key(ui.root, "save").unwrap();
    let count = mount.module_local_path(&ui.store, save, "count").unwrap();
    assert_eq!(ui.store.get(count), Some(&UiValue::I64(2)));
}

#[test]
fn recording_uses_virtual_frames_and_keeps_the_latest_frames() {
    let (mut host, _) = session();
    let mut driver = ExternalDriverExecutor::default();
    let mut send = |request| exchange(&mut driver, &mut host, request);
    let start = json!({"version":1,"command":"record_start","capacity":2,"format":"rgba"});
    assert_eq!(send(start).error, None);
    let advance = json!({"version":1,"command":"advance","ms":10});
    let first = serde_json::to_value(send(advance.clone())).unwrap();
    assert!(first["work"]["layout_passes"].as_u64().unwrap() > 0);
    assert!(first["work"]["text_shapes"].as_u64().unwrap() > 0);
    for _ in 0..2 {
        let next = serde_json::to_value(send(advance.clone())).unwrap();
        assert_eq!(
            next["work"],
            json!({"layout_passes":0,"text_shapes":0,"atlas_uploads":0})
        );
    }
    assert_eq!(
        send(json!({"version":1,"command":"record_stop"})).error,
        None
    );
    assert_eq!(send(advance).error, None);
    let dump = send(json!({"version":1,"command":"record_dump"}))
        .result
        .unwrap();
    let frames = dump["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0]["clock_ns"], 20_000_000);
    assert_eq!(frames[1]["clock_ns"], 30_000_000);
    let request = |id: &Value, offset| json!({"version":1,"command":"read_frame","frame_id":id,"offset":offset});
    let a = send(request(&frames[0]["frame_id"], 0)).result.unwrap();
    let b = send(request(&frames[1]["frame_id"], 0)).result.unwrap();
    assert_eq!(a["data"], b["data"]);
    assert!(a["next_offset"].as_u64().unwrap() < 40_000);
    assert_eq!(frames[0]["bytes"], 40_000);
    assert_eq!(
        send(request(&json!(1), 0)).error,
        Some(DriverErrorCode::NoMatch)
    );
    assert_eq!(
        send(request(&frames[0]["frame_id"], 40_001)).error,
        Some(DriverErrorCode::InvalidInput)
    );
}

#[test]
fn ndjson_recovers_and_captures_are_single_use() {
    let mut driver = ExternalDriverExecutor::default();
    let (mut host, mount) = session();
    let mut output = Vec::new();
    let input = format!(
        "{}\n{{bad\n{{\"version\":1,\"command\":\"hello\"}}\n",
        "x".repeat(MAX_MESSAGE_BYTES + 1)
    );
    driver
        .serve_headless(&mut host, input.as_bytes(), &mut output)
        .unwrap();
    let replies: Vec<DriverResponse> = output
        .as_slice()
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect();
    assert_eq!(replies[0].error, Some(DriverErrorCode::MessageTooLarge));
    assert_eq!(replies[1].error, Some(DriverErrorCode::MalformedJson));
    assert_eq!(replies[2].result.as_ref().unwrap()["version"], 1);
    let mut send = |message| exchange(&mut driver, &mut host, message);
    let tree = send(json!({"version":1,"command":"observe"}))
        .result
        .unwrap();
    assert!(tree["elements"].as_array().unwrap().len() >= 2);
    let query = send(json!({"version":1,"command":"query","selector":QUERY}))
        .result
        .unwrap();
    assert_eq!(query["element"]["key"], "save");
    assert_eq!(send(invoke(&query)).error, None);
    assert_eq!(
        send(invoke(&query)).error,
        Some(DriverErrorCode::StaleCapture)
    );
    assert_eq!(
        send(json!({"version":1,"command":"advance","ms":60001})).error,
        Some(DriverErrorCode::LimitExceeded)
    );
    assert_eq!(
        send(json!({"version":1,"command":"advance","ms":10})).error,
        None
    );
    assert_eq!(
        send(json!({"version":1,"command":"settle","max_steps":257})).error,
        Some(DriverErrorCode::LimitExceeded)
    );
    assert!(
        send(json!({"version":1,"command":"settle"}))
            .result
            .unwrap()["settled"]
            .is_boolean()
    );
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let save = ui.tree.find_by_key(ui.root, "save").unwrap();
    let count = mount.module_local_path(&ui.store, save, "count").unwrap();
    assert_eq!(ui.store.get(count), Some(&UiValue::I64(1)));
}

#[test]
fn headless_with_app_delivers_action_commands() {
    struct MountApp(MountedBundle);
    impl fret_host::HostApp for MountApp {
        fn frame_mounts(&mut self, id: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
            (id == SurfaceId::ROOT).then_some(&mut self.0).into_iter()
        }
    }

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"@fret(1)
action save() = "save"
export component Test() {
    col(key: "panel", w: 100px, h: 100px) {
        button(key: "save", test_id: "save-id", a11y_label: "Save", w: 80px, h: 20px) {
            on click => emit save()
        }
    }
}
"#,
            )
            .unwrap(),
            "Test",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let ui = HostedSurface::new(tree, store, controls, root);
    let (other, _other_mount) = surface();
    let tab = SurfaceId(2);
    let app_host = AppHost::new(HostConfig::new("Driver", 100, 100), ui)
        .with_tab(tab, other, KeepLifecycle::Keep)
        .on_action(move |context, _| {
            context.command(fret_host::HostCommand::Show(tab));
            context.command(fret_host::HostCommand::CloseTab(tab));
        });
    let mut host = app_host.into_session().unwrap();
    let mut app = MountApp(mount);
    let mut driver = ExternalDriverExecutor::default();
    let query = driver.execute_headless_with_app(
        &mut host,
        &mut app,
        DriverRequest::new(DriverCommand::Query {
            surface: None,
            selector: QUERY.into(),
        }),
    );
    let response = driver.execute_headless_with_app(
        &mut host,
        &mut app,
        DriverRequest::new(DriverCommand::PerformAction {
            capture_id: query.result.as_ref().unwrap()["capture_id"]
                .as_u64()
                .unwrap(),
            element_token: query.result.as_ref().unwrap()["element_token"]
                .as_u64()
                .unwrap() as usize,
            surface: None,
            action: DriverSemanticAction::Invoke,
        }),
    );
    assert_eq!(response.error, None);
    let surfaces = driver.execute_headless_with_app(
        &mut host,
        &mut app,
        DriverRequest::new(DriverCommand::ListSurfaces),
    );
    assert_eq!(surfaces.result.unwrap()["surfaces"], json!([1]));
}

#[test]
fn one_shot_animation_frame_request_settles_after_admission() {
    let (mut host, _mount) = session();
    let (mut other, _other_mount) = surface();
    let other_root = other.root;
    other.tree.request_anim_frame(other_root);
    assert!(host.add_tab(SurfaceId(2), other, KeepLifecycle::Keep));
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let root = ui.root;
    ui.tree.request_anim_frame(root);
    let mut driver = ExternalDriverExecutor::default();
    let response = exchange(
        &mut driver,
        &mut host,
        json!({"version":1,"command":"advance","ms":0}),
    );
    assert_eq!(response.error, None);
    assert_eq!(response.result.unwrap()["settled"], true);
    assert!(
        host.surface_mut(SurfaceId(2))
            .unwrap()
            .tree
            .has_anim_frame_request_for(other_root)
    );
}

#[test]
fn continuous_animation_respects_the_settle_step_budget() {
    let (mut host, _mount) = session();
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let node = ui.tree.find_by_key(ui.root, "save").unwrap();
    ui.tree.set_animation(
        node,
        Some(
            Animation::default()
                .with(|animation| animation.iterations = AnimationIterations::Infinite),
        ),
    );
    let mut driver = ExternalDriverExecutor::default();
    let response = exchange(
        &mut driver,
        &mut host,
        json!({"version":1,"command":"settle","max_steps":3,"step_ms":1}),
    );
    let result = response.result.unwrap();
    assert_eq!(result["steps"], 3);
    assert_eq!(result["settled"], false);
}

#[test]
fn focused_text_input_caret_blink_does_not_block_settle() {
    let (mut host, _mount) = session();
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let input = ui.tree.find_by_key(ui.root, "save").unwrap();
    ui.tree.set_text_input(input, Some(Default::default()));
    assert!(ui.tree.set_focus_in(ui.root, input));
    let mut driver = ExternalDriverExecutor::default();
    let response = exchange(
        &mut driver,
        &mut host,
        json!({"version":1,"command":"settle","max_steps":3,"step_ms":1}),
    );
    let result = response.result.unwrap();
    assert_eq!(result["settled"], true);
    assert!(result["steps"].as_u64().unwrap() < 3);
}

#[test]
fn stdio_runtime_drop_cancels_the_reader_process() {
    let runtime = ExternalDriverRuntime::start(config("stdin")).unwrap();
    drop(runtime);
}

fn socket_roundtrip(runtime: &mut ExternalDriverRuntime, stream: impl std::io::Read + Write) {
    let (mut host, _mount) = session();
    let mut client = BufReader::new(stream);
    let token = runtime.report().token().unwrap().to_owned();
    assert_eq!(token.len(), 32);
    assert!(!format!("{runtime:?}").contains(&token));
    let mut send = |mut message: Value, authenticated: bool| {
        if authenticated {
            message["token"] = json!(token);
        }
        writeln!(client.get_mut(), "{message}").unwrap();
        if authenticated {
            assert!(runtime.pump_headless(&mut host, WAIT));
        }
        let mut line = String::new();
        client.read_line(&mut line).unwrap();
        serde_json::from_str::<DriverResponse>(&line).unwrap()
    };
    for request in [
        json!({"version":1,"command":"ping"}),
        json!({"version":1,"command":"shutdown","token":"wrong"}),
    ] {
        assert_eq!(
            send(request, false).error,
            Some(DriverErrorCode::Unauthorized)
        );
    }
    assert_eq!(
        send(json!({"version":1,"command":"ping"}), true).error,
        None
    );
    assert_eq!(
        send(json!({"version":1,"command":"observe"}), true).error,
        None
    );
    let query = send(
        json!({"version":1,"command":"query","selector":QUERY}),
        true,
    )
    .result
    .unwrap();
    assert_eq!(send(invoke(&query), true).error, None);
    let deny = json!({"version":1,"command":"set_input_denied","window":1,"denied":true});
    assert_eq!(send(deny, true).error, None);
    let denied = send(
        json!({"version":1,"command":"query","selector":QUERY}),
        true,
    )
    .result
    .unwrap();
    assert_eq!(
        send(click(&denied, [5., 5.]), true)
            .routing
            .unwrap()
            .blocked_by,
        Some(DriverInputBlock::InputDenied)
    );
    let frame = send(json!({"version":1,"command":"capture_frame"}), true)
        .result
        .unwrap();
    assert_eq!(frame["format"], "png");
    assert_eq!(frame["width"], 100);
    assert_eq!(frame["height"], 100);
    let data = send(
        json!({"version":1,"command":"read_frame","frame_id":frame["frame_id"]}),
        true,
    )
    .result
    .unwrap();
    assert!(
        data["data"]
            .as_str()
            .unwrap()
            .starts_with("89504e470d0a1a0a")
    );
    assert_eq!(
        send(json!({"version":1,"command":"shutdown"}), true).error,
        None
    );
}

#[test]
fn loopback_requires_a_session_token_and_joins_on_drop() {
    let mut runtime = ExternalDriverRuntime::start(config(TCP)).unwrap();
    let ExternalDriverEndpoint::Tcp(address) = *runtime.report().endpoint() else {
        panic!()
    };
    let client = TcpStream::connect_timeout(&address, WAIT).unwrap();
    client.set_read_timeout(Some(WAIT)).unwrap();
    socket_roundtrip(&mut runtime, client);
    drop(runtime);
    assert!(TcpStream::connect(address).is_err());
}

#[cfg(unix)]
#[test]
fn unix_socket_is_private_and_removed_on_drop() {
    use std::os::unix::{
        fs::{PermissionsExt, symlink},
        net::UnixStream,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("driver.sock");
    let config = config(&format!("socket:unix:{}", path.display()));
    let mut runtime = ExternalDriverRuntime::start(config.clone()).unwrap();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let client = UnixStream::connect(&path).unwrap();
    client.set_read_timeout(Some(WAIT)).unwrap();
    socket_roundtrip(&mut runtime, client);
    drop(runtime);
    assert!(!path.exists());
    symlink(dir.path().join("absent"), &path).unwrap();
    assert!(ExternalDriverRuntime::start(config).is_err());
    assert!(path.is_symlink());
}

#[test]
fn virtual_time_and_modal_fence_apply_to_both_mutation_paths() {
    let mut driver = ExternalDriverExecutor::default();
    let (mut host, _mount) = session();
    let click = |tree: &Value| json!({"version":1,"command":"dispatch_input","capture_id":tree["capture_id"],"input":{"kind":"click","point":[5,5]}});
    let observe = json!({"version":1,"command":"query","selector":"test_id:save-id"});
    let tree = exchange(&mut driver, &mut host, observe.clone())
        .result
        .unwrap();
    assert_eq!(exchange(&mut driver, &mut host, click(&tree)).error, None);
    let result = exchange(
        &mut driver,
        &mut host,
        json!({"version":1,"command":"advance","ms":25}),
    )
    .result
    .unwrap();
    assert_eq!(result["clock_ns"], 25_000_000);
    let settle = exchange(
        &mut driver,
        &mut host,
        json!({"version":1,"command":"settle","max_steps":4,"step_ms":2}),
    )
    .result
    .unwrap();
    assert_eq!(
        settle["clock_ns"].as_u64().unwrap(),
        25_000_000 + 2_000_000 * settle["steps"].as_u64().unwrap()
    );
    let (mut other, _other_mount) = surface();
    other
        .tree
        .node_mut(other.root)
        .unwrap()
        .set_bounds(fret_render::Rect::new(0., 0., 100., 100.))
        .unwrap();
    let modal = other.tree.spawn(NodeKind::Box, Default::default());
    other
        .tree
        .node_mut(modal)
        .unwrap()
        .set_bounds(fret_render::Rect::new(0., 0., 50., 50.))
        .unwrap();
    other
        .tree
        .open_presentation(OpenPresentation::surface(
            other.root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
    assert!(host.add_tab(SurfaceId(2), other, KeepLifecycle::Keep));
    for input in [true, false] {
        let query = exchange(&mut driver, &mut host, observe.clone())
            .result
            .unwrap();
        let request = if input { click(&query) } else { invoke(&query) };
        let response = exchange(&mut driver, &mut host, request);
        assert_eq!(response.error, Some(DriverErrorCode::ModalBlocked));
        assert_eq!(
            response.routing.unwrap().blocked_by,
            Some(DriverInputBlock::Modal)
        );
    }
}

#[test]
fn capture_rejects_replacement_and_retired_occupants() {
    let (mut host, _mount) = session();
    let mut driver = ExternalDriverExecutor::default();
    let query = json!({"version":1,"command":"query","selector":QUERY});
    let first = exchange(&mut driver, &mut host, query.clone())
        .result
        .unwrap();
    let second = exchange(&mut driver, &mut host, query).result.unwrap();
    assert_eq!(
        exchange(&mut driver, &mut host, invoke(&first)).error,
        Some(DriverErrorCode::StaleCapture)
    );
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    let node = ui.tree.find_by_key(ui.root, "save").unwrap();
    ui.tree.retire_occupant(node).unwrap();
    assert_eq!(
        exchange(&mut driver, &mut host, invoke(&second)).error,
        Some(DriverErrorCode::StaleCapture)
    );
}

#[test]
fn projection_omits_private_subtrees_and_redacts_secret_metadata() {
    let (mut host, _mount) = session();
    let ui = host.surface_mut(SurfaceId::ROOT).unwrap();
    for (key, flag) in [
        ("private-key", SemanticsFlags::SECRET),
        ("hidden", SemanticsFlags::AGENT_HIDDEN),
        ("overlay", SemanticsFlags::DEBUG_OVERLAY),
    ] {
        let node = ui.tree.find_by_key(ui.root, key).unwrap();
        let mut semantics = ui
            .tree
            .authored_semantics(node)
            .cloned()
            .unwrap_or_default();
        semantics.flags.insert(flag);
        semantics.value = Some("private-value".into());
        ui.tree
            .node_mut(node)
            .unwrap()
            .set_semantics(Some(semantics))
            .unwrap();
    }
    let mut driver = ExternalDriverExecutor::default();
    let result = driver
        .execute_headless(
            &mut host,
            DriverRequest::new(DriverCommand::Observe { surface: None }),
        )
        .result
        .unwrap();
    let elements: Vec<DriverElement> = serde_json::from_value(result["elements"].clone()).unwrap();
    let secret = elements
        .iter()
        .find(|item| item.flags & SemanticsFlags::SECRET.bits() != 0)
        .unwrap();
    assert!(
        secret.key.is_none()
            && secret.test_id.is_none()
            && secret.label.is_none()
            && secret.value.is_none()
            && secret.numeric_value.is_none()
            && secret.part.is_none()
            && secret.active_descendant.is_none()
    );
    for text in ["private-", "hidden", "nested", "Hidden child", "overlay"] {
        assert!(!result.to_string().contains(text));
    }
}

#[test]
fn tightening_is_monotonic_and_capped() {
    let limits = ExternalDriverLimits::default();
    let mut small = ExternalDriverLimits::default();
    small.message_bytes = 250;
    small.queued_requests = 3;
    small.advance_ms = 21;
    small.settle_steps = 2;
    small.frame_bytes = 700;
    small.recording_bytes = 800;
    small.recording_frames = 3;
    let mut large = ExternalDriverLimits::default();
    large.message_bytes = usize::MAX;
    large.queued_requests = usize::MAX;
    large.advance_ms = u64::MAX;
    large.settle_steps = u32::MAX;
    large.frame_bytes = usize::MAX;
    large.recording_bytes = usize::MAX;
    large.recording_frames = usize::MAX;
    assert_eq!(large.tighten(large), limits);
    assert_eq!(limits.tighten(small).tighten(large), small);
    assert_eq!(small.tighten(limits), small);
    let mut zero = small;
    zero.queued_requests = 0;
    assert_eq!(limits.tighten(zero).tighten(large), zero);
}
