use super::*;
use fret_base::BaseRuntime;
use fret_inspector::{InspectorDocument, InspectorSession, ReflectedDocument};

#[test]
fn document_actions_settle_multi_target_drafts_axes_and_overrides() {
    let skin = SKIN
        .replace("fret.inspector.optional", "fret.inspector.revert")
        .replace(
            r#"line.optional == true && line.path == "maybe""#,
            r#"line.path == "weight""#,
        )
        .replace(
            r#"line.role == "field" && line.kind == "string""#,
            r#"line.kind == "string" || line.role == "channel""#,
        );
    let mut ui = Harness::with_skin(&skin);
    ui.inspector.set_selection(DOCUMENT, [A, B]);
    ui.entries.0.get_mut(&target(B)).unwrap().rejects_title = true;
    ui.refresh();
    let title = ui.editor("field", "Fabric");
    let axis = ui
        .rows()
        .find(|row| {
            row["role"].as_str() == Some("channel") && row["path"].as_str() == Some("position")
        })
        .unwrap();
    let axis = ui.editor_for_row(axis["id"].as_str().unwrap());
    ui.queue_input(title, "reserved");
    let Harness {
        mut tree,
        mut store,
        mount,
        parts,
        inspector,
        mut entries,
    } = ui;
    let mut session =
        InspectorSession::attach(&tree, &mut store, mount, parts.root(), inspector).unwrap();
    let mut controls = BaseRuntime::default();
    let mut history = EditHistory::<DocumentEdit>::default();
    session
        .sync_document(
            &mut tree,
            &mut store,
            &ReflectedDocument::new(&mut entries, &mut history),
        )
        .unwrap();
    let batch = store
        .publish_frame(&mut tree, [session.mount_mut()])
        .unwrap();
    let mut action = batch.into_published_actions().pop().unwrap();
    let mut deliver = |session: &mut InspectorSession,
                       tree: &mut UiTree,
                       store: &mut DataStore,
                       action: &fret_data::frame::PublishedAction,
                       entries: &mut Entries,
                       history: &mut EditHistory<DocumentEdit>| {
        session
            .handle_action_with_document(
                tree,
                store,
                &mut controls,
                action,
                &mut ReflectedDocument::new(entries, history),
            )
            .unwrap()
            .unwrap()
    };
    assert!(
        matches!(deliver(&mut session, &mut tree, &mut store, &action, &mut entries, &mut history), InspectorAction::Rejected(issue) if issue.code() == "name.reserved")
    );
    assert_eq!(history.undo_len(), 0);
    assert_eq!(
        session.controller().draft("title", None).unwrap().mode(),
        &EditMode::Absolute("reserved".into())
    );
    for id in [A, B] {
        assert_eq!(entries.0[&target(id)].values["title"], "Cloth".into());
    }
    entries.0.get_mut(&target(B)).unwrap().rejects_title = false;
    let UiAction::SetPath { tx, .. } = &mut action.action else {
        panic!("expected a projected field edit")
    };
    *tx = TransactionId::allocate();
    assert!(
        matches!(deliver(&mut session, &mut tree, &mut store, &action, &mut entries, &mut history), InspectorAction::Applied(receipt) if receipt.applied().changes().len() == 2)
    );
    assert!(session.controller().draft("title", None).is_none());
    let UiAction::SetPath {
        source,
        path,
        tx,
        mode,
        ..
    } = &mut action.action
    else {
        unreachable!()
    };
    *source = axis;
    *path = session.mount().write_binding(axis, "value").unwrap().path();
    *tx = TransactionId::allocate();
    *mode = EditMode::Absolute(7.0.into());
    action.occupant = tree.occupant_id(axis);
    assert!(matches!(
        deliver(
            &mut session,
            &mut tree,
            &mut store,
            &action,
            &mut entries,
            &mut history
        ),
        InspectorAction::Applied(_)
    ));
    let button = node_with_test_id(session.mount(), &store, "presence").unwrap();
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Keyboard));
    let batch = store
        .publish_frame(&mut tree, [session.mount_mut()])
        .unwrap();
    assert!(matches!(
        deliver(
            &mut session,
            &mut tree,
            &mut store,
            &batch.actions()[0],
            &mut entries,
            &mut history
        ),
        InspectorAction::Applied(_)
    ));
    for id in [A, B] {
        let entry = &entries.0[&target(id)];
        assert_eq!(entry.values["title"], "reserved".into());
        assert_eq!(entry.values["position"], UiValue::Vec3([7., 2., 3.]));
        assert_eq!(entry.local, None);
    }
    assert_eq!(history.undo_len(), 3);
}

