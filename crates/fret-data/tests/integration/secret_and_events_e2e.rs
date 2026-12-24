#![cfg(feature = "source")]

use fret_compiler::{CompileOptions, MemoryPackageFs};
use fret_core::{
    ChangeSource, EventKind, UiAction, UiTree,
    layout::{LayoutPass, ViewportMetrics},
    semantics::SemanticsFlags,
};
use fret_data::{
    DataStore, PathPrivacy, SurfaceEnvironment, UiValue,
    runtime::{BundleMountOptions, FretBundle},
};

#[test]
fn bare_component_emit_forwards_without_self_prefix() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
action reported(Int) = "reported"
component Trigger() {
    event ping(Int)
    row(key: "btn", w: 100px, h: 32px) {
        on click => {
            emit ping(42)
        }
        text("Go")
    }
}

export component Main() {
    state received: Int = 0
    out value: Int = received
    col {
        Trigger() {
            on ping(n) => {
                set received = n
                emit reported(n)
            }
        }
    }
}
"#,
    )
    .expect("compile bare component emit");
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_actions(&["reported"]),
        )
        .expect("mount bare emit bundle");
    let btn = tree.find_by_key(mounted.root(), "btn").unwrap();
    assert!(tree.trigger(btn, &EventKind::Click, ChangeSource::Programmatic));
    let actions: Vec<_> = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect();
    mounted.flush(&mut tree, &mut store).unwrap();
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Trigger {
                payload: Some(UiValue::I64(42)),
                ..
            }]
        ),
        "bare emit must forward to caller handler: {actions:?}"
    );
    assert_eq!(mounted.output(0), Some(&UiValue::I64(42)));
}

#[test]
fn grouped_event_forwarding_delivers_named_payload_through_wrappers() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
component Trigger() {
    event edit(count: Int, label: String)
    row(key: "btn", w: 100px, h: 32px) {
        on click => emit edit(label: "changed", count: 42)
        text("Go")
    }
}
component Wrapper() { Trigger() { export on { edited = edit } } }
component Outer() { Wrapper() { export on { edited } } }
export component Main() {
    state received: String = ""
    out value: String = received
    Outer() { on edited(label: title, count: n) => set received = f"{title} {n}" }
}
"#,
    )
    .expect("compile grouped event forwarding");
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .unwrap();
    let btn = tree.find_by_key(mounted.root(), "btn").unwrap();
    assert!(tree.trigger(btn, &EventKind::Click, ChangeSource::Programmatic));
    store.publish_frame(&mut tree, []).unwrap();
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mounted.output(0), Some(&UiValue::from("changed 42")));
}

const DIRECTION_ACTION: &str = r#"@fret(1)
action direction(Bool)
export component Main() {
    col {
        frame &inherited(w: 40px, h: 20px, opacity: $view.is_rtl ? 0.5 : 1.0) {
            on click => emit direction($view.is_rtl)
        }
        frame &explicit(w: 40px, h: 20px, direction: .ltr) {
            on click => emit direction($view.is_rtl)
        }
    }
}
"#;

fn direction_actions(
    tree: &mut UiTree,
    store: &mut DataStore,
    mount: &mut fret_data::runtime::MountedBundle,
) -> Vec<bool> {
    for handle in ["inherited", "explicit"] {
        assert!(tree.trigger(
            mount.named_node(handle).unwrap(),
            &EventKind::Click,
            ChangeSource::Programmatic,
        ));
    }
    store
        .publish_frame_with_bundles(tree, [], [mount])
        .unwrap()
        .into_actions()
        .map(|action| {
            let UiAction::Trigger {
                payload: Some(UiValue::Bool(rtl)),
                ..
            } = action
            else {
                panic!("expected a direction action: {action:?}");
            };
            rtl
        })
        .collect()
}

#[test]
fn action_direction_uses_the_presentation_override_and_explicit_node_direction() {
    use fret_core::layout::{Direction, RootSizing};

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = FretBundle::compile_single_module(DIRECTION_ACTION)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_actions(&["direction"]),
        )
        .unwrap();
    let viewport = ViewportMetrics::new([120.0, 80.0]);
    for direction in [Direction::Rtl, Direction::Ltr] {
        tree.layout(
            LayoutPass::new(viewport)
                .for_root(mount.root(), RootSizing::Surface)
                .with_direction(direction),
        );
        assert_eq!(
            direction_actions(&mut tree, &mut store, &mut mount),
            [direction.is_rtl(), false]
        );
        assert_eq!(
            tree.resolved_layout_direction(mount.named_node("inherited").unwrap()),
            direction
        );
        assert_eq!(
            tree.resolved_layout_direction(mount.named_node("explicit").unwrap()),
            Direction::Ltr
        );
    }
}

