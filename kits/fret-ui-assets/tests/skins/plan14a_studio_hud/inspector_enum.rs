use std::borrow::Cow;

use fret_base::WriteOutcome;
use fret_core::{
    ChangeReason, ChangeSource, EditMode, EditPhase, InputEvent, KeyCode, KeyStroke, NavDirection,
    PointerId, SeatId, TransactionId, TransactionSink, UiAction, UiValue, semantics::SemanticsRole,
};
use fret_data::{
    DataStore, FieldKind, UiReflect, UiSchema, blueprint::parse_blueprint_with_tags, fret_schema,
};
use fret_inspector::{
    DocumentEdit, DocumentId, EditReceipt, InspectorAction, InspectorController, InspectorModel,
    InspectorParts, InspectorTargets, ModelInspectorParts, ReflectedSink, TargetId, TargetRef,
    WriteRejection,
};
use fret_test::{Finder, FretTester};

use super::{A11y, click, key, labelled, mount_studio_inspector, point, pump, tags, triggers};
use crate::{
    cpu_preview, craft_harness::mount_tracked, package_fixtures::part, skins::common::node,
};

struct EnumTarget {
    value: UiValue,
    locked: bool,
    choices: Vec<fret_data::reflect::SmolStr>,
}

impl UiReflect for EnumTarget {
    fn schema(&self) -> Cow<'static, UiSchema> {
        Cow::Owned(fret_schema!("Material";
            "blend" => "Blend mode", FieldKind::Enum(self.choices.clone());
        ))
    }

    fn get_field(&self, path: &str) -> Option<UiValue> {
        (path == "blend").then(|| self.value.clone())
    }

    fn set_field(&mut self, path: &str, value: UiValue) -> bool {
        if path != "blend" {
            return false;
        }
        self.value = value;
        true
    }

    fn read_only_reason(&self, _: &str) -> Option<fret_data::reflect::SmolStr> {
        self.locked.then(|| "Locked by the material".into())
    }
}

struct EnumTargets([EnumTarget; 2]);

impl EnumTargets {
    fn blend_modes(choices: Vec<fret_data::reflect::SmolStr>) -> Self {
        Self(["Opaque", "Additive"].map(|value| EnumTarget {
            value: value.into(),
            locked: false,
            choices: choices.clone(),
        }))
    }
}

impl InspectorTargets for EnumTargets {
    fn resolve(&self, target: TargetRef) -> Option<&dyn UiReflect> {
        Some(self.0.get(usize::try_from(target.target.0).ok()?)?)
    }

    fn resolve_mut(&mut self, target: TargetRef) -> Option<&mut dyn UiReflect> {
        Some(self.0.get_mut(usize::try_from(target.target.0).ok()?)?)
    }
}

struct RejectBlendEdit;

impl TransactionSink<DocumentEdit> for RejectBlendEdit {
    type Receipt = EditReceipt;
    type Rejection = WriteRejection;

    fn apply(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
        assert_eq!(edit.path(), "blend");
        Err(WriteRejection::new(
            "host-veto".into(),
            "The material is in use".into(),
        ))
    }
}

fn assert_inspector_choice(ui: &FretTester, payload: &UiValue, label: &str) {
    let model = ui
        .store
        .get(ui.store.find_path("studio_model").unwrap())
        .unwrap();
    let fields = model.as_object().unwrap()["groups"].as_list().unwrap();
    let [group] = fields else {
        panic!("expected one inspector group")
    };
    let [field] = group.as_object().unwrap()["fields"].as_list().unwrap() else {
        panic!("expected one inspector field");
    };
    let field = field.as_object().unwrap();
    let choice = field["choices"]
        .as_list()
        .unwrap()
        .iter()
        .map(|choice| choice.as_object().unwrap())
        .find(|choice| choice["label"].as_str() == Some(label))
        .unwrap_or_else(|| panic!("missing inspector choice {label}"));
    let request = payload.as_object().unwrap();
    assert_eq!(request["field"], field["id"]);
    assert_eq!(request["channel"], UiValue::Null);
    assert_eq!(
        request["value"].as_list(),
        Some(&[UiValue::U64(3), choice["id"].clone()][..])
    );
}

