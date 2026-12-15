use fret_base::{BaseRuntime, CONTROL_TAGS, UiSurfaceRuntime};
use fret_core::{
    ChangeSource, EventKind, InputEvent, KeyCode, KeyStroke, ModFrameUsage, NodeId, PointerId,
    TransactionId, UiAction, UiTree,
    layout::{Direction, ViewportMetrics},
    runtime::{ModRuntimeState, ModRuntimeUsage},
    text::TextLayoutCache,
};
use fret_data::{
    BlueprintError, DataStore, UiValue,
    frame::SettlementOutcome,
    parse_blueprint,
    patch::{MountOptions, MountedBlueprint},
    runtime::{BundleMountOptions, MountedBundle},
};

use super::{HostApp, HostedSurface, SurfaceFrameInput, SurfaceId};
use crate::session::{HostEnvironment, SurfaceCoordinates, bundle_fixture};
use crate::{ClipboardService, HostWindowId};

struct App {
    source: MountedBlueprint,
    bundle: MountedBundle,
    flushes: usize,
    deltas: usize,
    wrote_at_commit: bool,
    delivered: Vec<UiAction>,
    errors: Vec<String>,
}

impl HostApp for App {
    fn frame_mount_group(
        &mut self,
        _: SurfaceId,
    ) -> (
        impl Iterator<Item = &mut MountedBlueprint>,
        impl Iterator<Item = &mut MountedBundle>,
    ) {
        (
            [&mut self.source].into_iter(),
            [&mut self.bundle].into_iter(),
        )
    }

    fn flush_surface_mounts(
        &mut self,
        _: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
    ) -> Result<(), BlueprintError> {
        self.flushes += usize::from(!runtime.is_layout_feedback());
        runtime.flush_with_bundles([&mut self.source], [&mut self.bundle], |_, _, _, _| {
            self.deltas += 1
        })?;
        self.wrote_at_commit = self.bundle.named_node("written").is_some();
        Ok(())
    }

    fn unhandled_action(&mut self, _: SurfaceId, action: UiAction) {
        self.delivered.push(action);
    }

    fn on_error(&mut self, _: HostWindowId, error: &str) {
        self.errors.push(error.to_owned());
    }
}

