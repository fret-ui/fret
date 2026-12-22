use super::support;
use fret_bindgen::{Options, generate};
use fret_data::parse_blueprint;

const SOURCE: &str = include_str!("../fixtures/navigation.fret");

#[test]
fn navigation_contract() {
    let blueprint = parse_blueprint(&SOURCE.replace("\r\n", "\n")).unwrap();
    let generated = generate(&blueprint, &Options::default()).unwrap();
    for forbidden in [
        "NavigationGuardToken",
        "PendingLeaveReceipt",
        "force_navigate",
        "LeaveGuard",
        "set_dirty",
        "update_guard",
        "set_leave_guard",
    ] {
        assert!(!generated.code.contains(forbidden), "exposed {forbidden}");
    }
    support::assert_fixture("navigation.rs", &generated);
    let module = blueprint.compile(&[]).unwrap();
    let bytes = module.fretb_bytes().unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/fret-loader/tests/fixtures/navigation.fretb");
    if std::env::var_os("FRET_SYNC_BINDINGS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        std::fs::write(&path, bytes).unwrap();
    }
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

mod generated {
    include!("../fixtures/navigation.rs");
}

#[test]
fn readonly_projection_dispatches_only_typed_navigation_requests() {
    use fret_core::{ChangeSource, EventKind, UiTree};
    use fret_data::DataStore;
    use generated::{Action, Bindings, SettingsNavigation, SettingsRoute, ViewModel};

    let module = parse_blueprint(SOURCE).unwrap().compile(&[]).unwrap();
    let bundle = support::bundle(&module);
    let mut store = DataStore::new();
    let bindings = Bindings::bind(&bundle, &mut store).unwrap();
    let mut model = ViewModel::bind(&bundle, &mut store).unwrap();
    let mut tree = UiTree::new();
    let mut mount = None;
    for (entry, route, key, expected) in [
        (
            1,
            SettingsRoute::Home,
            "profile",
            Action::SettingsPush(SettingsRoute::Profile(42)),
        ),
        (2, SettingsRoute::Profile(42), "back", Action::SettingsBack),
    ] {
        let nav = SettingsNavigation {
            entry,
            route,
            can_back: entry > 1,
            pending: false,
            pending_reason: "".into(),
        };
        model.set_settings_nav(nav.clone());
        assert_eq!(model.sync_to_store(&mut store).unwrap(), 1);
        assert_eq!(bindings.paths.settings_nav.get(&store), Some(nav));
        let mount = mount.get_or_insert_with(|| {
            module
                .mount(&mut tree, &mut store, "Main", Default::default())
                .unwrap()
        });
        store.publish_frame(&mut tree, [&mut *mount]).unwrap();
        if entry == 2 {
            let label = tree.find_by_key(mount.root(), "label").unwrap();
            assert_eq!(support::text(&tree, label), "Profile 42");
        }
        let button = tree.find_by_key(mount.root(), key).unwrap();
        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Keyboard));
        let batch = store.publish_frame(&mut tree, [mount]).unwrap();
        let [event] = batch.actions.as_slice() else {
            panic!("expected one action")
        };
        assert_eq!(bindings.decode_action(&event.action), Some(expected));
    }
}