#[test]
fn multi_field_document_edit_applies_rolls_back_and_replays_undo_redo() {
    use fret_inspector::{EditValue, FieldPatch, TargetEdit};

    let mut entries = Entries(BTreeMap::from([
        (target(A), Entry::new()),
        (target(B), Entry::new()),
    ]));
    let mut history = EditHistory::<DocumentEdit>::default();

    // Duplicate (path, target) is rejected eagerly by batch/from_patches.
    let dup = DocumentEdit::batch(
        "Duplicate",
        vec![
            DocumentEdit::new(
                "First",
                "title",
                vec![TargetEdit::new(
                    target(A),
                    EditValue::Field("Cloth".into()),
                    EditValue::Field("Silk".into()),
                )],
            ),
            DocumentEdit::new(
                "Second",
                "title",
                vec![TargetEdit::new(
                    target(A),
                    EditValue::Field("Silk".into()),
                    EditValue::Field("Wool".into()),
                )],
            ),
        ],
    );
    assert_eq!(dup.unwrap_err().code().as_str(), "edit.invalid");

    // Partial failure on a later field/target rolls back every earlier field mutation.
    entries.0.get_mut(&target(B)).unwrap().rejects_title = true;
    let failing = DocumentEdit::from_patches(
        "Transform + Rename",
        vec![
            FieldPatch::new(
                "offset",
                vec![
                    TargetEdit::new(
                        target(A),
                        EditValue::Field(UiValue::Vec2([4.0, 8.0])),
                        EditValue::Field(UiValue::Vec2([10.0, 20.0])),
                    ),
                    TargetEdit::new(
                        target(B),
                        EditValue::Field(UiValue::Vec2([4.0, 8.0])),
                        EditValue::Field(UiValue::Vec2([10.0, 20.0])),
                    ),
                ],
            ),
            FieldPatch::new(
                "title",
                vec![
                    TargetEdit::new(
                        target(A),
                        EditValue::Field("Cloth".into()),
                        EditValue::Field("reserved".into()),
                    ),
                    TargetEdit::new(
                        target(B),
                        EditValue::Field("Cloth".into()),
                        EditValue::Field("reserved".into()),
                    ),
                ],
            ),
        ],
    )
    .unwrap();
    let err = ReflectedDocument::new(&mut entries, &mut history)
        .apply_edit(failing)
        .unwrap_err();
    assert_eq!(err.code().as_str(), "name.reserved");
    assert_eq!(history.undo_len(), 0);
    for id in [A, B] {
        assert_eq!(
            entries.0[&target(id)].values["offset"],
            UiValue::Vec2([4.0, 8.0])
        );
        assert_eq!(entries.0[&target(id)].values["title"], "Cloth".into());
    }

    // Successful multi-field batch applies atomically and supports undo/redo.
    entries.0.get_mut(&target(B)).unwrap().rejects_title = false;
    let batch = DocumentEdit::batch(
        "Batch Update",
        vec![
            DocumentEdit::new(
                "UV",
                "offset",
                vec![
                    TargetEdit::new(
                        target(A),
                        EditValue::Field(UiValue::Vec2([4.0, 8.0])),
                        EditValue::Field(UiValue::Vec2([12.0, 24.0])),
                    ),
                    TargetEdit::new(
                        target(B),
                        EditValue::Field(UiValue::Vec2([4.0, 8.0])),
                        EditValue::Field(UiValue::Vec2([12.0, 24.0])),
                    ),
                ],
            ),
            DocumentEdit::new(
                "Fabric",
                "title",
                vec![
                    TargetEdit::new(
                        target(A),
                        EditValue::Field("Cloth".into()),
                        EditValue::Field("Linen".into()),
                    ),
                    TargetEdit::new(
                        target(B),
                        EditValue::Field("Cloth".into()),
                        EditValue::Field("Linen".into()),
                    ),
                ],
            ),
            DocumentEdit::new(
                "Position",
                "position",
                vec![TargetEdit::new(
                    target(A),
                    EditValue::Field(UiValue::Vec3([1.0, 2.0, 3.0])),
                    EditValue::Field(UiValue::Vec3([5.0, 6.0, 7.0])),
                )],
            ),
        ],
    )
    .unwrap();
    assert!(batch.is_multi_field());
    assert_eq!(batch.reversed().reversed(), batch);
    let paths: Vec<_> = batch.field_edits().map(|(path, _)| path).collect();
    assert_eq!(paths, vec!["offset", "title", "position"]);

    let receipt = ReflectedDocument::new(&mut entries, &mut history)
        .apply_edit(batch)
        .unwrap();
    assert!(receipt.applied().is_multi_field());
    assert_eq!(history.undo_len(), 1);
    for id in [A, B] {
        assert_eq!(
            entries.0[&target(id)].values["offset"],
            UiValue::Vec2([12.0, 24.0])
        );
        assert_eq!(entries.0[&target(id)].values["title"], "Linen".into());
    }
    assert_eq!(
        entries.0[&target(A)].values["position"],
        UiValue::Vec3([5.0, 6.0, 7.0])
    );

    // Undo restores all three fields in one transaction.
    assert!(
        ReflectedDocument::new(&mut entries, &mut history)
            .undo()
            .unwrap()
    );
    for id in [A, B] {
        assert_eq!(
            entries.0[&target(id)].values["offset"],
            UiValue::Vec2([4.0, 8.0])
        );
        assert_eq!(entries.0[&target(id)].values["title"], "Cloth".into());
    }
    assert_eq!(
        entries.0[&target(A)].values["position"],
        UiValue::Vec3([1.0, 2.0, 3.0])
    );

    // Redo reapplies all three fields in one transaction.
    assert!(
        ReflectedDocument::new(&mut entries, &mut history)
            .redo()
            .unwrap()
    );
    for id in [A, B] {
        assert_eq!(
            entries.0[&target(id)].values["offset"],
            UiValue::Vec2([12.0, 24.0])
        );
        assert_eq!(entries.0[&target(id)].values["title"], "Linen".into());
    }
    assert_eq!(
        entries.0[&target(A)].values["position"],
        UiValue::Vec3([5.0, 6.0, 7.0])
    );
}