fn fixture() -> (HostedSurface, App, fret_core::PathId) {
    let (mut tree, mut store, mut controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let rows = store.path("rows");
    assert!(store.set(rows, UiValue::from(vec![1.into()])));
    let source = parse_blueprint(
        r#"@fret(1)
extern readonly rows: List<Int>
export component Main() {
    col {
        col &list {
            for group in [0] key group {
                for item in rows key item @bounded(max: 2) { frame() }
            }
        }
        host_slot(key: "bundle")
    }
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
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
    let bundle = bundle_fixture::compile_bundle(
        r#"@fret(1)
action written()
export component Main() {
    state visible: Bool = false
    state enabled: Bool = false
    col &host(w: 100vw, h: 80px) @container(axis: .inline) {
        frame &metric(w: 30px, h: 12px, opacity: $view.w / 400px)
        frame &meter(w: 30px, h: 12px, opacity: container.w / 400px)
        toggle &toggle(value <=> enabled) {
            frame &trigger(w: 30px, h: 20px) as part trigger
        }
        frame &write(w: 20px, h: 12px) {
            on click => {
                set visible = true
                emit written()
            }
        }
        if visible { frame &written(w: 20px, h: 12px) }
        if container.w > 100px { frame &wide(w: 20px, h: 12px) }
        host_slot(key: "child")
    }
}
"#,
    )
    .mount(
        "Main",
        &mut tree,
        &mut store,
        BundleMountOptions::default()
            .with(|options| options.parent = source.host_slot("bundle"))
            .with_tags(CONTROL_TAGS)
            .with_actions(&["written"])
            .with(|options| options.capture_properties = true),
    )
    .unwrap();
    controls
        .attach_bundle(&mut tree, &mut store, &bundle)
        .unwrap();
    let ui = HostedSurface::new(tree, store, controls, source.root());
    let app = App {
        source,
        bundle,
        flushes: 0,
        deltas: 0,
        wrote_at_commit: false,
        delivered: Vec::new(),
        errors: Vec::new(),
    };
    (ui, app, rows)
}

fn pointer_move() -> InputEvent {
    InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: [3.0, 3.0],
        delta: [0.0, 0.0],
    }
}

fn input(ui: &HostedSurface, width: f32) -> SurfaceFrameInput {
    SurfaceFrameInput::new(ui.root, ViewportMetrics::new([width, 180.0]), 1.0, 0.0)
}

#[test]
fn mixed_hook_rolls_back_metrics_writes_and_tree_then_commits_the_same_edit_once() {
    let (mut ui, mut app, rows) = fixture();
    let mut text = TextLayoutCache::new();
    let mut initial = input(&ui, 80.0);
    HostEnvironment::default().sync(
        SurfaceId::ROOT,
        &mut ui,
        &mut app,
        &mut initial,
        SurfaceCoordinates::new([80, 180], 1.0, 1.0),
    );
    ui.step_with_app(SurfaceId::ROOT, initial, &mut text, &mut app)
        .unwrap();
    let width = ui
        .store
        .surface_environment_path(ui.tree.id(), ui.root, "$env.vw")
        .unwrap();
    let scheme = ui
        .store
        .surface_environment_path(ui.tree.id(), ui.root, "$env.color-scheme")
        .unwrap();
    assert_eq!(ui.store.get(width), Some(&80.0.into()));
    assert_eq!(ui.store.get(scheme), Some(&"light".into()));
    let metric = app.bundle.named_node("metric").unwrap();
    assert_eq!(ui.tree.style(metric).unwrap().opacity, 0.2);
    let list = app.source.named_node("list").unwrap();
    let children = ui.tree.children(list).to_vec();
    let toggle = app.bundle.named_node("toggle").unwrap();
    let control = ui.controls.control(toggle).unwrap();
    let path = ui
        .controls
        .state(control)
        .unwrap()
        .port()
        .read_path()
        .unwrap();
    let trigger = app.bundle.named_node("trigger").unwrap();
    let occupant = ui.tree.occupant_id(toggle).unwrap();
    assert!(ui.tree.set_focus_in(ui.root, trigger));
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    for event in [
        InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        },
        InputEvent::KeyUp { stroke },
    ] {
        assert!(
            ui.controls
                .dispatch(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.root,
                    event,
                    Default::default()
                )
                .consumed
        );
    }
    let edit = ui.controls.state(control).unwrap().edit_key().unwrap();
    let tx = TransactionId(edit.tx);
    let write = app.bundle.named_node("write").unwrap();
    assert!(
        ui.tree
            .trigger(write, &EventKind::Click, ChangeSource::Programmatic)
    );
    let ingress = ui.store.enable_ingress();
    ingress.submit(rows, UiValue::from(vec![1.into(), 2.into(), 3.into()]));
    let (flushes, deltas) = (app.flushes, app.deltas);
    let revision = ui.store.value_revision();
    let mut resized = input(&ui, 160.0);
    HostEnvironment {
        theme: Some(winit::window::Theme::Dark),
        reduced_motion: true,
        text_scale_factor: 1.25,
        locale: Some("ar-EG".into()),
        ..Default::default()
    }
    .sync(
        SurfaceId::ROOT,
        &mut ui,
        &mut app,
        &mut resized,
        SurfaceCoordinates::new([160, 180], 1.0, 1.0),
    );
    let epoch = ui.next_native_frame_epoch();
    let input_error = ui
        .prepare_input_layout(
            SurfaceId::ROOT,
            &pointer_move(),
            resized.with_frame_epoch(epoch),
            &mut text,
            &mut app,
        )
        .unwrap_err();
    assert!(
        input_error.to_string().contains("@bounded maximum"),
        "{input_error}"
    );
    assert_eq!(ui.tree.bounds(ui.root).unwrap().width, 80.0);
    let error = ui
        .publish_mounts_with_app(SurfaceId::ROOT, &mut text, &mut app, (Some(resized), epoch))
        .unwrap_err();
    assert!(error.to_string().contains("@bounded maximum"), "{error}");
    assert_eq!((app.flushes, app.deltas), (flushes + 2, deltas));
    assert_eq!(ui.store.value_revision(), revision);
    assert_eq!(ui.store.get(width), Some(&80.0.into()));
    assert_eq!(ui.store.get(scheme), Some(&"light".into()));
    assert_eq!(ui.tree.root_direction(), Direction::Ltr);
    assert!(!ui.tree.reduced_motion());
    assert_eq!(ui.tree.style(metric).unwrap().opacity, 0.2);
    assert_eq!(ui.tree.children(list), children);
    assert!(app.bundle.named_node("written").is_none());
    assert_eq!(ui.store.get(path), Some(&false.into()));
    assert_eq!(ui.store.edit_settlement_for(occupant, tx), None);
    assert_eq!(ui.controls.state(control).unwrap().edit_key(), Some(edit));
    assert!(ui.tree.has_input_output());
    assert!(!ingress.is_empty());

    ingress.submit(rows, UiValue::from(vec![1.into(), 2.into()]));
    let (batch, hook_error) = ui
        .publish_mounts_with_app(SurfaceId::ROOT, &mut text, &mut app, (Some(resized), epoch))
        .unwrap();
    assert!(hook_error.is_none());
    let batch = batch.expect("mount hook published a batch");
    assert_eq!((app.flushes, app.deltas), (flushes + 3, deltas + 1));
    assert!(ingress.is_empty());
    assert_eq!(ui.store.get(width), Some(&160.0.into()));
    assert_eq!(ui.store.get(scheme), Some(&"dark".into()));
    assert_eq!(ui.tree.root_direction(), Direction::Rtl);
    assert!(ui.tree.reduced_motion());
    assert_eq!(ui.tree.style(metric).unwrap().opacity, 0.4);
    assert_eq!(ui.tree.children(list).len(), 2);
    assert!(app.wrote_at_commit);
    assert_eq!(ui.store.get(path), Some(&true.into()));
    assert_eq!(
        ui.controls.state(control).unwrap().accepted_value(),
        &true.into()
    );
    assert_eq!(ui.controls.state(control).unwrap().draft_phase(), None);
    let [receipt] = batch.settlements.as_slice() else {
        panic!("{:?}", batch.settlements)
    };
    assert_eq!((receipt.occupant, receipt.tx), (occupant, tx));
    assert!(matches!(receipt.outcome, SettlementOutcome::Applied { .. }));
    let [published] = batch.actions.as_slice() else {
        panic!("{:?}", batch.actions)
    };
    assert!(matches!(published.action, UiAction::Trigger { action, .. }
        if ui.store.action_interner().resolve(action) == Some("written")));

    let (next, hook_error) = ui
        .publish_mounts_with_app(SurfaceId::ROOT, &mut text, &mut app, (None, epoch))
        .unwrap();
    assert!(hook_error.is_none());
    let next = next.expect("mount hook published a batch");
    assert!(next.actions.is_empty());
    assert!(next.settlements.is_empty());
    assert_eq!(ui.controls.state(control).unwrap().draft_phase(), None);
}

#[test]
fn frame_mounts_can_read_direct_bundle_during_publication() {
    struct DefaultApp {
        app: App,
        identities: (NodeId, NodeId),
        reads: usize,
    }

    impl HostApp for DefaultApp {
        fn frame_mount_group(
            &mut self,
            surface: SurfaceId,
        ) -> (
            impl Iterator<Item = &mut MountedBlueprint>,
            impl Iterator<Item = &mut MountedBundle>,
        ) {
            assert_eq!(self.app.bundle.root(), self.identities.0);
            assert_eq!(self.app.bundle.host_slot("child"), Some(self.identities.1));
            self.reads += 1;
            self.app.frame_mount_group(surface)
        }
    }

    struct RetryingApp {
        app: DefaultApp,
        rows: fret_core::PathId,
        ingress: fret_data::store::StoreIngressQueue,
        feedback: usize,
    }

    impl HostApp for RetryingApp {
        fn flush_surface_mounts(
            &mut self,
            surface: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            let flush = |app: &mut Self, runtime: &mut UiSurfaceRuntime<'_>| {
                let (mounts, bundles) = app.app.frame_mount_group(surface);
                runtime.flush_with_bundles(mounts, bundles, |_, _, _, _| {})
            };
            if runtime.is_layout_feedback() {
                self.feedback += 1;
                return flush(self, runtime);
            }
            let error = flush(self, runtime).unwrap_err();
            assert!(error.to_string().contains("@bounded maximum"), "{error}");
            assert_eq!(self.app.app.bundle.root(), self.app.identities.0);
            assert_eq!(
                self.app.app.bundle.host_slot("child"),
                Some(self.app.identities.1)
            );
            self.ingress
                .submit(self.rows, UiValue::from(vec![1.into(), 2.into()]));
            flush(self, runtime)
        }
    }

    let (mut ui, app, rows) = fixture();
    let identities = (app.bundle.root(), app.bundle.host_slot("child").unwrap());
    let mut app = DefaultApp {
        app,
        identities,
        reads: 0,
    };
    let mut text = TextLayoutCache::new();
    ui.step_with_app(SurfaceId::ROOT, input(&ui, 80.0), &mut text, &mut app)
        .unwrap();
    assert!(app.reads >= 2);
    let ingress = ui.store.enable_ingress();
    ingress.submit(rows, UiValue::from(vec![1.into(), 2.into(), 3.into()]));
    let mut app = RetryingApp {
        app,
        rows,
        ingress,
        feedback: 0,
    };
    let viewport = input(&ui, 160.0);
    let epoch = ui.next_native_frame_epoch();
    let (batch, error) = ui
        .publish_mounts_with_app(
            SurfaceId::ROOT,
            &mut text,
            &mut app,
            (Some(viewport), epoch),
        )
        .unwrap();
    assert!(batch.is_some());
    assert!(error.is_none());
    ui.layout_with_app(SurfaceId::ROOT, viewport, &mut text, &mut app)
        .unwrap();
    assert!(app.feedback > 0);
    assert!(app.app.app.bundle.named_node("wide").is_some());
    let metric = app.app.app.bundle.named_node("metric").unwrap();
    assert_eq!(ui.tree.style(metric).unwrap().opacity, 0.4);
    let list = app.app.app.source.named_node("list").unwrap();
    assert_eq!(ui.tree.children(list).len(), 2);
}

