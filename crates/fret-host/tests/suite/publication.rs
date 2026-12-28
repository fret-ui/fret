use fret_base::{BaseRuntime, UiSurfaceRuntime, WriteRejection};
use fret_core::{
    ChangeSource, EditMode, EditPhase, NodeId, PathId, UiAction, UiTree, text::TextLayoutCache,
};
use fret_data::{UiValue, parse_blueprint, patch::MountedBlueprint};
use fret_inspector::HistorySink;
use fret_inspector::{
    DocumentEdit, DocumentId, EditHistory, EditReceipt, EditValue, TargetEdit, TargetId, TargetRef,
    TransactionSink,
};

use fret_core::{InputEvent, InputResponse};
use fret_data::{DataStore, frame::PublishedAction};
use fret_host::{
    ClipboardService, HostApp, HostCommand, HostWindowId, SurfaceId, session::HostedSurface,
};

#[path = "../../src/shell/driver/publication_fixture.rs"]
mod publication_fixture;
use publication_fixture::{PublicationFixture, entries, publication_fixture, queue_edit};

#[derive(Default)]
struct Sink {
    value: i64,
    calls: usize,
}

impl TransactionSink<DocumentEdit> for Sink {
    type Receipt = EditReceipt;
    type Rejection = WriteRejection;

    fn apply(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
        let [change] = edit.changes.as_slice() else {
            panic!("expected one document edit");
        };
        assert_eq!(change.before, EditValue::Field(self.value.into()));
        let EditValue::Field(UiValue::I64(next)) = change.after else {
            panic!("expected an integer edit");
        };
        self.calls += 1;
        self.value = next;
        Ok(EditReceipt { applied: edit })
    }
}

struct App {
    mount: MountedBlueprint,
    source: NodeId,
    host_path: PathId,
    sink: Sink,
    history: EditHistory<DocumentEdit>,
    callbacks: Vec<&'static str>,
    errors: Vec<String>,
    fail_receive: bool,
}

impl HostApp for App {
    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
        std::iter::once(&mut self.mount)
    }

    fn flush_surface_mounts(
        &mut self,
        _: SurfaceId,
        runtime: &mut fret_base::UiSurfaceRuntime<'_>,
    ) -> Result<(), fret_data::BlueprintError> {
        runtime.flush([&mut self.mount])?;
        if self.fail_receive {
            return Err(fret_data::BlueprintError::new(
                Default::default(),
                "after admission",
            ));
        }
        Ok(())
    }

    fn on_actions(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        _: Option<&InputEvent>,
        _: &mut InputResponse,
        _: &mut ClipboardService,
        _: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let published = ui.tree.find_by_key(ui.root, "published").unwrap();
        assert!(self.mount.is_live_node(published));
        assert!(matches!(ui.published_actions(),
            [PublishedAction { action: UiAction::SetPath { path, phase: EditPhase::Commit, .. }, .. }]
            if *path == self.host_path));
        self.callbacks.push("on_actions");
        if self.sink.calls == 0 {
            queue_edit(ui, self.source, self.host_path, 2.into());
        }
        Vec::new()
    }

    fn unhandled_action(&mut self, _: SurfaceId, action: UiAction) {
        let UiAction::SetPath {
            path,
            mode: EditMode::Absolute(value),
            phase: EditPhase::Commit,
            ..
        } = action
        else {
            panic!("expected a published host intent");
        };
        assert_eq!(path, self.host_path);
        self.callbacks.push("unhandled_action");
        let before = self.sink.value.into();
        HistorySink::new(&mut self.history, &mut self.sink)
            .apply(DocumentEdit {
                label: "Change value".into(),
                path: "value".into(),
                changes: vec![TargetEdit {
                    target: TargetRef {
                        document: DocumentId(1),
                        target: TargetId(1),
                    },
                    before: EditValue::Field(before),
                    after: EditValue::Field(value),
                }],
            })
            .unwrap();
    }

    fn on_error(&mut self, _: HostWindowId, error: &str) {
        self.errors.push(error.into());
    }
}