#[test]
fn localizer_revision_reaches_actions_in_the_same_publication_as_layout() {
    use fret_core::layout::Direction;
    use fret_data::i18n::{L10nRequest, Localizer};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    struct Locale(Arc<AtomicBool>);
    impl Localizer for Locale {
        fn revision(&self) -> u64 {
            u64::from(self.0.load(Ordering::Relaxed))
        }
        fn locale(&self) -> &str {
            if self.0.load(Ordering::Relaxed) {
                "ar"
            } else {
                "en"
            }
        }
        fn direction(&self) -> Direction {
            if self.0.load(Ordering::Relaxed) {
                Direction::Rtl
            } else {
                Direction::Ltr
            }
        }
        fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
            false
        }
    }

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rtl = Arc::new(AtomicBool::new(false));
    store.set_localizer(Some(Box::new(Locale(rtl.clone()))));
    let mut mount = FretBundle::compile_single_module(DIRECTION_ACTION)
        .unwrap()
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_actions(&["direction"]),
        )
        .unwrap();
    let pass = || LayoutPass::new(ViewportMetrics::new([120.0, 80.0]));
    tree.layout(pass());
    assert_eq!(
        direction_actions(&mut tree, &mut store, &mut mount),
        [false, false]
    );
    rtl.store(true, Ordering::Relaxed);
    assert_eq!(tree.root_direction(), Direction::Ltr);
    assert_eq!(
        direction_actions(&mut tree, &mut store, &mut mount),
        [true, false]
    );
    tree.layout(pass());
    let inherited = mount.named_node("inherited").unwrap();
    assert_eq!(tree.root_direction(), Direction::Rtl);
    assert_eq!(tree.resolved_layout_direction(inherited), Direction::Rtl);
    assert_eq!(tree.style(inherited).unwrap().opacity, 0.5);
}

#[test]
fn event_handler_vm_reads_themed_tokens_view_env_and_localizer() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        r#"
[package]
name = "event_vm_app"
version = "0.1.0"
role = "app"
entry = "src/main.fret"

[i18n]
canonical = "locales/en.ftl"
"#,
    );
    fs.insert_text("locales/en.ftl", "hello = Hello { $who }!\n");
    fs.insert_text(
        "src/main.fret",
        r#"@fret(1)
tokens Metrics {
    step: Int = 5
}
theme boost for Metrics {
    step = 17
}
action snapshot(step: Int, width: Number, reduced: Bool, white: Number, text: String) = "snapshot"
export component Main() {
    out white: Number = $env.sdr_white_scale
    col(w: 200px, h: 100px) @theme(apply: $env.prefers_high_contrast ? Metrics : boost) {
        row(key: "go", w: 100px, h: 32px) {
            on click => {
                emit snapshot(
                    step: $Metrics.step,
                    width: $view.w / 1px,
                    reduced: $env.prefers_reduced_motion,
                    white: $env.sdr_white_scale,
                    text: t("hello", args: { who: "Fret" })
                )
            }
            text("Run")
        }
    }
}
"#,
    );
    let bundle = FretBundle::compile_package(&fs, "", None, &CompileOptions::default())
        .expect("compile event VM environment test");
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let mut store = DataStore::new();
    let env = SurfaceEnvironment::new(ViewportMetrics::new([640.0, 480.0]), 1.0, 1.0);
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_actions(&["snapshot"])
                .with_environment(env),
        )
        .expect("mount event VM bundle");
    let go = tree.find_by_key(mounted.root(), "go").unwrap();
    for (width, white, high_contrast, step) in [(640.0, 1.0, false, 17), (800.0, 1.75, true, 5)] {
        let mut env = env;
        env.viewport.size[0] = width;
        env.sdr_white_scale = white;
        env.high_contrast = high_contrast;
        store.set_surface_environment(&tree, mounted.root(), env);
        mounted.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mounted.output(0), Some(&UiValue::F64(f64::from(white))));
        assert!(tree.trigger(go, &EventKind::Click, ChangeSource::Programmatic));
        let actions: Vec<_> = store
            .publish_frame(&mut tree, [])
            .unwrap()
            .into_actions()
            .collect();
        let [
            UiAction::Trigger {
                payload: Some(UiValue::Object(map)),
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("expected snapshot object action, got {actions:?}");
        };
        assert_eq!(map.get("step"), Some(&UiValue::I64(step)));
        assert_eq!(map.get("width"), Some(&UiValue::F64(f64::from(width))));
        assert_eq!(map.get("reduced"), Some(&UiValue::Bool(true)));
        assert_eq!(map.get("white"), Some(&UiValue::F64(f64::from(white))));
        assert_eq!(map.get("text"), Some(&UiValue::from("Hello Fret!")));
    }
}

