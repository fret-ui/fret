use super::*;

#[path = "dual_inspector.rs"]
mod dual_inspector;

#[test]
fn rejected_save_keeps_confirmation_until_host_writeback() {
    use fret_host::{HostApp, HostWindowId, SurfaceId};
    struct SaveHost {
        mount: MountedBlueprint,
        action: ActionId,
        history: EditHistory<&'static str>,
        request: Option<fret_core::behaviors::SaveTicket>,
    }
    impl HostApp for SaveHost {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
            std::iter::once(&mut self.mount)
        }
        fn unhandled_action(&mut self, id: SurfaceId, event: UiAction) {
            assert_eq!(id, SurfaceId::ROOT);
            if let UiAction::Trigger { action, .. } = event {
                assert_eq!(action, self.action);
                assert!(self.request.is_none());
                self.request = Some(self.history.begin_save().unwrap());
            }
        }
    }
    fn activate(ui: &mut HostedSurface, host: &mut SaveHost) -> fret_core::behaviors::SaveTicket {
        let event = InputEvent::Confirm {
            seat: SeatId::PRIMARY,
            device: ActiveInputDevice::Gamepad,
        };
        let mut response = ui.controls.dispatch_for_pointer(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event.clone(),
            Default::default(),
            (None, None),
        );
        assert!(response.consumed);
        ui.settle_input_with_app(
            host,
            &mut Default::default(),
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            Some(&event),
            &mut response,
            &mut TextLayoutCache::new(),
        );
        host.request.take().expect("host received save action")
    }
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let open = store.path("confirming");
    assert!(store.set(open, true.into()));
    let mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(
            r#"@fret(1)
extern confirming: Bool
action save_document() = "document.save"
export component Main() {
    if confirming { frame &dialog { button &save { on click => emit save_document() } } }
}"#,
        )
        .unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let dialog = mount.named_node("dialog").unwrap();
    let opening = tree
        .open_presentation(OpenPresentation::surface(
            mount.root(),
            Layer::new(dialog, LayerKind::Modal),
        ))
        .unwrap();
    let save = mount.named_node("save").unwrap();
    let mut ui = HostedSurface::new(tree, store, Default::default(), mount.root());
    let mut host = SaveHost {
        action: ui.store.action_interner().lookup("document.save").unwrap(),
        mount,
        history: EditHistory::default(),
        request: None,
    };
    host.history.push("edit");
    assert!(ui.tree.set_focus_in(ui.root, save));
    let rejected = activate(&mut ui, &mut host);
    assert!(host.history.fail_save(rejected));
    host.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    assert!(host.history.is_dirty() && !host.history.has_in_flight_save());
    assert_eq!(ui.tree.opening_id(dialog), Some(opening));
    assert_eq!(ui.tree.focused(), Some(save));
    assert_eq!(ui.store.get(open), Some(&true.into()));
    let retry = activate(&mut ui, &mut host);
    assert!(!host.history.complete_save(rejected));
    assert!(host.history.complete_save(retry));
    assert_eq!(ui.tree.opening_id(dialog), Some(opening));
    assert!(ui.store.set(open, false.into()));
    host.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    assert!(!ui.tree.layers().contains(dialog));
    assert!(!host.history.is_dirty() && !host.history.has_in_flight_save());
}

#[test]
fn t09_pinned_and_following_inspectors_reject_stale_work_and_park() {
    dual_inspector::run_t09();
}

#[test]
fn prepare_input_layout_preserves_deferred_ime_announcement_until_publication() {
    use fret_base::{CONTROL_TAGS, builtin_descriptor_catalog};
    use fret_core::layout::ViewportMetrics;
    use fret_data::{UiBlueprint, UiValue, frame::SurfaceFrameInput, patch::MountOptions};
    use fret_host::{HostApp, SurfaceId};

    struct ComboApp {
        mount: MountedBlueprint,
    }
    impl HostApp for ComboApp {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
            std::iter::once(&mut self.mount)
        }
    }

    let source = r#"@fret(1)