fn setup() -> (HostedSurface, App, PathId, PathId) {
    let PublicationFixture {
        ui,
        mount,
        source,
        host_path,
        rows,
        local,
    } = publication_fixture();
    let app = App {
        mount,
        source,
        host_path,
        sink: Sink::default(),
        history: EditHistory::default(),
        callbacks: Vec::new(),
        errors: Vec::new(),
        fail_receive: false,
    };
    (ui, app, rows, local)
}

fn batch() -> (HostedSurface, App, PathId) {
    let (mut ui, app, rows, local) = setup();
    queue_edit(&mut ui, app.source, local, true.into());
    queue_edit(&mut ui, app.source, app.host_path, 1.into());
    (ui, app, rows)
}

fn settle(ui: &mut HostedSurface, app: &mut App) -> InputResponse {
    let mut response = InputResponse::default();
    let commands = ui.settle_input_with_app(
        app,
        &mut ClipboardService::default(),
        (HostWindowId::PRIMARY, SurfaceId::ROOT),
        None,
        &mut response,
        &mut TextLayoutCache::new(),
    );
    assert!(commands.is_empty());
    response
}

#[test]
fn phase_a_rejection_retains_the_batch_before_callbacks_and_sink() {
    let (mut ui, mut app, rows) = batch();
    assert!(ui.store.set(rows, entries(true)));
    let revision = ui.store.value_revision();
    assert!(settle(&mut ui, &mut app).suppressed);
    assert!(matches!(app.errors.as_slice(), [error] if error.contains("@bounded maximum")));
    assert!(app.callbacks.is_empty());
    assert_eq!((app.sink.calls, app.sink.value), (0, 0));
    assert_eq!(app.history.undo_len(), 0);
    assert_eq!(app.history.version(), 0);
    assert_eq!(ui.store.value_revision(), revision);
    assert!(ui.tree.find_by_key(ui.root, "published").is_none());
    assert!(ui.tree.has_input_output());
    assert!(ui.store.set(rows, entries(false)));
    assert!(!settle(&mut ui, &mut app).suppressed);
    assert_eq!((app.sink.calls, app.sink.value), (1, 1));
}

#[test]
fn confirmation_runs_after_admission_and_its_decision_survives_rejection() {
    use fret_core::EventKind;
    use fret_data::{ActionPermission, BlueprintDraft, MountId, SandboxPolicy};

    struct ConfirmApp {
        mounts: [MountedBlueprint; 2],
        confirmations: usize,
        actions: usize,
        errors: usize,
    }

    impl HostApp for ConfirmApp {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
            self.mounts.iter_mut()
        }

        fn flush_surface_mounts(
            &mut self,
            _: SurfaceId,
            runtime: &mut UiSurfaceRuntime<'_>,
        ) -> Result<(), fret_data::BlueprintError> {
            runtime
                .publish(self.mounts.iter_mut(), |_, _, _, _| {})
                .map(|_| ())
        }

        fn confirm_authored_action(
            &mut self,
            _: SurfaceId,
            _: &fret_core::AuthoredEvent,
            _: fret_core::ActionId,
            prompt: &str,
        ) -> bool {
            assert_eq!(prompt, "Save?");
            self.confirmations += 1;
            true
        }

        fn unhandled_published_action(&mut self, _: SurfaceId, item: PublishedAction) {
            assert!(matches!(item.action, UiAction::Trigger { .. }));
            self.actions += 1;
        }

        fn on_error(&mut self, _: HostWindowId, error: &str) {
            assert!(error.contains("@bounded maximum"), "{error}");
            self.errors += 1;
        }
    }

    let (mut ui, fixture, rows, _) = setup();
    let namespace = MountId("mod.editor".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.allow_action(
        "mod.editor.save",
        ActionPermission {
            confirmation: Some("Save?".into()),
        },
    );
    let mount = BlueprintDraft::new(
        parse_blueprint(
            r#"
@fret(1)
action save() = "save"
export component Main() {
    state saved: Bool = false

    button &save(key: "save") {
        on click => {
            set saved = true
            emit save()
        }
    }
}
"#,
        )
        .unwrap(),
    )
    .mount(
        &mut ui.tree,
        &mut ui.store,
        "Main",
        Some(namespace),
        &policy,
    )
    .unwrap();
    let saved = mount.local_path(mount.root_instance(), "saved").unwrap();
    let save = ui.tree.find_by_key(mount.root(), "save").unwrap();
    assert!(
        ui.tree
            .trigger(save, &EventKind::Click, ChangeSource::Mouse)
    );
    let mut app = ConfirmApp {
        mounts: [mount, fixture.mount],
        confirmations: 0,
        actions: 0,
        errors: 0,
    };
    let mut clipboard = ClipboardService::default();
    let mut text = TextLayoutCache::new();
    for (over_limit, expected) in [
        (true, (0, 0, 1)),
        (false, (1, 0, 1)),
        (true, (1, 0, 2)),
        (false, (1, 1, 2)),
    ] {
        assert!(ui.store.set(rows, entries(over_limit)));
        let mut response = InputResponse::default();
        ui.settle_input_with_app(
            &mut app,
            &mut clipboard,
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            None,
            &mut response,
            &mut text,
        );
        assert_eq!(response.suppressed, over_limit);
        assert_eq!((app.confirmations, app.actions, app.errors), expected);
        assert_eq!(ui.store.get(saved), Some(&UiValue::Bool(app.actions == 1)));
    }
}