#[test]
fn official_inspector_enum_paints_selection_separately_from_navigation_and_host_writeback() {
    let mut ui = mount_studio_inspector(vec![TargetId(0)]);
    let mut targets = EnumTargets::blend_modes(vec!["Opaque".into(), "Additive".into()]);
    let mut controller = InspectorController::default();
    let root = ui.mounted().unwrap().named_node("inspector").unwrap();
    let mut parts = ui
        .with_mount(|tree, store, _, mount| {
            let mut parts = ModelInspectorParts::attach(tree, store, mount, root).unwrap();
            parts
                .publish(&mut controller, &targets, tree, store, mount)
                .unwrap();
            parts
        })
        .unwrap();
    pump(&mut ui);
    let trigger = labelled(&ui, "Blend mode");
    assert!(ui.tree.set_focus_in(ui.root(), trigger));
    key(&mut ui, KeyCode::Enter);
    let panel = ui.tree.layers().paint_order().next().unwrap().root;
    let [opaque, additive] = ["Opaque", "Additive"].map(|label| labelled(&ui, label));
    let assert_selection = |ui: &FretTester, selected, active| {
        let access = A11y::new(ui);
        assert_eq!(ui.tree.focused(), Some(trigger));
        assert_eq!(
            access.node(trigger).data().active_descendant(),
            Some(access.node(active).locate().0)
        );
        for option in [opaque, additive] {
            assert_eq!(
                access.node(option).data().is_selected(),
                Some(option == selected)
            );
            assert_eq!(
                ui.tree.state_attr(option, "data-active"),
                (option == active).then_some("true")
            );
            let inset =
                ui.tree
                    .style(option)
                    .unwrap()
                    .decoration
                    .is_some_and(|paint| {
                        paint.shadows.iter().any(|mark| {
                            mark.inset() && mark.spread() == 2.0 && mark.color().a > 0.0
                        })
                    });
            assert_eq!(inset, option == selected);
        }
    };
    assert_selection(&ui, opaque, opaque);
    let opaque_active = ui.tree.style(opaque).unwrap().background;
    key(&mut ui, KeyCode::Arrow(NavDirection::Down));
    assert_selection(&ui, opaque, additive);
    assert_eq!(ui.tree.style(additive).unwrap().background, opaque_active);
    assert_ne!(ui.tree.style(opaque).unwrap().background, opaque_active);
    assert!(ui.take_output().actions().is_empty());
    cpu_preview::write(&ui, "studio-inspector-enum-selection-and-active");

    let request = |ui: &mut FretTester| {
        let stroke = KeyStroke::logical(KeyCode::Enter, Default::default());
        assert!(
            ui.dispatch_raw(InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false
            })
            .consumed
        );
        ui.dispatch_raw(InputEvent::KeyUp { stroke });
        let [request]: [_; 1] = ui
            .with_mount(|tree, store, _, mount| {
                store
                    .publish_frame(tree, [mount])
                    .unwrap()
                    .into_published_actions()
            })
            .unwrap()
            .try_into()
            .unwrap();
        let UiAction::Trigger {
            action,
            payload: Some(payload),
            seat: SeatId::PRIMARY,
            ..
        } = &request.action
        else {
            panic!("expected one inspector edit, got {:?}", request.action);
        };
        assert_eq!(ui.store.action_interner().resolve(*action), Some("edit"));
        assert_inspector_choice(ui, payload, "Additive");
        request
    };
    let vetoed = request(&mut ui);
    let result = ui
        .with_mount(|tree, store, _, mount| {
            parts.handle_action(
                &mut controller,
                tree,
                store,
                mount,
                &vetoed,
                &mut RejectBlendEdit,
            )
        })
        .unwrap();
    let InspectorAction::Rejected(issue) = result else {
        panic!("expected a veto, got {result:?}")
    };
    assert_eq!(issue.code().as_str(), "host-veto");
    assert!(ui.acknowledge_base_write(&vetoed.action, WriteOutcome::Rejected(issue)));
    ui.with_mount(|tree, store, _, mount| {
        parts.publish(&mut controller, &targets, tree, store, mount)
    })
    .unwrap()
    .unwrap();
    pump(&mut ui);
    assert_eq!(targets.0[0].value.as_str(), Some("Opaque"));
    assert_selection(&ui, opaque, additive);

    let retry = request(&mut ui);
    let result = ui
        .with_mount(|tree, store, _, mount| {
            parts.handle_action(
                &mut controller,
                tree,
                store,
                mount,
                &retry,
                &mut ReflectedSink::new(&mut targets),
            )
        })
        .unwrap();
    assert!(matches!(result, InspectorAction::Applied(_)), "{result:?}");
    assert_eq!(targets.0[0].value.as_str(), Some("Additive"));
    ui.with_mount(|tree, store, _, mount| {
        parts.publish(&mut controller, &targets, tree, store, mount)
    })
    .unwrap()
    .unwrap();
    let revision = ui.store.value_revision();
    assert!(ui.acknowledge_base_write(
        &retry.action,
        WriteOutcome::Accepted {
            canonical: "Additive".into(),
            revision
        }
    ));
    ui.pump_until_settled().unwrap();
    assert!(!ui.tree.layers().contains(panel));
    assert_eq!(ui.tree.focused(), Some(trigger));
    key(&mut ui, KeyCode::Enter);
    assert_selection(&ui, additive, additive);
    key(&mut ui, KeyCode::Arrow(NavDirection::Up));
    assert_selection(&ui, additive, opaque);
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn inspector_enum_projects_mixed_values_and_rejects_invalid_or_stale_keys() {
    let minimal_inspector = r##"

extern readonly model: InspectorModel
extern readonly projected: List<InspectorRow>
extern inspector_rows: List<InspectorFieldRow>

export component MinimalInspector() {
    state query: String = ""
    reflection_inspector &property_inspector(
        key: "property-inspector",
        model: model,
        rows: projected,
        editors: inspector_rows,
    ) {
        col {
            text_input &filter(value <=> query, a11y_label: "Filter", h: 30px) as part filter
            col as part sections {
                for row, index in inspector_rows key row.id {
                    if row.kind == "enum" {
                        col &property(key: "property") {
                            select &select(
                                key: "select",
                                value <=> inspector_rows[index].value,
                                inspector_row: row.id,
                            ) {
                                button &select_trigger(
                                    key: "select_trigger",
                                    w: 140px,
                                    h: 32px,
                                    a11y_label: row.label,
                                    disabled: row.read_only ?? false,
                                    aria_describedby: &reason,
                                ) @wire(headless::Select::Trigger) as part trigger {
                                    text(row.value ?? "Mixed", key: "select_placeholder")
                                }
                                col(w: 140px) @wire(headless::Select::Content) as part content {
                                    for option in (row.options ?? []) key option {
                                        frame(item_key: option, a11y_label: option, h: 26px) @wire(headless::Select::Option) as part option
                                    }
                                }
                            }
                            text &reason(row.read_only_reason ?? "", key: "reason")
                        }
                    }
                }
            }
        }
    }
}

"##;
    let source = format!(
        "{}{}{minimal_inspector}",
        include_str!("../../../../../crates/fret-inspector/tests/fixtures/inspector_rows.fret"),
        include_str!("../../../../../crates/fret-inspector/tests/fixtures/inspector_model.fret")
            .strip_prefix("@fret(1)")
            .unwrap()
    );
    let mut store = DataStore::new();
    let rows = store.path("inspector_rows");
    assert!(store.set(rows, UiValue::List([].into())));
    let projected = store.path("projected");
    assert!(store.set(projected, UiValue::List([].into())));
    let model = store.path("model");
    assert!(store.set(
        model,
        InspectorModel::new(DocumentId(1), vec![TargetId(0), TargetId(1)]).to_value()
    ));
    let mut ui = mount_tracked(
        parse_blueprint_with_tags(&source, &tags(InspectorParts::TAG_SPEC)).unwrap(),
        "MinimalInspector",
        (390.0, 480.0),
        &tags(InspectorParts::TAG_SPEC),
        store,
    );
    let mut controller = InspectorController::default();
    let mut targets = EnumTargets::blend_modes(vec!["Opaque".into(), "Additive".into()]);
    controller.set_selection(DocumentId(1), [TargetId(0), TargetId(1)]);
    controller.refresh(&targets);
    let inspector = node(&ui, "property-inspector");
    let mut parts = ui
        .with_mount(|tree, store, _, mount| InspectorParts::attach(tree, store, mount, inspector))
        .unwrap()
        .unwrap();
    ui.with_mount(|tree, store, _, mount| {
        assert!(store.register_transactional_row_source(mount, parts.rows));
        parts.publish(&mut controller, tree, store, mount)
    })
    .unwrap()
    .unwrap();
    pump(&mut ui);
    let select = node(&ui, "select");
    let trigger = node(&ui, "select_trigger");
    let write_path = ui
        .mounted()
        .unwrap()
        .write_binding(select, "value")
        .unwrap()
        .path();
    assert_eq!(ui.store.get(write_path), Some(&UiValue::Null));
    assert_eq!(
        ui.tree
            .text_content(node(&ui, "select_placeholder"))
            .map(|text| text.as_str()),
        Some("Mixed")
    );
    let row = ui.tree.visual_bounds(node(&ui, "property")).unwrap();
    let trigger_bounds = ui.tree.visual_bounds(trigger).unwrap();
    assert!(trigger_bounds.y >= row.y);
    assert!(trigger_bounds.y + trigger_bounds.height <= row.y + row.height);
    let mut a11y = A11y::new(&ui);
    assert!(!a11y.node(trigger).is_disabled());
    let write = |value: &str, ui: &FretTester| UiAction::SetPath {
        source: select,
        path: write_path,
        mode: EditMode::Absolute(value.into()),
        phase: EditPhase::Commit,
        source_kind: ChangeSource::Keyboard,
        reason: ChangeReason::StepKey,
        seat: SeatId::PRIMARY,
        surface: ui.tree.surface_origin(ui.root()),
        tx: TransactionId::allocate(),
        channel: None,
    };
    let invalid = write("Unknown", &ui);
    assert!(ui.tree.set_focus_in(ui.root(), trigger));
    key(&mut ui, KeyCode::Enter);
    let opaque = labelled(&ui, "Opaque");
    assert_eq!(
        ui.tree.semantic_node(trigger).unwrap().active_descendant,
        Some(opaque)
    );
    assert!(ui.tree.layers().paint_order().next().is_some());
    key(&mut ui, KeyCode::Enter);
    let actions = ui.take_output().into_actions();
    let valid = actions.iter().find(|action| matches!(action,
        UiAction::SetPath { path, mode: EditMode::Absolute(value), phase: EditPhase::Commit, .. }
            if *path == write_path && value.as_str() == Some("Opaque")
    )).unwrap_or_else(|| panic!("expected committed row write {write_path:?}, received {actions:?}"));
    for (action, accepted) in [(&invalid, false), (valid, true)] {
        let result = ui
            .with_mount(|tree, store, _, mount| {
                parts.handle_action(
                    &mut controller,
                    tree,
                    store,
                    mount,
                    action,
                    &mut ReflectedSink::new(&mut targets),
                )
            })
            .unwrap();
        assert_eq!(
            matches!(result, InspectorAction::Applied(_)),
            accepted,
            "{result:?}"
        );
        if !accepted {
            assert!(matches!(result, InspectorAction::Rejected(_)));
            ui.with_mount(|tree, store, _, mount| {
                parts.publish(&mut controller, tree, store, mount)
            })
            .unwrap()
            .unwrap();
            pump(&mut ui);
            let rows = ui.store.get(parts.rows).unwrap().as_list().unwrap();
            let row = rows
                .iter()
                .filter_map(UiValue::as_object)
                .find(|row| row.get("kind").and_then(UiValue::as_str) == Some("enum"))
                .unwrap();
            assert_eq!(row.get("value"), Some(&UiValue::Null));
            for field in ["error", "error_code"] {
                assert!(
                    row.get(field)
                        .and_then(UiValue::as_str)
                        .is_some_and(|value| !value.is_empty())
                );
            }
        }
    }
    assert_eq!(targets.0[1].value.as_str(), Some("Opaque"));
    let stale = write("Additive", &ui);
    controller.set_selection(DocumentId(1), [TargetId(1)]);
    controller.refresh(&targets);
    let result = ui
        .with_mount(|tree, store, _, mount| {
            parts.handle_action(
                &mut controller,
                tree,
                store,
                mount,
                &stale,
                &mut ReflectedSink::new(&mut targets),
            )
        })
        .unwrap();
    assert_eq!(result, InspectorAction::Handled);
    assert_eq!(targets.0[1].value.as_str(), Some("Opaque"));
    targets.0[1].locked = true;
    controller.refresh(&targets);
    ui.with_mount(|tree, store, _, mount| parts.publish(&mut controller, tree, store, mount))
        .unwrap()
        .unwrap();
    pump(&mut ui);
    let trigger = node(&ui, "select_trigger");
    a11y.update(&ui);
    assert!(a11y.node(trigger).is_disabled());
    let reason = ui
        .tree
        .semantic_node(trigger)
        .unwrap()
        .described_by
        .unwrap();
    assert_eq!(
        a11y.node(trigger).data().described_by(),
        &[a11y.node(reason).locate().0]
    );
    assert_eq!(
        ui.tree.semantic_node(reason).unwrap().label.as_deref(),
        Some("Locked by the material")
    );
    click(&mut ui, trigger);
    assert!(ui.tree.layers().paint_order().next().is_none());
}