#[test]
fn generic_widget_gestures_support_custom_widgets_preview_retry_and_cancel() {
    let mut entries = Entries(BTreeMap::from([
        (target(A), Entry::new()),
        (target(B), Entry::new()),
    ]));
    entries.0.get_mut(&target(B)).unwrap().rejects_title = true;
    let mut history = EditHistory::<DocumentEdit>::default();
    let mut controller = InspectorController::default();
    controller.widgets.register_tag(
        "custom_fabric",
        FieldWidget::new("fabric_picker", FieldWidgetKind::Custom),
    );
    controller
        .widgets
        .tag_field(SchemaId("Entry".into()), "title", "custom_fabric");
    controller.set_selection(DOCUMENT, [A, B]);
    controller.refresh(&entries);

    // Begin gesture; a second begin on the same path conflicts.
    let gesture = controller.begin_widget_edit("title").unwrap();
    assert_eq!(
        controller
            .begin_widget_edit("title")
            .unwrap_err()
            .code()
            .as_str(),
        "widget.gesture"
    );

    // Live preview builds a DocumentEdit without mutating targets or retiring the gesture.
    let preview = controller
        .preview_widget_edit("title", gesture, "PreviewSilk".into())
        .unwrap();
    assert_eq!(preview.path(), "title");
    assert_eq!(preview.changes().len(), 2);
    assert_eq!(entries.0[&target(A)].values["title"], "Cloth".into());

    // Rejected commit keeps the gesture active so the host can retry or cancel.
    {
        let mut sink = ReflectedSink::new(&mut entries);
        let mut hist = HistorySink::new(&mut history, &mut sink);
        let err = controller
            .commit_widget_edit("title", gesture, "reserved".into(), &mut hist)
            .unwrap_err();
        assert_eq!(err.code().as_str(), "name.reserved");
    }
    assert_eq!(history.undo_len(), 0);
    assert_eq!(entries.0[&target(A)].values["title"], "Cloth".into());

    // Retry succeeds on the same gesture credential and updates both targets.
    {
        let mut sink = ReflectedSink::new(&mut entries);
        let mut hist = HistorySink::new(&mut history, &mut sink);
        let receipt = controller
            .commit_widget_edit("title", gesture, "Velvet".into(), &mut hist)
            .unwrap();
        assert_eq!(receipt.applied().changes().len(), 2);
    }
    assert_eq!(history.undo_len(), 1);
    for id in [A, B] {
        assert_eq!(entries.0[&target(id)].values["title"], "Velvet".into());
    }
    // Stale credential can no longer cancel or commit.
    assert!(!controller.cancel_widget_edit("title", gesture));

    // Fresh gesture can be cancelled cleanly without touching targets.
    let second = controller.begin_widget_edit("title").unwrap();
    assert!(controller.cancel_widget_edit("title", second));
    assert!(!controller.cancel_widget_edit("title", second));
    assert_eq!(entries.0[&target(A)].values["title"], "Velvet".into());
}