#[test]
fn phase_b_publication_precedes_host_delivery_and_defers_callback_edits() {
    let (mut ui, mut app, _) = batch();
    assert!(ui.tree.find_by_key(ui.root, "published").is_none());
    assert!(!settle(&mut ui, &mut app).suppressed);
    assert!(app.errors.is_empty());
    assert_eq!(app.callbacks, ["on_actions", "unhandled_action"]);
    assert_eq!((app.sink.calls, app.sink.value), (1, 1));
    assert_eq!(app.history.undo_len(), 1);
    assert!(matches!(ui.tree.pending_actions(),
        [UiAction::SetPath { path, mode: EditMode::Absolute(UiValue::I64(2)), .. }] if *path == app.host_path));

    assert!(!settle(&mut ui, &mut app).suppressed);
    assert!(app.errors.is_empty());
    assert_eq!(
        app.callbacks,
        [
            "on_actions",
            "unhandled_action",
            "on_actions",
            "unhandled_action"
        ]
    );
    assert_eq!((app.sink.calls, app.sink.value), (2, 2));
    assert_eq!(app.history.undo_len(), 2);
    assert!(!ui.tree.has_input_output());
}

#[test]
fn error_after_admission_keeps_the_committed_host_effects() {
    let (mut ui, mut app, _) = batch();
    app.fail_receive = true;
    assert!(settle(&mut ui, &mut app).suppressed);
    assert_eq!((app.sink.calls, app.sink.value), (1, 1));
    assert!(matches!(app.errors.as_slice(), [error] if error.contains("after admission")));
    assert_eq!(app.callbacks, ["on_actions", "unhandled_action"]);
}

#[test]
fn an_identical_action_queued_by_on_actions_is_delivered_in_the_next_batch() {
    #[derive(Default)]
    struct Reenter {
        delivered: Vec<PublishedAction>,
    }

    impl HostApp for Reenter {
        fn on_actions(
            &mut self,
            _: SurfaceId,
            ui: &mut HostedSurface,
            _: Option<&InputEvent>,
            _: &mut InputResponse,
            _: &mut ClipboardService,
            _: &mut TextLayoutCache,
        ) -> Vec<HostCommand> {
            let [item] = ui.published_actions() else {
                panic!("expected a sealed action")
            };
            assert!(std::ptr::eq(
                ui.published_action(&item.action).unwrap(),
                item
            ));
            let action = item.action.clone();
            assert!(ui.published_action(&action).is_none());
            if self.delivered.is_empty() {
                ui.tree.emit_action(action);
            }
            Vec::new()
        }

        fn unhandled_published_action(&mut self, _: SurfaceId, action: PublishedAction) {
            self.delivered.push(action);
        }
    }

    let (mut ui, fixture, _, _) = setup();
    queue_edit(&mut ui, fixture.source, fixture.host_path, 1.into());
    let mut app = Reenter::default();
    for count in 1..=2 {
        let mut response = InputResponse::default();
        ui.settle_input_with_app(
            &mut app,
            &mut ClipboardService::default(),
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            None,
            &mut response,
            &mut TextLayoutCache::new(),
        );
        assert!(!response.suppressed);
        assert_eq!(app.delivered.len(), count);
    }
    assert_eq!(app.delivered[0].action, app.delivered[1].action);
    assert!(!ui.tree.has_input_output());
}