#[test]
fn official_inspector_enum_popup_keeps_the_tail_option_visible_and_clickable() {
    let mut ui = mount_studio_inspector(vec![TargetId(0), TargetId(1)]);
    let mut choices = vec!["Opaque".into(), "Additive".into()];
    choices.extend((1..=24).map(|index| format!("Blend mode {index:02}").into()));
    let targets = EnumTargets::blend_modes(choices);
    let root = ui.mounted().unwrap().named_node("inspector").unwrap();
    let mut controller = InspectorController::default();
    ui.with_mount(|tree, store, _, mount| {
        ModelInspectorParts::attach(tree, store, mount, root)
            .unwrap()
            .publish(&mut controller, &targets, tree, store, mount)
            .unwrap();
    })
    .unwrap();
    pump(&mut ui);
    let field = part(&ui, "property");
    let mut texts = Vec::new();
    let mut pending = vec![field];
    while let Some(node) = pending.pop() {
        pending.extend_from_slice(ui.tree.children(node));
        if let Some(text) = ui.tree.text_content(node) {
            texts.push(text.as_str());
        }
    }
    assert!(texts.contains(&"Blend mode"));
    assert!(texts.contains(&"Mixed"));
    assert!(
        Finder::Role(SemanticsRole::TextInput)
            .within(Finder::Id(field))
            .find(&ui.snapshot())
            .is_empty()
    );

    let finder = Finder::Role(SemanticsRole::ComboBox).and(Finder::Label("Blend mode"));
    let [trigger] = finder.find(&ui.snapshot()).try_into().unwrap();
    ui.click(&finder, true).unwrap();
    pump(&mut ui);
    let panel = ui
        .tree
        .layers()
        .paint_order()
        .next()
        .unwrap_or_else(|| panic!("enum did not open for {:?}", ui.tree.semantic_node(trigger)))
        .root;
    let last_label = "Blend mode 24";
    let last = labelled(&ui, last_label);
    let [x, y] = point(&ui, last);
    let bounds = ui.tree.visual_bounds(panel).unwrap();
    assert!(bounds.height <= 220.0);
    assert!(!bounds.contains(x, y));
    let limit = ui.tree.scroll_limit(panel)[1];
    assert!(limit > 0.0);

    key(&mut ui, KeyCode::End);
    assert_eq!(
        ui.tree.semantic_node(trigger).unwrap().active_descendant,
        Some(last)
    );
    assert!(ui.tree.scroll_offset(panel)[1] > 0.0);
    let [x, y] = point(&ui, last);
    assert!(ui.tree.visual_bounds(panel).unwrap().contains(x, y));
    cpu_preview::write(&ui, "studio-property-inspector-enum-end");

    key(&mut ui, KeyCode::Home);
    let [x, y] = point(&ui, last);
    assert!(!ui.tree.visual_bounds(panel).unwrap().contains(x, y));
    assert!(
        ui.dispatch(InputEvent::Wheel {
            id: PointerId::Mouse,
            point: point(&ui, panel),
            delta: [0.0, limit + 1.0],
            modifiers: Default::default(),
        })
        .consumed
    );
    pump(&mut ui);
    assert_eq!(ui.tree.scroll_offset(panel)[1], limit);
    let [x, y] = point(&ui, last);
    assert!(ui.tree.visual_bounds(panel).unwrap().contains(x, y));
    let last_option = Finder::Role(SemanticsRole::Option).and(Finder::Label(last_label));
    ui.click(&last_option, true).unwrap();
    pump(&mut ui);
    let edits = triggers(&mut ui);
    let [(name, Some(payload), SeatId::PRIMARY)] = edits.as_slice() else {
        panic!("expected one inspector edit, got {edits:?}");
    };
    assert_eq!(name, "edit");
    assert_inspector_choice(&ui, payload, last_label);
}