#[test]
fn inspector_document_preview_edit_receives_live_non_color_drafts() {
    struct PreviewingDocument<'a> {
        inner: ReflectedDocument<'a, DocumentEdit>,
        previews: Vec<DocumentEdit>,
    }

    impl fret_inspector::InspectorDocument for PreviewingDocument<'_> {
        fn targets(&self) -> &dyn InspectorTargets {
            self.inner.targets()
        }

        fn apply_edit(
            &mut self,
            edit: DocumentEdit,
        ) -> Result<fret_inspector::EditReceipt, fret_inspector::WriteRejection> {
            self.inner.apply_edit(edit)
        }

        fn preview_edit(&mut self, edit: &DocumentEdit) {
            self.previews.push(edit.clone());
        }
    }

    let mut ui = Harness::with_skin(SKIN);
    ui.inspector.set_selection(DOCUMENT, [A]);
    ui.refresh();
    let title = ui.editor("field", "Fabric");
    ui.queue_input(title, "Denim");
    let Harness {
        mut tree,
        mut store,
        mount,
        parts,
        inspector,
        mut entries,
    } = ui;
    let mut session =
        InspectorSession::attach(&tree, &mut store, mount, parts.root(), inspector).unwrap();
    let mut controls = BaseRuntime::default();
    let mut history = EditHistory::<DocumentEdit>::default();
    session
        .sync_document(
            &mut tree,
            &mut store,
            &ReflectedDocument::new(&mut entries, &mut history),
        )
        .unwrap();
    let batch = store
        .publish_frame(&mut tree, [session.mount_mut()])
        .unwrap();
    let base_action = batch.into_published_actions().pop().unwrap();
    let tx = TransactionId::allocate();

    let make_action = |phase: EditPhase, value: &str| {
        let mut published = base_action.clone();
        let UiAction::SetPath {
            mode,
            phase: action_phase,
            tx: action_tx,
            ..
        } = &mut published.action
        else {
            panic!("expected a projected field edit");
        };
        *mode = EditMode::Absolute(value.into());
        *action_phase = phase;
        *action_tx = tx;
        published
    };

    let mut doc = PreviewingDocument {
        inner: ReflectedDocument::new(&mut entries, &mut history),
        previews: Vec::new(),
    };
    let begin = make_action(EditPhase::Begin, "C");
    session
        .handle_action_with_document(&mut tree, &mut store, &mut controls, &begin, &mut doc)
        .unwrap();
    assert!(doc.previews.is_empty());

    let live = make_action(EditPhase::Live, "Denim");
    let res = session
        .handle_action_with_document(&mut tree, &mut store, &mut controls, &live, &mut doc)
        .unwrap();
    assert_eq!(res, Some(InspectorAction::Handled));
    assert_eq!(doc.previews.len(), 1);
    assert_eq!(doc.previews[0].path(), "title");
    assert_eq!(
        doc.previews[0].changes()[0].after(),
        &fret_inspector::EditValue::Field("Denim".into())
    );
    // Accepted targets and history remain untouched during live preview.
    assert_eq!(
        doc.targets().resolve(target(A)).unwrap().get_field("title"),
        Some("Cloth".into())
    );

    let commit = make_action(EditPhase::Commit, "Denim");
    let res = session
        .handle_action_with_document(&mut tree, &mut store, &mut controls, &commit, &mut doc)
        .unwrap();
    assert!(matches!(res, Some(InspectorAction::Applied(_))));
    assert_eq!(entries.0[&target(A)].values["title"], "Denim".into());
    assert_eq!(history.undo_len(), 1);
}