#[test]
fn native_publisher_keeps_a_transactional_row_projection_as_a_host_intent() {
    use fret_base::{ControlEvent, ControlInput, WriterAuthority};
    use fret_core::SeatId;

    struct ProjectedApp {
        mount: MountedBlueprint,
        delivered: Vec<PublishedAction>,
    }
    impl HostApp for ProjectedApp {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
            std::iter::once(&mut self.mount)
        }

        fn on_actions(
            &mut self,
            _: SurfaceId,
            ui: &mut HostedSurface,
            _: Option<&InputEvent>,
            _: &mut InputResponse,
            _: &mut ClipboardService,
            _: &mut TextLayoutCache,
        ) -> Vec<HostCommand> {
            self.delivered = ui.take_published_actions();
            Vec::new()
        }
    }

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = BaseRuntime::default();
    let initial = store.path("initial");
    let rows = UiValue::from(vec![UiValue::from(std::collections::BTreeMap::from([
        ("id".into(), UiValue::U64(7)),
        ("checked".into(), UiValue::Bool(false)),
    ]))]);
    assert!(store.set(initial, rows.clone()));
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"
            @fret(1)
            struct Row { id: RowKey; checked: Bool }
            extern rows: List<Row> = "initial"

            export component Main() {
                col {
                    for row, index in rows key row.id {
                        toggle(key: "toggle", value <=> rows[index].checked) {
                            frame(key: "trigger") @wire(headless::Toggle::Trigger) as part trigger
                        }
                    }
                }
            }
        "#,
            )
            .unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let toggle = tree.find_by_key(root, "toggle").unwrap();
    let trigger = tree.find_by_key(root, "trigger").unwrap();
    let local = mount.write_binding(toggle, "value").unwrap().path;
    let host = initial;
    assert!(store.register_transactional_row_source(&mount, host));
    let key = controls
        .handle(
            &mut tree,
            &mut store,
            root,
            ControlInput {
                target: trigger,
                seat: SeatId::PRIMARY,
                source: ChangeSource::Keyboard,
                event: ControlEvent::Activate,
            },
        )
        .unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    let mut app = ProjectedApp {
        mount,
        delivered: Vec::new(),
    };
    let mut response = InputResponse::default();
    ui.settle_input_with_app(
        &mut app,
        &mut ClipboardService::default(),
        (HostWindowId::PRIMARY, SurfaceId::ROOT),
        None,
        &mut response,
        &mut TextLayoutCache::new(),
    );
    assert!(!response.suppressed);
    assert_eq!(app.delivered.len(), 2);
    for (item, phase) in app
        .delivered
        .iter()
        .zip([EditPhase::Begin, EditPhase::Commit])
    {
        assert_eq!(item.edit_phase(), Some(phase));
        assert_eq!(
            item.writer,
            Some(WriterAuthority::ProjectedHostPath { local, host })
        );
        assert_eq!(item.occupant, ui.tree.occupant_id(toggle));
        assert!(
            matches!(item.action, UiAction::SetPath { path, tx, .. } if path == local && tx.0 == key.tx)
        );
    }
    assert_eq!(ui.store.get(host), Some(&rows));
}