extern readonly rev: Int
extern readonly busy: Bool
extern readonly failed: Bool
export component Main() {
    combobox(key: "combo", local_filter: false, results_revision: rev, loading: busy, error: failed) {
        text_input(key: "search", w: 160px, h: 24px) @wire(headless::Combobox::Input) as export part input
        col(key: "options", w: 200px) @wire(headless::Combobox::Content) as export part content {
            text("Loading") @wire(headless::Combobox::Loading) as export part loading
            text("Failed") @wire(headless::Combobox::Failure) as export part failure
        }
    }
}
"#;
    let catalog = builtin_descriptor_catalog().unwrap();
    let descriptor = catalog
        .get("fret-base", "combobox")
        .unwrap()
        .try_canonical_json()
        .unwrap();
    let manifest = "[package]\nname='ime_prep'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[controls]\ncatalog='controls.json'";
    let blueprint = UiBlueprint::from_package_files(
        "",
        [
            ("fret.toml".to_owned(), manifest.as_bytes().to_vec()),
            ("main.fret".to_owned(), source.as_bytes().to_vec()),
            (
                "controls.json".to_owned(),
                format!("[{descriptor}]").into_bytes(),
            ),
        ],
    )
    .unwrap();
    let module = blueprint.compile(CONTROL_TAGS).unwrap();

    for supersede_with_commit in [true, false] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let rev_path = store.path("rev");
        let busy_path = store.path("busy");
        let failed_path = store.path("failed");
        let _ = store.set(rev_path, UiValue::I64(0));
        let _ = store.set(busy_path, false.into());
        let _ = store.set(failed_path, false.into());
        let mount = module
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let mut ui = HostedSurface::new(tree, store, Default::default(), mount.root());
        ui.controls
            .attach(&mut ui.tree, &mut ui.store, &mount)
            .unwrap();
        let mut app = ComboApp { mount };
        let mut text = TextLayoutCache::new();
        let frame = |root| SurfaceFrameInput::new(root, ViewportMetrics::new([400., 300.]), 1., 0.);
        ui.step_with_app(SurfaceId::ROOT, frame(ui.root), &mut text, &mut app)
            .unwrap();
        let combo = ui.tree.find_by_key(ui.root, "combo").unwrap();
        let search = ui.tree.find_by_key(ui.root, "search").unwrap();
        let control = ui.controls.control(combo).unwrap();
        assert!(
            ui.controls
                .open_collection(&mut ui.tree, ui.root, control, SeatId::PRIMARY)
        );
        assert!(ui.tree.set_focus_in(ui.root, search));
        let mut messages = ui.tree.subscribe_a11y_announcements(ui.root);

        // Commit query "A" (rev 1), enter preedit, deliver failure during preedit.
        let _ = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            InputEvent::TextCommit("A".into()),
            Default::default(),
        );
        let _ = ui.store.set(busy_path, true.into());
        ui.step_with_app(SurfaceId::ROOT, frame(ui.root), &mut text, &mut app)
            .unwrap();
        let _ = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            InputEvent::ImePreedit {
                text: "汉".into(),
                selection_utf16: None,
            },
            Default::default(),
        );
        let _ = ui.store.set(rev_path, UiValue::I64(1));
        let _ = ui.store.set(busy_path, false.into());
        let _ = ui.store.set(failed_path, true.into());
        ui.step_with_app(SurfaceId::ROOT, frame(ui.root), &mut text, &mut app)
            .unwrap();
        assert!(messages.pull(&ui.tree).is_empty());

        // Clear preedit (queues deferred announcement), then run prepare_input_layout for TextCommit.
        let _ = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            InputEvent::ImePreedit {
                text: "".into(),
                selection_utf16: None,
            },
            Default::default(),
        );
        let commit = InputEvent::TextCommit("x".into());
        ui.prepare_input_layout(
            SurfaceId::ROOT,
            &commit,
            frame(ui.root),
            &mut text,
            &mut app,
        )
        .unwrap();
        assert!(
            messages.pull(&ui.tree).is_empty(),
            "prepare_input_layout must not settle deferred IME announcements (supersede={supersede_with_commit})"
        );

        if supersede_with_commit {
            let _ = ui.controls.dispatch(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                commit,
                Default::default(),
            );
            assert_eq!(ui.controls.collection(control).unwrap().query_revision(), 2);
            ui.step_with_app(SurfaceId::ROOT, frame(ui.root), &mut text, &mut app)
                .unwrap();
            assert!(messages.pull(&ui.tree).is_empty());
        } else {
            ui.step_with_app(SurfaceId::ROOT, frame(ui.root), &mut text, &mut app)
                .unwrap();
            let received = messages.pull(&ui.tree);
            assert_eq!(received.len(), 1, "{received:?}");
            assert_eq!(received[0].text, "Failed to load results");
            ui.step_with_app(SurfaceId::ROOT, frame(ui.root), &mut text, &mut app)
                .unwrap();
            assert!(messages.pull(&ui.tree).is_empty());
        }
    }
}