#[test]
fn single_pass_inspector_parts_publish_matches_model_and_studio_outputs() {
    let rows_defs = include_str!("../../fixtures/inspector_rows.fret");
    let rows_defs = rows_defs.strip_prefix("@fret(1)").unwrap_or(rows_defs);
    let body = format!(
        "{rows_defs}\n{}",
        r#"
extern readonly model: InspectorModel
extern readonly rows: List<InspectorRow>
extern readonly studio: StudioModel
extern editors: List<InspectorFieldRow>

export component Main() {
    state query: String = ""
    reflection_inspector &panel(
        model: model,
        rows: rows,
        editors: editors,
        studio_model: studio,
    ) {
        col {
            text_input &filter(value <=> query using .change, w: 120dp, h: 24dp) as part filter
            col as part sections {
                for row in editors key row.id {
                    text(row.label)
                }
            }
        }
    }
}
"#
    );
    let blueprint = super::model::studio_blueprint_with_source(
        r#"import { InspectorModel as StudioModel } from "@fret_ui/studio""#,
        &body,
    );

    let mut entries = Entries(BTreeMap::from([
        (target(A), Entry::new()),
        (target(B), Entry::new()),
    ]));
    entries
        .0
        .get_mut(&target(B))
        .unwrap()
        .values
        .insert("position", UiValue::Vec3([4.0, 2.0, 9.0]));

    // 1) Publish via InspectorParts (single-pass controller.view() + direct editors slice).
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let model_path = store.path("model");
    let rows_path = store.path("rows");
    let editors_path = store.path("editors");
    let studio_path = store.path("studio");
    let initial = InspectorModel::new(DOCUMENT, vec![A, B]);
    assert!(store.set(model_path, initial.to_value()));
    assert!(store.set(rows_path, UiValue::List([].into())));
    assert!(store.set(editors_path, UiValue::List([].into())));
    assert!(store.set(studio_path, initial.initial_studio_value()));

    let mut tags = fret_base::CONTROL_TAGS.to_vec();
    tags.extend([
        InspectorParts::TAG_SPEC,
        fret_inspector::color::ColorPickerParts::STUDIO_TAG,
    ]);
    let mut mount = blueprint
        .compile(&tags)
        .unwrap()
        .mount(&mut tree, &mut store, "Main", tracked_mount())
        .unwrap();
    let root = mount.named_node("panel").unwrap();
    let mut parts = InspectorParts::attach(&tree, &store, &mount, root).unwrap();
    let mut controller = InspectorController::default();
    controller.set_selection(DOCUMENT, [A, B]);
    controller.set_favorites(SchemaId("Entry".into()), ["title", "position"]);
    controller.refresh(&entries);
    parts
        .publish(&mut controller, &mut tree, &mut store, &mut mount)
        .unwrap();

    let projected_rows = store.public_value(rows_path).unwrap().clone();
    let projected_studio = store.public_value(studio_path).unwrap().clone();
    let projected_editors = store
        .public_value(editors_path)
        .unwrap()
        .as_list()
        .unwrap()
        .len();
    assert!(projected_editors > 0);

    // Studio groups must receive non-empty editor & axis bindings directly from the single pass.
    let groups = projected_studio
        .as_object()
        .unwrap()
        .get("groups")
        .unwrap()
        .as_list()
        .unwrap();
    assert_eq!(
        groups[0].as_object().unwrap()["label"],
        UiValue::from("Favorites")
    );
    let fav_fields = groups[0].as_object().unwrap()["fields"].as_list().unwrap();
    let pos_field = fav_fields
        .iter()
        .find(|f| f.as_object().unwrap()["label"] == UiValue::from("Position"))
        .unwrap()
        .as_object()
        .unwrap();
    assert!(!pos_field["editors"].as_list().unwrap().is_empty());
    assert_eq!(pos_field["axes"].as_list().unwrap().len(), 3);

    // 2) Re-publishing through standalone ModelInspectorParts::publish produces identical rows & studio-model.
    let mut standalone_controller = InspectorController::default();
    standalone_controller.set_favorites(SchemaId("Entry".into()), ["title", "position"]);
    parts
        .model
        .publish(
            &mut standalone_controller,
            &entries,
            &mut tree,
            &mut store,
            &mut mount,
        )
        .unwrap();
    assert_eq!(store.public_value(rows_path).unwrap(), &projected_rows);
    assert_eq!(store.public_value(studio_path).unwrap(), &projected_studio);
}