#[test]
fn host_veto_leaves_modal_open_and_acceptance_settles_its_base_port() {
    use super::common::dispatch_surface_input;
    use fret_core::layout::{LayoutPass, ViewportMetrics};
    use fret_core::{KeyCode, KeyStroke, UiValue, behaviors::DismissAttempt};

    struct App {
        accept: bool,
        checked: usize,
        mount: fret_data::patch::MountedBlueprint,
    }
    impl HostApp for App {
        fn frame_mounts(
            &mut self,
            _: SurfaceId,
        ) -> impl Iterator<Item = &mut fret_data::patch::MountedBlueprint> {
            std::iter::once(&mut self.mount)
        }

        fn accept_dismiss_attempt(
            &mut self,
            _: SurfaceId,
            ui: &HostedSurface,
            attempt: DismissAttempt,
        ) -> bool {
            self.checked += 1;
            assert_eq!(ui.tree.layer_surface(attempt.root), Some(ui.root));
            assert_eq!(ui.tree.focused(), ui.tree.find_by_key(ui.root, "editor"));
            assert!(ui.tree.is_text_editing(ui.tree.focused().unwrap()));
            self.accept
        }
    }

    let mut tree = UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mut controls = fret_base::BaseRuntime::default();
    let mount = controls
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(
                r#"
            @fret(1)

            export component Main() {
                state shown: Bool = true

                dialog &dialog(key: "dialog", open <=> shown) {
                    button &trigger(a11y_label: "Open") @wire(headless::Dialog::Trigger) as part trigger
                    frame &panel(key: "panel", w: 180dp, h: 100dp) @wire(headless::Dialog::Content) as part content {
                        text_input &editor(key: "editor", w: 120dp, h: 30dp, autofocus: true)
                    }
                }
            }
        "#,
            )
            .unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let [dialog, panel, editor] =
        ["dialog", "panel", "editor"].map(|key| tree.find_by_key(root, key).unwrap());
    let control = controls.control(dialog).unwrap();
    let path = mount.local_path(mount.root_instance(), "shown").unwrap();
    let mut ui = HostedSurface::new(tree, store, controls, root);
    let mut text = TextLayoutCache::new();
    ui.tree
        .layout(LayoutPass::new(ViewportMetrics::new([320.0, 240.0])).with_text(&mut text, 1.0));
    assert!(ui.tree.set_focus_in(root, editor));
    let stroke = KeyStroke::logical(KeyCode::Escape, Default::default());
    let escape = InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    };
    let mut app = App {
        accept: false,
        checked: 0,
        mount,
    };
    let mut active_touches = Vec::new();
    for accept in [false, true] {
        app.accept = accept;
        let mut response = dispatch_surface_input(&mut ui, &mut active_touches, &escape, |_| None);
        assert!(response.consumed);
        assert_eq!(ui.tree.layer_surface(panel), Some(root));
        ui.settle_input_with_app(
            &mut app,
            &mut ClipboardService::default(),
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            Some(&escape),
            &mut response,
            &mut text,
        );
        assert_eq!(ui.store.get(path), Some(&UiValue::Bool(true)));
        if accept {
            ui.settle_input_with_app(
                &mut app,
                &mut ClipboardService::default(),
                (HostWindowId::PRIMARY, SurfaceId::ROOT),
                None,
                &mut InputResponse::default(),
                &mut text,
            );
        }
        assert_eq!(ui.store.get(path), Some(&UiValue::Bool(!accept)));
        assert_eq!(
            ui.controls.state(control).unwrap().accepted_value(),
            &UiValue::Bool(!accept)
        );
        assert_eq!(ui.tree.layer_surface(panel), (!accept).then_some(root));
        assert_eq!(ui.tree.is_text_editing(editor), !accept);
        dispatch_surface_input(
            &mut ui,
            &mut active_touches,
            &InputEvent::KeyUp {
                stroke: stroke.clone(),
            },
            |_| None,
        );
    }
    assert_eq!(app.checked, 2);
}