fn queue_toggle(ui: &mut HostedSurface, bundle: &MountedBundle) -> (NodeId, TransactionId) {
    let toggle = bundle.named_node("toggle").unwrap();
    let trigger = bundle.named_node("trigger").unwrap();
    assert!(ui.tree.set_focus_in(ui.root, trigger));
    let stroke = KeyStroke::logical(KeyCode::Space, Default::default());
    for event in [
        InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        },
        InputEvent::KeyUp { stroke },
    ] {
        assert!(
            ui.controls
                .dispatch(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.root,
                    event,
                    Default::default()
                )
                .consumed
        );
    }
    let control = ui.controls.control(toggle).unwrap();
    (
        toggle,
        TransactionId(ui.controls.state(control).unwrap().edit_key().unwrap().tx),
    )
}

#[test]
fn custom_publish_preserves_host_effects_exactly_once() {
    struct Publisher {
        app: App,
        returned: Option<fret_data::patch::PublishBatchId>,
    }

    impl HostApp for Publisher {
        fn flush_surface_mounts(
            &mut self,
            _: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            let batch = runtime.publish_with_bundles(
                [&mut self.app.source],
                [&mut self.app.bundle],
                |_, _, _, _| {},
            )?;
            assert!(
                batch.actions.is_empty()
                    && batch.settlements.is_empty()
                    && batch.confirmations.is_empty()
            );
            self.returned = Some(batch.id);
            Ok(())
        }
    }

    let (mut ui, mut app, _) = fixture();
    let mut text = TextLayoutCache::new();
    ui.step_with_app(SurfaceId::ROOT, input(&ui, 80.0), &mut text, &mut app)
        .unwrap();
    let (_, tx) = queue_toggle(&mut ui, &app.bundle);
    assert!(ui.tree.trigger(
        app.bundle.named_node("write").unwrap(),
        &EventKind::Click,
        ChangeSource::Programmatic
    ));
    let mut app = Publisher {
        app,
        returned: None,
    };
    let epoch = ui.join_frame_epoch(None);
    let (first, error) = ui
        .publish_mounts_with_app(SurfaceId::ROOT, &mut text, &mut app, (None, epoch))
        .unwrap();
    assert!(error.is_none());
    let first = first.unwrap();
    assert_eq!(Some(first.id), app.returned);
    let [action] = first.actions.as_slice() else {
        panic!("{:?}", first.actions)
    };
    assert!(matches!(action.action, UiAction::Trigger { action, .. }
        if ui.store.action_interner().resolve(action) == Some("written")));
    let [receipt] = first.settlements.as_slice() else {
        panic!("{:?}", first.settlements)
    };
    assert_eq!(receipt.tx, tx);
    assert!(matches!(receipt.outcome, SettlementOutcome::Applied { .. }));

    let (second, error) = ui
        .publish_mounts_with_app(SurfaceId::ROOT, &mut text, &mut app, (None, epoch))
        .unwrap();
    assert!(error.is_none());
    let second = second.unwrap();
    assert_ne!(first.id, second.id);
    assert!(
        second.actions.is_empty()
            && second.settlements.is_empty()
            && second.confirmations.is_empty()
    );
}