#[test]
fn default_slot_body_evaluates_let_provide_and_consume() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
context badge_tone: String = "default"
component Card() {
    col(w: 200px, h: 100px) {
        slot
    }
}
component Reader(prefix: String) {
    consume badge_tone as tone
    text(f"{prefix}:{tone}", key: "out")
}
export component Main() {
    Card() {
        let heading = "slot-let"
        provide badge_tone: "slot-ctx"
        Reader(prefix: heading)
    }
}
"#,
    )
    .expect("compile default slot let/provide/consume");
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mounted = bundle
        .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
        .expect("mount default slot bundle");
    let out = tree.find_by_key(mounted.root(), "out").unwrap();
    assert_eq!(
        tree.text_content(out).map(|s| s.as_str()),
        Some("slot-let:slot-ctx")
    );
}

#[test]
fn secret_lifecycle_actions_struct_fields_text_area_and_body_props() {
    // 1. Multi-line text_area with Secret MUST still require explicit extrinsic height (E501).
    let missing_h = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly secret notes: String = "host.notes"
export component Main() {
    text_area(value: notes, w: 200dp)
}
"#,
    )
    .unwrap_err();
    assert_eq!(missing_h.diagnostic_code(), "E501", "{missing_h:?}");

    // 2. Guarded body-property secret text without extrinsic width MUST still fail E501.
    let body_missing_w = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly secret token: String = "host.token"
export component Main() {
    text {
        when true {
            text: token
        }
    }
}
"#,
    )
    .unwrap_err();
    assert_eq!(
        body_missing_w.diagnostic_code(),
        "E501",
        "{body_missing_w:?}"
    );

    // 3. Valid Secret<T> end-to-end: text_area (with w+h), body-prop text (with w+truncate),
    // two-way secret state writeback, public field update on ContainsSecret struct state,
    // and secret-accepting action emit.
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
struct Account {
    username: String
    token: Secret<String>
}
extern readonly secret ext_token: String = "host.token"
action submit_login(user: String, token: Secret<String>) = "submit_login"
export component Main() {
    state pw: Secret<String> = "init-secret"
    state account: Account = { username: "guest", token: ext_token }
    out active_user: String = account.username
    col(w: 240dp, h: 200dp) {
        text_area(key: "notes", value: ext_token, w: 200dp, h: 48dp)
        text(key: "masked", w: 160dp, truncate: true) {
            when true {
                text: ext_token
            }
        }
        text_input(key: "pw_input", value <=> pw, w: 160dp)
        row(key: "submit", w: 100dp, h: 32dp) {
            on click => {
                set account.username = "alice"
                emit submit_login(user: account.username, token: pw)
            }
            text("Submit")
        }
    }
}
"#,
    )
    .expect("compile full secret lifecycle bundle");

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let ext_token = store.path("host.token");
    assert!(store.set(ext_token, "s3cr3t-tok".into()));
    assert!(store.set_privacy(ext_token, PathPrivacy::Secret));
    let mut mounted = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[ext_token])
                .with_actions(&["submit_login"]),
        )
        .expect("mount secret lifecycle bundle");
    tree.layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])));

    let notes = tree.find_by_key(mounted.root(), "notes").unwrap();
    let masked = tree.find_by_key(mounted.root(), "masked").unwrap();
    let pw_input = tree.find_by_key(mounted.root(), "pw_input").unwrap();
    assert!(tree.semantic_flags(notes).contains(SemanticsFlags::SECRET));
    assert!(tree.semantic_flags(masked).contains(SemanticsFlags::SECRET));
    assert!(
        tree.semantic_flags(pw_input)
            .contains(SemanticsFlags::SECRET)
    );
    // Two-way secret binding must attach to a PathPrivacy::Secret local store slot.
    let pw_binding = mounted
        .node_write_binding(pw_input, "value")
        .expect("secret two-way binding must exist");
    assert_eq!(store.privacy(pw_binding.path), Some(PathPrivacy::Secret));
    assert!(
        store.public_value(pw_binding.path).is_none(),
        "secret state slot must never be visible via public_value"
    );

    // Click submit: updates account.username (public field of ContainsSecret struct) and emits secret action.
    let submit = tree.find_by_key(mounted.root(), "submit").unwrap();
    assert!(tree.trigger(submit, &EventKind::Click, ChangeSource::Programmatic));
    let actions: Vec<_> = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect();
    mounted.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mounted.output(0), Some(&UiValue::from("alice")));
    let Some(UiAction::Trigger {
        payload: Some(UiValue::Object(map)),
        ..
    }) = actions.first()
    else {
        panic!("expected submit_login action, got {actions:?}");
    };
    assert_eq!(map.get("user"), Some(&UiValue::from("alice")));
    assert_eq!(map.get("token"), Some(&UiValue::from("init-secret")));
}