#[test]
fn six_panels_share_the_registered_font_and_draw_list_namespace() {
    use fret_core::{NodeKind, NodeStyle, behaviors::KeepLifecycle, layout::ViewportMetrics};
    use fret_data::frame::SurfaceFrameInput;
    use fret_host::{HostConfig, HostSession};

    let panel = |count: usize| {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
        let label = ui.tree.spawn(
            NodeKind::Text("A".repeat(count).into()),
            NodeStyle::default(),
        );
        ui.tree.append_child(ui.root, label).unwrap();
        ui
    };
    let mut session = HostSession::new(HostConfig::default(), panel(1));
    *session.text_cache_mut() = TextLayoutCache::new();
    assert!(
        session
            .text_cache_mut()
            .register_font_bytes(ttf_noto_sans::REGULAR)
            > 0
    );
    let namespace = session.text_cache_mut().font_namespace();
    let ids = [
        SurfaceId::ROOT,
        SurfaceId(2),
        SurfaceId(3),
        SurfaceId(4),
        SurfaceId(5),
        SurfaceId(6),
    ];
    for (index, &id) in ids.iter().enumerate().skip(1) {
        assert!(session.add_tab(id, panel(index + 1), KeepLifecycle::Keep));
    }

    let mut text = std::mem::take(session.text_cache_mut());
    let mut font_id = None;
    for (index, id) in ids.into_iter().enumerate() {
        let ui = session.surface_mut(id).unwrap();
        let viewport = ViewportMetrics::new([240.0, 64.0]);
        let input = SurfaceFrameInput::new(ui.root, viewport, 1.0 + (index % 2) as f32, 0.0);
        ui.step_with_app(id, input, &mut text, &mut ()).unwrap();
        let list = ui.draw_list();
        assert_eq!(list.font_scope().namespace, namespace);
        assert_eq!(list.glyphs().len(), index + 1);
        let resolved_font = list.glyphs()[0].key.font_id;
        assert_eq!(*font_id.get_or_insert(resolved_font), resolved_font);
    }
    *session.text_cache_mut() = text;
}

#[cfg(not(feature = "system-fonts"))]
#[test]
fn default_policy_uses_only_compiled_font_sources() {
    use fret_core::NodeKind;
    use fret_host::{FontPolicy, HostConfig, HostSession};

    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, Default::default());
    let ui = HostedSurface::new(tree, Default::default(), Default::default(), root);
    let mut host = HostSession::new(HostConfig::default(), ui);
    assert_eq!(FontPolicy::default(), FontPolicy::SystemFallback);
    assert_eq!(
        host.text_cache_mut().has_fonts(),
        cfg!(feature = "bundled-fonts")
    );
}

#[test]
fn acknowledge_port_settles_native_text_without_a_controller_key() {
    use fret_core::{
        CommitPolicy, FocusMode, NodeKind, NodeStyle, TextSettlementStatus, WriteBinding,
        text::TextEditConfig,
    };
    use fret_data::SettleBackend;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("caption");
    let id = tree.spawn(
        NodeKind::Text(Default::default()),
        NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
    );
    tree.set_text_input(id, Some(TextEditConfig::default()));
    tree.set_write_bindings(
        id,
        &[(
            "value".into(),
            WriteBinding {
                path,
                commit: CommitPolicy::Change,
            },
        )],
    );
    assert!(tree.set_focus_in(id, id));
    let mut surface = HostedSurface::new(tree, store, BaseRuntime::default(), id);
    for accept in [true, false] {
        assert!(
            surface
                .tree
                .paste_text(id, " proposed ", ChangeSource::Keyboard)
        );
        let action = surface
            .store
            .publish_frame(&mut surface.tree, [])
            .unwrap()
            .actions
            .remove(0)
            .action;
        assert!(surface.controls.edit_key_for_action(&action).is_none());
        let expected = if accept {
            assert!(surface.store.set(path, "proposed".into()));
            let revision = surface.store.revision(path).unwrap();
            surface.acknowledge_port(&action, Ok(("proposed".into(), revision)));
            assert_eq!(surface.tree.text_edit(id).unwrap().draft(), "proposed");
            TextSettlementStatus::Applied {
                accepted_rev: revision,
            }
        } else {
            surface.acknowledge_port(
                &action,
                Err(fret_data::WriteRejection {
                    code: "invalid".into(),
                    message: "Invalid caption".into(),
                }),
            );
            TextSettlementStatus::Rejected
        };
        assert_eq!(surface.tree.pending_text_edits(id).len(), 0);
        assert_eq!(surface.tree.last_text_settlement(id).unwrap().2, expected);
    }
}