#[test]
fn second_successful_flush_cannot_split_host_publication() {
    struct Twice(App);

    impl HostApp for Twice {
        fn flush_surface_mounts(
            &mut self,
            _: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            runtime.publish_with_bundles(
                [&mut self.0.source],
                [&mut self.0.bundle],
                |_, _, _, _| {},
            )?;
            assert!(runtime.frame.tree.trigger(
                self.0.bundle.named_node("write").unwrap(),
                &EventKind::Click,
                ChangeSource::Programmatic,
            ));
            runtime.flush_with_bundles([&mut self.0.source], [&mut self.0.bundle], |_, _, _, _| {})
        }
    }

    let (mut ui, app, _) = fixture();
    assert!(ui.tree.trigger(
        app.bundle.named_node("write").unwrap(),
        &EventKind::Click,
        ChangeSource::Programmatic
    ));
    let mut app = Twice(app);
    let epoch = ui.join_frame_epoch(None);
    let (batch, error) = ui
        .publish_mounts_with_app(
            SurfaceId::ROOT,
            &mut TextLayoutCache::new(),
            &mut app,
            (None, epoch),
        )
        .unwrap();
    assert!(
        error
            .unwrap()
            .to_string()
            .contains("already committed a publication")
    );
    assert_eq!(batch.unwrap().actions.len(), 1);
    assert!(
        ui.tree.has_input_output(),
        "the second click stays queued for the next publication"
    );
}

#[test]
fn lost_root_retires_controls_on_sibling_admission_failure() {
    for feedback in [false, true] {
        let (mut ui, mut app, rows) = fixture();
        let mut text = TextLayoutCache::new();
        ui.step_with_app(SurfaceId::ROOT, input(&ui, 80.0), &mut text, &mut app)
            .unwrap();
        let root = app.bundle.root();
        let toggle = app.bundle.named_node("toggle").unwrap();
        let trigger = app.bundle.named_node("trigger").unwrap();
        let control = ui.controls.control(toggle).unwrap();
        assert_eq!(ui.controls.part_owner(trigger).unwrap().control, control);
        assert!(ui.tree.remove_subtree(root));
        assert!(
            ui.store
                .set(rows, UiValue::from(vec![1.into(), 2.into(), 3.into()]))
        );
        let error = if feedback {
            ui.layout_with_app(SurfaceId::ROOT, input(&ui, 160.0), &mut text, &mut app)
                .unwrap_err()
        } else {
            let epoch = ui.join_frame_epoch(None);
            ui.publish_mounts_with_app(SurfaceId::ROOT, &mut text, &mut app, (None, epoch))
                .unwrap_err()
        };
        assert!(error.to_string().contains("@bounded maximum"), "{error}");
        assert_eq!(app.bundle.root(), NodeId::default());
        assert!(ui.controls.control(toggle).is_none());
        assert!(ui.controls.state(control).is_none());
        assert!(ui.controls.part_owner(trigger).is_none());
    }
}

#[test]
fn committed_bundle_receipt_cannot_be_claimed_twice() {
    let (mut ui, mut app, _) = fixture();
    let mut text = TextLayoutCache::new();
    ui.step_with_app(SurfaceId::ROOT, input(&ui, 80.0), &mut text, &mut app)
        .unwrap();
    let (toggle, tx) = queue_toggle(&mut ui, &app.bundle);
    let occupant = ui.tree.occupant_id(toggle).unwrap();
    let epoch = ui.join_frame_epoch(None);
    ui.flush_mounts_with_app(SurfaceId::ROOT, Some(input(&ui, 80.0)), &mut text, &mut app)
        .unwrap();
    let state = ui
        .controls
        .state(ui.controls.control(toggle).unwrap())
        .unwrap();
    assert_eq!(state.accepted_value(), &true.into());
    assert_eq!(state.edit_key(), None);
    assert_eq!(ui.store.take_edit_settlement_for(occupant, tx), None);

    let (batch, error) = ui
        .publish_mounts_with_app(SurfaceId::ROOT, &mut text, &mut app, (None, epoch))
        .unwrap();
    assert!(error.is_none());
    let [receipt] = batch.as_ref().unwrap().settlements.as_slice() else {
        panic!("{batch:?}")
    };
    assert_eq!(receipt.tx, tx);
    assert_eq!(ui.store.take_edit_settlement_for(occupant, tx), None);
}

#[test]
fn candidate_metrics_are_visible_to_authored_actions() {
    let (mut ui, mut app, rows) = fixture();
    let bundle = bundle_fixture::compile_bundle(r#"@fret(1)
action measured(width: Number, rtl: Bool)
export component Main() {
    col {
        frame &inherited { on click => emit measured(width: $view.w / 1px, rtl: $view.is_rtl) }
        frame &explicit(direction: .ltr) { on click => emit measured(width: $view.w / 1px, rtl: $view.is_rtl) }
    }
}
"#).mount("Main", &mut ui.tree, &mut ui.store, BundleMountOptions::default().with(|options| options.parent = app.source.host_slot("bundle")).with_actions(&["measured"])).unwrap();
    ui.unmount_bundle(std::mem::replace(&mut app.bundle, bundle))
        .unwrap();
    let mut text = TextLayoutCache::new();
    ui.step_with_app(SurfaceId::ROOT, input(&ui, 80.0), &mut text, &mut app)
        .unwrap();
    for name in ["inherited", "explicit"] {
        assert!(ui.tree.trigger(
            app.bundle.named_node(name).unwrap(),
            &EventKind::Click,
            ChangeSource::Programmatic
        ));
    }
    let epoch = ui.join_frame_epoch(None);
    let mut resized = input(&ui, 160.0);
    HostEnvironment {
        locale: Some("ar-EG".into()),
        ..Default::default()
    }
    .sync(
        SurfaceId::ROOT,
        &mut ui,
        &mut app,
        &mut resized,
        SurfaceCoordinates::new([160, 180], 1.0, 1.0),
    );
    let ingress = ui.store.enable_ingress();
    ingress.submit(rows, UiValue::from(vec![1.into(), 2.into(), 3.into()]));
    let error = ui
        .publish_mounts_with_app(SurfaceId::ROOT, &mut text, &mut app, (Some(resized), epoch))
        .unwrap_err();
    assert!(error.to_string().contains("@bounded maximum"));
    assert_eq!(ui.tree.root_direction(), Direction::Ltr);
    assert!(ui.tree.has_input_output());
    ingress.submit(rows, UiValue::from(vec![1.into()]));
    let (batch, error) = ui
        .publish_mounts_with_app(SurfaceId::ROOT, &mut text, &mut app, (Some(resized), epoch))
        .unwrap();
    assert!(error.is_none());
    assert_eq!(ui.tree.root_direction(), Direction::Rtl);
    let batch = batch.unwrap();
    assert_eq!(batch.actions.len(), 2);
    for (action, rtl) in batch.actions.iter().zip([true, false]) {
        let UiAction::Trigger {
            payload: Some(UiValue::Object(fields)),
            ..
        } = &action.action
        else {
            panic!("{action:?}")
        };
        assert_eq!(fields.get("width"), Some(&160.0.into()));
        assert_eq!(fields.get("rtl"), Some(&rtl.into()));
    }
}

#[test]
fn structural_feedback_delivers_external_mount_deltas() {
    #[derive(Debug, Default)]
    struct Changes {
        spawned: Vec<NodeId>,
        removed: Vec<NodeId>,
        parts_changed: Vec<NodeId>,
    }

    struct CustomMount {
        mount: MountedBlueprint,
        feedback: Vec<Changes>,
    }

    impl HostApp for CustomMount {
        fn flush_surface_mounts(
            &mut self,
            _: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), BlueprintError> {
            let feedback = runtime.is_layout_feedback();
            runtime.flush_with_mount_deltas([&mut self.mount], |_, _, _, delta| {
                if feedback {
                    self.feedback.push(Changes {
                        spawned: delta.spawned.clone(),
                        removed: delta.removed.clone(),
                        parts_changed: delta.parts_changed.clone(),
                    });
                }
            })
        }
    }

    let (mut tree, mut store, mut controls) =
        (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let mount = parse_blueprint(
        r#"@fret(1)
action activated()
export component Main() {
    col(w: 100vw, h: 80px) @container(axis: .inline) {
        frame &button(w: 20px, h: 12px) { on click => emit activated() }
        toggle &toggle(value: false) {
            if container.w > 100px { frame &wide(w: 40px, h: 20px) as part trigger }
            else { frame &narrow(w: 20px, h: 20px) as part trigger }
        }
    }
}
"#,
    )
    .unwrap()
    .compile(CONTROL_TAGS)
    .unwrap()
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
    controls.attach(&mut tree, &mut store, &mount).unwrap();
    let root = mount.root();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    let mut app = CustomMount {
        mount,
        feedback: Vec::new(),
    };
    let mut text = TextLayoutCache::new();
    ui.step_with_app(SurfaceId::ROOT, input(&ui, 80.0), &mut text, &mut app)
        .unwrap();
    app.feedback.clear();
    let narrow = app.mount.named_node("narrow").unwrap();
    let toggle = app.mount.named_node("toggle").unwrap();
    assert!(ui.tree.trigger(
        app.mount.named_node("button").unwrap(),
        &EventKind::Click,
        ChangeSource::Programmatic
    ));
    ui.layout_with_app(SurfaceId::ROOT, input(&ui, 160.0), &mut text, &mut app)
        .unwrap();
    let wide = app.mount.named_node("wide").unwrap();
    let [changes] = app.feedback.as_slice() else {
        panic!("{:?}", app.feedback)
    };
    assert!(changes.spawned.contains(&wide));
    assert!(changes.removed.contains(&narrow));
    assert!(
        changes
            .parts_changed
            .iter()
            .all(|&node| ui.tree.kind(node).is_some())
    );
    assert!(ui.controls.part_owner(narrow).is_none());
    assert_eq!(
        ui.controls.part_owner(wide).unwrap().control,
        ui.controls.control(toggle).unwrap()
    );
    assert!(ui.tree.has_input_output());
}

#[test]
fn candidate_reduced_motion_suppresses_due_carousel_autoplay() {
    use std::time::Duration;

    struct CarouselApp(MountedBlueprint);
    impl HostApp for CarouselApp {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
            std::iter::once(&mut self.0)
        }
    }

    for reduced_motion in [false, true] {
        let (mut tree, mut store, mut controls) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let mount = parse_blueprint(
            r#"@fret(1)
export component Main() {
    state page: Int = 1
    col {
        carousel &slides(w: 180px, wrap: true, autoplay: 100, page <=> page) {
            frame(w: 180px, h: 60px) as export part slide
            frame(w: 180px, h: 60px) as export part slide
        }
    }
}
"#,
        )
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap()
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
        let page = mount.state_path(None, "page").unwrap();
        let slides = mount.named_node("slides").unwrap();
        let root = mount.root();
        controls.attach(&mut tree, &mut store, &mount).unwrap();
        assert!(controls.control(slides).is_some());
        let mut ui = HostedSurface::new(tree, store, controls, root);
        let mut app = CarouselApp(mount);
        let mut text = TextLayoutCache::new();
        let start = ui.clock.instant_at(Duration::ZERO).unwrap();
        let frame = input(&ui, 180.0);
        ui.step_with_app_at(SurfaceId::ROOT, frame, start, &mut text, &mut app)
            .unwrap();
        assert_eq!(ui.tree.state_attr(slides, "data-autoplay"), Some("running"));
        let mut next = frame;
        HostEnvironment {
            reduced_motion,
            ..Default::default()
        }
        .sync(
            SurfaceId::ROOT,
            &mut ui,
            &mut app,
            &mut next,
            SurfaceCoordinates::new([180, 180], 1.0, 1.0),
        );
        assert!(!ui.tree.reduced_motion());
        ui.step_with_app_at(
            SurfaceId::ROOT,
            next,
            start + Duration::from_millis(100),
            &mut text,
            &mut app,
        )
        .unwrap();
        assert_eq!(ui.tree.reduced_motion(), reduced_motion);
        assert_eq!(
            ui.store.get(page).and_then(UiValue::as_i64),
            Some(if reduced_motion { 1 } else { 2 })
        );
    }
}

#[test]
fn input_publication_and_layout_feedback_preserve_mod_diagnostics_until_the_next_frame() {
    let (mut ui, mut app, _) = fixture();
    let mut text = TextLayoutCache::new();
    let mod_id = ui.tree.register_mod_runtime(ModFrameUsage::default());
    assert_eq!(
        ui.tree.record_mod_runtime_usage(
            mod_id,
            ModFrameUsage {
                resources: ModRuntimeUsage {
                    offscreen_layers: 1,
                    ..Default::default()
                },
                ..Default::default()
            }
        ),
        Some(ModRuntimeState::Quarantined)
    );
    let assert_quota = |ui: &HostedSurface| {
        let [diag] = ui.tree.last_mod_frame_diagnostics() else {
            panic!("expected one quota diagnostic");
        };
        assert_eq!((diag.mod_id, diag.diagnostic.code), (mod_id, "W603"));
    };
    let epoch = 18;
    let before = input(&ui, 80.0).with_frame_epoch(epoch);
    for _ in 0..2 {
        ui.prepare_input_layout(
            SurfaceId::ROOT,
            &pointer_move(),
            before,
            &mut text,
            &mut app,
        )
        .unwrap();
        assert_quota(&ui);
    }
    let write = app.bundle.named_node("write").unwrap();
    assert!(
        ui.tree
            .trigger(write, &EventKind::Click, ChangeSource::Programmatic)
    );
    let commands = ui.settle_input_with_app(
        &mut app,
        &mut ClipboardService::default(),
        (HostWindowId::PRIMARY, SurfaceId::ROOT),
        None,
        &mut Default::default(),
        &mut text,
    );
    assert!(commands.is_empty());
    assert!(app.errors.is_empty(), "{:?}", app.errors);
    assert_eq!(app.delivered.len(), 1);
    assert_quota(&ui);

    let after = input(&ui, 160.0);
    let meter = app.bundle.named_node("meter").unwrap();
    ui.step_with_app(SurfaceId::ROOT, after, &mut text, &mut app)
        .unwrap();
    assert_eq!(ui.tree.style(meter).unwrap().opacity, 0.4);
    assert_quota(&ui);
    assert_eq!(ui.next_native_frame_epoch(), epoch + 1);
    ui.step_with_app(SurfaceId::ROOT, after, &mut text, &mut app)
        .unwrap();
    assert!(ui.tree.last_mod_frame_diagnostics().is_empty());
}

#[test]
fn manual_presentation_closes_the_input_epoch_even_on_admission_failure() {
    use fret_core::{
        FrameClockSample, NodeKind,
        paint::{PaintOverlay, PaintOverlayContext},
    };
    use fret_render::{DrawList, Rect};

    struct Overlay;
    impl PaintOverlay for Overlay {
        fn bounds(&self, _: NodeId, _: Rect) -> Option<Rect> {
            None
        }

        fn paint(&mut self, _: &UiTree, _: PaintOverlayContext, _: &mut DrawList) {}
    }

    for entry in ["step", "clock", "overlay", "deltas", "overlay and deltas"] {
        for reject in [false, true] {
            let (mut ui, mut app, rows) = fixture();
            let mut text = TextLayoutCache::new();
            let epoch = 7;
            let mod_id = ui.tree.register_mod_runtime(ModFrameUsage::default());
            assert_eq!(
                ui.tree.record_mod_runtime_usage(
                    mod_id,
                    ModFrameUsage {
                        resources: ModRuntimeUsage {
                            offscreen_layers: 1,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ),
                Some(ModRuntimeState::Quarantined),
            );
            let frame = input(&ui, 80.0);
            ui.prepare_input_layout(
                SurfaceId::ROOT,
                &pointer_move(),
                frame.with_frame_epoch(epoch),
                &mut text,
                &mut app,
            )
            .unwrap();
            let write = app.bundle.named_node("write").unwrap();
            assert!(
                ui.tree
                    .trigger(write, &EventKind::Click, ChangeSource::Programmatic)
            );
            let commands = ui.settle_input_with_app(
                &mut app,
                &mut ClipboardService::default(),
                (HostWindowId::PRIMARY, SurfaceId::ROOT),
                None,
                &mut Default::default(),
                &mut text,
            );
            assert!(commands.is_empty());
            assert!(app.errors.is_empty(), "{:?}", app.errors);
            assert_eq!(app.delivered.len(), 1);
            assert_eq!(ui.tree.active_frame_epoch(), Some(epoch));

            let scratch = ui.tree.push_scratch_str("input epoch").unwrap();
            let exiting = ui.tree.spawn(NodeKind::Box, Default::default());
            assert!(ui.tree.reserve_exit_snapshots(1));
            let exit = ui.tree.begin_exit_snapshot(exiting, 1).unwrap();
            assert!(ui.tree.set_exit_snapshot_remaining_tracks(exit, 0));

            let step = |ui: &mut HostedSurface,
                        text: &mut TextLayoutCache,
                        mount: &mut MountedBlueprint| {
                let deltas = |_: &mut UiTree,
                              _: &DataStore,
                              _: &MountedBlueprint,
                              _: &fret_data::patch::MountDelta| {};
                match entry {
                    "step" => ui.step(frame, text, [mount]),
                    "clock" => {
                        let clock = FrameClockSample {
                            frame_epoch: ui.next_native_frame_epoch(),
                            monotonic_ns: 0,
                            dt_seconds: 0.0,
                        };
                        ui.step_with_clock(frame, clock, text, [mount])
                    }
                    "overlay" => ui.step_with_overlay(frame, text, [mount], &mut Overlay),
                    "deltas" => ui.step_with_mount_deltas(frame, text, [mount], deltas),
                    _ => ui.step_with_overlay_and_mount_deltas(
                        frame,
                        text,
                        [mount],
                        &mut Overlay,
                        deltas,
                    ),
                }
            };
            if reject {
                assert!(
                    ui.store
                        .set(rows, UiValue::from(vec![1.into(), 2.into(), 3.into()]))
                );
            }
            let result = step(&mut ui, &mut text, &mut app.source);
            if reject {
                let error = result.unwrap_err();
                assert!(
                    error.to_string().contains("@bounded maximum"),
                    "{entry}: {error}"
                );
                assert!(ui.store.set(rows, UiValue::from(vec![1.into()])));
            } else {
                result.unwrap();
            }
            assert_eq!(
                ui.tree.active_frame_epoch(),
                None,
                "{entry}, reject={reject}"
            );
            assert_eq!(ui.next_native_frame_epoch(), epoch + 1);
            assert_eq!(ui.tree.resolve_str(&[], scratch), Some("input epoch"));
            assert!(ui.tree.kind(exiting).is_some());
            let [diagnostic] = ui.tree.last_mod_frame_diagnostics() else {
                panic!("expected one quota diagnostic");
            };
            assert_eq!(
                (diagnostic.mod_id, diagnostic.diagnostic.code),
                (mod_id, "W603")
            );

            step(&mut ui, &mut text, &mut app.source).unwrap();
            assert_eq!(ui.tree.active_frame_epoch(), None);
            assert_eq!(ui.next_native_frame_epoch(), epoch + 2);
            assert_eq!(ui.tree.resolve_str(&[], scratch), None);
            assert!(ui.tree.kind(exiting).is_none());
            assert!(ui.tree.last_mod_frame_diagnostics().is_empty());
        }
    }
}

#[test]
fn manual_presentations_share_a_repeated_explicit_epoch() {
    let (mut ui, mut app, _) = fixture();
    let mut text = TextLayoutCache::new();
    let frame = input(&ui, 80.0);
    let shared = frame.with_frame_epoch(7);
    ui.step(shared, &mut text, [&mut app.source]).unwrap();
    let scratch = ui.tree.push_scratch_str("shared frame").unwrap();
    let tick = ui.controls.frame_counter();
    ui.step(shared, &mut text, [&mut app.source]).unwrap();
    assert_eq!(ui.controls.frame_counter(), tick);
    assert_eq!(ui.next_native_frame_epoch(), 8);
    assert_eq!(ui.tree.resolve_str(&[], scratch), Some("shared frame"));
    ui.step(frame, &mut text, [&mut app.source]).unwrap();
    assert_eq!(ui.controls.frame_counter(), tick + 1);
    assert_eq!(ui.next_native_frame_epoch(), 9);
    assert_eq!(ui.tree.resolve_str(&[], scratch), None);
}
