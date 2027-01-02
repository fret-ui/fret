use super::*;
use fret_base::{BaseRuntime, CONTROL_TAGS, PartId, WriteOutcome};
use fret_core::{
    NavDirection, PointerButton, PointerId, input::PointerPhase, layout::RootSizing,
    value::VectorChannel,
};
use fret_data::{UiBlueprint, frame::PublishedAction};
use fret_inspector::HistorySink;
use fret_inspector::{
    FieldDraft,
    color::{ColorPicker, ColorPickerController, ColorPickerEvent, ColorPickerParts},
};
use std::{fs, path::Path};

const MODEL_TYPES: &str = include_str!("../../fixtures/inspector_model.fret");

pub(super) const SKIN: &str = r#"
extern readonly selection: InspectorModel
extern readonly rows: List<InspectorRow>
action edit(InspectorEditRequest) = "edit"

export component Main() {
    reflection_inspector &panel(model: selection, rows: rows, edit_request: "edit") {
        col(w: 600dp) as part sections {
            for row in rows key row.id {
                text(row.label)
                for channel, idx in row.channels key channel.id {
                    text(f"{channel.label}: {match channel.value {
                        .Same(n) => f"{n:.1}",
                        .SameNull => "unset",
                        .Mixed => "mixed",
                        .Unavailable(reason) => reason,
                    }}")
                    if channel.driven {
                        text(f"{row.label}: driven")
                    }
                    if let reason = channel.read_only_reason {
                        text(reason)
                    }
                    if channel.editable {
                        button(value: "Edit", test_id: row.in_favorites ? f"Favorite {row.label}/{idx}" : f"{row.label}/{idx}") {
                            on click => emit edit({ channel: channel.id, number: 12.0 })
                        }
                    }
                }
            }
        }
    }
}
"#;

pub(super) fn model_source(body: &str) -> String {
    format!("{MODEL_TYPES}\n{body}")
}

pub(super) fn initialize_rows(store: &mut DataStore) -> fret_data::PathId {
    let rows = store.path("rows");
    assert!(store.set(rows, UiValue::List([].into())));
    rows
}

const STUDIO_APP_MANIFEST: &str = r#"
[package]
name = "inspector_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/studio" = { path = "../registries/fret-ui-studio" }
"#;

const STUDIO_APP: &str = r#"
extern readonly selection: InspectorModel
extern readonly rows: List<InspectorRow>
extern readonly studio_model: StudioModel

action edit(StudioEditRequest) = "edit"
action revert(String) = "revert"
action color_preview(StudioColorEdit) = "color_preview"
action color_edit(StudioColorEdit) = "color_edit"

export component Main() {
    reflection_inspector &panel(model: selection, rows: rows, studio_model: studio_model, edit_request: "edit", revert_request: "revert", color_preview_request: "color_preview", color_edit_request: "color_edit") {
        PropertyInspector(model: studio_model, w: 1000dp, h: 1000dp) @theme(apply: [studio_dark, compact]) {
            on edit(request) => emit edit(request)
            on revert_override(path) => emit revert(path)
            on color_preview(request) => emit color_preview(request)
            on color_edit(request) => emit color_edit(request)
        }
    }
}
"#;

fn studio_blueprint() -> UiBlueprint {
    studio_blueprint_with_source(
        r#"import { PropertyInspector, InspectorModel as StudioModel, InspectorEditRequest as StudioEditRequest, InspectorColorEdit as StudioColorEdit, studio_dark, compact } from "@fret_ui/studio""#,
        STUDIO_APP,
    )
}

pub(super) fn studio_blueprint_with_source(imports: &str, body: &str) -> UiBlueprint {
    fn collect_package(workspace: &Path, dir: &str, files: &mut Vec<(String, Vec<u8>)>) {
        let entries = fs::read_dir(workspace.join(dir)).unwrap();
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            let name = format!("{dir}/{}", entry.file_name().to_str().unwrap());
            if entry.file_type().unwrap().is_dir() {
                collect_package(workspace, &name, files);
            } else if path.file_name().is_some_and(|file| file == "fret.toml")
                || path.extension().is_some_and(|ext| {
                    matches!(ext.to_str(), Some("fret" | "svg" | "ftl" | "wav" | "ttf"))
                })
            {
                files.push((name, fs::read(path).unwrap()));
            }
        }
    }

    let types = MODEL_TYPES.strip_prefix("@fret(1)").unwrap();
    let source = format!("@fret(1)\n{imports}\n{types}\n{body}");
    let mut files = vec![
        (
            "app/fret.toml".into(),
            STUDIO_APP_MANIFEST.as_bytes().to_vec(),
        ),
        ("app/src/main.fret".into(), source.into_bytes()),
    ];
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for package in [
        "registries/fret-ui-studio",
        "registries/fret-ui-app",
        "registries/fret-ui-icons",
    ] {
        collect_package(&workspace, package, &mut files);
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    UiBlueprint::from_package_files_with_tags(
        "app",
        files,
        &[ModelInspectorParts::TAG_SPEC, ColorPickerParts::STUDIO_TAG],
    )
    .unwrap()
}

struct StudioInspector {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    parts: ModelInspectorParts,
    base: BaseRuntime,
    inspector: InspectorController,
    entries: Entries,
    history: EditHistory<DocumentEdit>,
    handle: NodeId,
    input: NodeId,
    start: [f32; 2],
}

impl StudioInspector {
    fn new() -> Self {
        Self::with_favorites(&[])
    }

    fn with_favorites(favorites: &[&str]) -> Self {
        let blueprint = studio_blueprint();
        let mut tags = CONTROL_TAGS.to_vec();
        tags.extend([ModelInspectorParts::TAG_SPEC, ColorPickerParts::STUDIO_TAG]);
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        initialize_rows(&mut store);
        let selection = store.path("selection");
        let model = InspectorModel::new(DOCUMENT, vec![A, B]);
        assert!(store.set(selection, model.to_value()));
        let studio = store.path("studio_model");
        let mut initial_model = model.to_value().as_object().unwrap().clone();
        initial_model.insert("groups".into(), UiValue::List([].into()));
        assert!(store.set(studio, UiValue::from(initial_model)));
        let mount = blueprint
            .compile(&tags)
            .unwrap()
            .mount(&mut tree, &mut store, "Main", tracked_mount())
            .unwrap();
        let panel = mount.named_node("panel").unwrap();
        let parts = ModelInspectorParts::attach(&tree, &store, &mount, panel).unwrap();
        let mut inspector = InspectorController::default();
        inspector.set_favorites(SchemaId("Entry".into()), favorites.iter().copied());
        let entries = Entries(BTreeMap::from([
            (target(A), Entry::new()),
            (target(B), Entry::new()),
        ]));
        let mut ui = Self {
            tree,
            store,
            mount,
            parts,
            base: BaseRuntime::default(),
            inspector,
            entries,
            history: EditHistory::default(),
            handle: NodeId::default(),
            input: NodeId::default(),
            start: [0.0; 2],
        };
        ui.set_positions([10.0, 30.0]);
        ui.refresh();
        ui.base
            .attach(&mut ui.tree, &mut ui.store, &ui.mount)
            .unwrap();
        ui.layout();
        ui.input = ui
            .mount
            .live_nodes()
            .filter(|&node| {
                ui.tree
                    .semantic_node(node)
                    .is_some_and(|sem| sem.label.as_deref() == Some("Position Y"))
            })
            .min_by(|&a, &b| {
                ui.tree
                    .bounds(a)
                    .unwrap()
                    .y
                    .total_cmp(&ui.tree.bounds(b).unwrap().y)
            })
            .unwrap();
        let owner = ui.base.part_owner(ui.input).unwrap();
        ui.handle = ui
            .base
            .state(owner.control())
            .unwrap()
            .part(PartId("handle"))
            .unwrap();
        let _ = ui.tree.scroll_into_view(ui.mount.root(), ui.handle);
        ui.layout();
        let rect = ui.tree.visual_bounds(ui.handle).unwrap();
        ui.start = [
            (rect.x + rect.width / 2.0).round(),
            rect.y + rect.height / 2.0,
        ];
        assert_eq!(
            ui.tree.hit_test(ui.mount.root(), ui.start),
            Some(ui.handle),
            "handle {rect:?}, root {:?}",
            ui.tree.visual_bounds(ui.mount.root())
        );
        ui
    }

    fn layout(&mut self) {
        self.tree.layout(
            LayoutPass::new(ViewportMetrics::new([1000.0, 1000.0]))
                .for_root(self.mount.root(), RootSizing::Surface),
        );
    }

    fn configure_weight(&mut self, kind: FieldKind, values: [UiValue; 2]) -> NodeId {
        for (id, value) in [A, B].into_iter().zip(values) {
            let entry = self.entries.0.get_mut(&target(id)).unwrap();
            entry.weight_kind = Some(kind.clone());
            entry.local = Some(value);
        }
        self.refresh();
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        self.layout();
        let input = self
            .mount
            .live_nodes()
            .find(|&node| {
                self.tree
                    .semantic_node(node)
                    .is_some_and(|sem| sem.label.as_deref() == Some("Weight"))
                    && self.mount.controller_part(node) == Some("input")
            })
            .unwrap();
        let _ = self.tree.scroll_into_view(self.mount.root(), input);
        self.layout();
        input
    }

    fn place_scrub(&mut self, input: NodeId) {
        let owner = self.base.part_owner(input).unwrap();
        self.handle = self
            .base
            .state(owner.control())
            .unwrap()
            .part(PartId("handle"))
            .unwrap();
        let bounds = self.tree.visual_bounds(self.handle).unwrap();
        self.start = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        assert_eq!(
            self.tree.hit_test(self.mount.root(), self.start),
            Some(self.handle)
        );
    }

    fn weight(&self) -> [UiValue; 2] {
        [A, B].map(|id| self.entries.0[&target(id)].local.clone().unwrap())
    }

    fn key(&mut self, key: KeyCode) -> Vec<PublishedAction> {
        self.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(key, Default::default()),
            repeat: false,
        })
    }

    fn set_positions(&mut self, values: [f32; 2]) {
        for (id, [x, y, z]) in [A, B]
            .into_iter()
            .zip([[1.0, values[0], 3.0], [4.0, values[1], 9.0]])
        {
            self.entries
                .0
                .get_mut(&target(id))
                .unwrap()
                .values
                .insert("position", UiValue::Vec3([x, y, z]));
        }
    }

    fn refresh(&mut self) {
        self.parts
            .publish(
                &mut self.inspector,
                &self.entries,
                &mut self.tree,
                &mut self.store,
                &mut self.mount,
            )
            .unwrap();
    }

    fn positions(&self) -> [UiValue; 2] {
        [A, B].map(|id| self.entries.0[&target(id)].values["position"].clone())
    }

    fn dispatch(&mut self, event: InputEvent) -> Vec<PublishedAction> {
        self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
        );
        self.store
            .publish_frame(&mut self.tree, [&mut self.mount])
            .unwrap()
            .into_published_actions()
    }

    fn drag(&mut self, phase: PointerPhase, dx: f32) -> Vec<PublishedAction> {
        self.dispatch(phase.at(PointerId::Mouse, [self.start[0] + dx, self.start[1]]))
    }

    fn deliver(&mut self, published: &PublishedAction) -> InspectorAction {
        self.parts.handle_action(
            &mut self.inspector,
            &self.tree,
            &self.store,
            &self.mount,
            published,
            &mut HistorySink::new(
                &mut self.history,
                &mut ReflectedSink::new(&mut self.entries),
            ),
        )
    }

    fn scrub(&mut self, dx: f32, total: f32) -> Vec<PublishedAction> {
        let actions = self.drag(PointerPhase::Move([dx, 0.0]), total);
        for action in &actions {
            assert_eq!(self.deliver(action), InspectorAction::Handled);
        }
        actions
    }
}

#[test]
fn studio_color_tracks_preview_cancel_and_commit_one_multi_target_undo() {
    let mut ui = StudioInspector::new();
    let before = [
        Color::from_linear(0.8, 0.2, 0.1, 0.4),
        Color::from_linear(0.2, 0.6, 0.3, 0.7),
    ];
    for (id, color) in [A, B].into_iter().zip(before) {
        ui.entries
            .0
            .get_mut(&target(id))
            .unwrap()
            .values
            .insert("tint", color.into());
    }
    ui.refresh();
    let published_colors = |ui: &StudioInspector| {
        [A, B].map(|id| ui.entries.0[&target(id)].values["tint"].as_color().unwrap())
    };
    let (control, trigger, content) = ui
        .mount
        .live_nodes()
        .find_map(|node| {
            if ui.mount.tag(node) != Some("popover") {
                return None;
            }
            let control = ui.base.control(node)?;
            let state = ui.base.state(control)?;
            let trigger = state.part(PartId("trigger"))?;
            (ui.tree.semantic_node(trigger)?.label.as_deref() == Some("Tint")).then_some((
                control,
                trigger,
                state.part(PartId("content"))?,
            ))
        })
        .unwrap();
    let root = ui
        .mount
        .live_nodes()
        .find(|&node| {
            ui.mount.tag(node) == Some(ColorPickerParts::STUDIO_TAG.tag)
                && std::iter::successors(ui.tree.parent(node), |&node| ui.tree.parent(node))
                    .any(|node| node == content)
        })
        .unwrap();
    let studio_model = ui
        .store
        .public_value(ui.store.find_path("studio_model").unwrap())
        .unwrap()
        .as_object()
        .unwrap();
    let tint_row = studio_model["groups"]
        .as_list()
        .unwrap()
        .iter()
        .flat_map(|group| group.as_object().unwrap()["fields"].as_list().unwrap())
        .map(|field| field.as_object().unwrap())
        .find(|field| field["path"].as_str() == Some("tint"))
        .unwrap();
    assert_eq!(
        ui.mount.authored_row_key(&ui.store, root),
        tint_row["id"].as_u64()
    );
    let center = |tree: &UiTree, node| {
        let rect = tree.visual_bounds(node).unwrap();
        [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
    };
    let _ = ui.tree.scroll_into_view(ui.mount.root(), trigger);
    ui.layout();
    let surface = ui.mount.root();
    let point = center(&ui.tree, trigger);
    assert!(ui.tree.overlay_anchor_bounds(surface, trigger).is_some());
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        ui.base.dispatch(
            &mut ui.tree,
            &mut ui.store,
            surface,
            phase.at(PointerId::Mouse, point),
            Default::default(),
        );
    }
    ui.base
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    ui.layout();
    assert_eq!(
        ui.base.state(control).unwrap().accepted_value(),
        &true.into()
    );
    assert_eq!(ui.tree.layer_surface(content), Some(surface));
    let mut picker = ColorPickerController::attach(
        &mut ui.tree,
        &mut ui.store,
        &ui.mount,
        root,
        ColorPicker::new(before[0]).unwrap(),
    )
    .unwrap();
    ui.base
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    ui.layout();
    let plane = ui
        .mount
        .live_nodes()
        .find(|&node| {
            ui.mount.part(node) == Some("plane")
                && std::iter::successors(ui.tree.parent(node), |&node| ui.tree.parent(node))
                    .any(|node| node == root)
        })
        .unwrap();
    let start = center(&ui.tree, plane);
    let end = [start[0] + 12.0, start[1] + 10.0];
    assert_eq!(ui.tree.hit_test(ui.mount.root(), start), Some(plane));
    let mut dispatch = |ui: &mut StudioInspector, event: InputEvent| {
        let surface = ui.mount.root();
        let mut response = ui.base.dispatch(
            &mut ui.tree,
            &mut ui.store,
            surface,
            event.clone(),
            Default::default(),
        );
        picker
            .handle_input(&mut ui.tree, &mut ui.store, surface, &event, &mut response)
            .unwrap();
        let edits: Vec<_> = picker
            .drain_events()
            .filter_map(|event| match event {
                ColorPickerEvent::Edit(edit) => Some(edit),
                _ => None,
            })
            .collect();
        assert!(
            !edits.is_empty(),
            "no picker edit for {event:?}, target {:?}",
            response.target
        );
        for edit in edits {
            assert!(picker.dispatch_authored_edit(
                &mut ui.tree,
                &ui.mount,
                edit,
                ChangeSource::Mouse,
                response.seat
            ));
        }
        let actions = ui
            .store
            .publish_frame(&mut ui.tree, [&mut ui.mount])
            .unwrap()
            .into_published_actions();
        assert!(
            actions.iter().all(|published| {
                let expected = if published.edit_phase() == Some(EditPhase::Commit) {
                    "color_edit"
                } else {
                    "color_preview"
                };
                matches!(&published.action, UiAction::Trigger { action, .. }
                if ui.store.action_interner().resolve(*action) == Some(expected))
            }),
            "{actions:?}"
        );
        actions
    };
    for terminal in [EditPhase::Cancel, EditPhase::Commit] {
        let preview = dispatch(
            &mut ui,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start),
        );
        assert_eq!(
            preview
                .iter()
                .map(PublishedAction::edit_phase)
                .collect::<Vec<_>>(),
            [Some(EditPhase::Begin), Some(EditPhase::Live)]
        );
        for action in &preview {
            assert_eq!(ui.deliver(action), InspectorAction::Handled);
        }
        let move_event = PointerPhase::Move([12.0, 10.0]).at(PointerId::Mouse, end);
        let preview = dispatch(&mut ui, move_event);
        for action in &preview {
            assert_eq!(ui.deliver(action), InspectorAction::Handled);
        }
        let view = ui.inspector.view();
        let tint = view
            .sections
            .iter()
            .flat_map(|section| section.fields())
            .find(|field| field.meta().path() == "tint")
            .unwrap();
        assert_eq!(tint.value(), &Consensus::Mixed);
        let Some(EditMode::Absolute(UiValue::Color(draft))) = tint.draft().map(FieldDraft::mode)
        else {
            panic!("expected a color preview draft")
        };
        let draft = *draft;
        assert_eq!(published_colors(&ui), before);
        assert_eq!(ui.history.undo_len(), 0);
        let event = if terminal == EditPhase::Cancel {
            InputEvent::PointerCancel {
                id: PointerId::Mouse,
            }
        } else {
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end)
        };
        let [action]: [_; 1] = dispatch(&mut ui, event).try_into().unwrap();
        assert_eq!(action.edit_phase(), Some(terminal));
        let outcome = ui.deliver(&action);
        if terminal == EditPhase::Cancel {
            assert_eq!(outcome, InspectorAction::Handled);
            assert_eq!(published_colors(&ui), before);
            assert_eq!(ui.history.undo_len(), 0);
        } else {
            assert!(
                matches!(outcome, InspectorAction::Applied(receipt) if receipt.applied().changes().len() == 2)
            );
            assert_eq!(published_colors(&ui), [draft; 2]);
        }
        assert!(
            ui.inspector
                .view()
                .sections
                .iter()
                .flat_map(|section| section.fields())
                .find(|field| field.meta().path() == "tint")
                .unwrap()
                .draft()
                .is_none()
        );
    }
    assert_eq!(ui.history.undo_len(), 1);
    assert!(
        ui.history
            .try_undo(|edits| ReflectedSink::new(&mut ui.entries)
                .apply(edits[0].reversed())
                .map(drop))
            .unwrap()
    );
    assert_eq!(published_colors(&ui), before);
}

#[test]
fn studio_favorite_scrub_uses_the_same_route_and_undo_as_the_canonical_field() {
    let mut ui = StudioInspector::with_favorites(&["position"]);
    let before = ui.positions();
    let assert_shared = |ui: &StudioInspector| {
        let view = ui.inspector.view();
        let canonical = view
            .sections
            .iter()
            .flat_map(|section| section.fields())
            .find(|field| field.meta().path() == "position")
            .unwrap();
        assert!(canonical.favorite());
        assert_eq!(&view.favorites()[0], canonical);
        canonical.channels()[1].clone()
    };
    let projected_drafts = |ui: &StudioInspector| {
        let rows = ui
            .store
            .public_value(ui.parts.rows())
            .unwrap()
            .as_list()
            .unwrap();
        rows.iter()
            .filter_map(|row| {
                let row = row.as_object()?;
                (row["path"].as_str() == Some("position")).then(|| {
                    assert_eq!(row["favorite"], true.into());
                    row["channels"].as_list().unwrap()[1].as_object().unwrap()["draft"].clone()
                })
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(assert_shared(&ui).value(), &Consensus::Mixed);
    for terminal in [EditPhase::Cancel, EditPhase::Commit] {
        assert!(
            ui.drag(PointerPhase::Down(PointerButton::Primary), 0.0)
                .is_empty()
        );
        let actions = ui.scrub(200.0, 200.0);
        assert_eq!(actions.len(), 2);
        for published in &actions {
            let UiAction::Trigger {
                payload: Some(payload),
                ..
            } = &published.action
            else {
                panic!("expected a favorite row request");
            };
            let studio = ui
                .store
                .public_value(ui.store.find_path("studio_model").unwrap())
                .unwrap()
                .as_object()
                .unwrap();
            let favorite = studio["groups"]
                .as_list()
                .unwrap()
                .iter()
                .find_map(|group| {
                    let group = group.as_object()?;
                    (group["label"].as_str() == Some("Favorites")).then_some(group)
                })
                .unwrap();
            let field = favorite["fields"].as_list().unwrap()[0]
                .as_object()
                .unwrap();
            let channel = field["channels"].as_list().unwrap()[1].as_object().unwrap();
            let payload = payload.as_object().unwrap();
            assert_eq!(payload["field"], field["id"]);
            assert_eq!(payload["channel"], channel["id"]);
        }
        ui.scrub(300.0, 500.0);
        assert_eq!(
            assert_shared(&ui).draft().unwrap().mode(),
            &EditMode::RelativeDelta(5.0)
        );
        assert_eq!(ui.positions(), before);
        assert_eq!(ui.history.undo_len(), 0);
        ui.refresh();
        let drafts = projected_drafts(&ui);
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0], drafts[1]);
        let draft = drafts[0].as_object().unwrap();
        assert_eq!(draft["mode"].as_str(), Some("relative_delta"));
        assert_eq!(draft["number"].as_f64(), Some(5.0));
        let actions = if terminal == EditPhase::Cancel {
            ui.dispatch(InputEvent::PointerCancel {
                id: PointerId::Mouse,
            })
        } else {
            ui.drag(PointerPhase::Up(PointerButton::Primary), 500.0)
        };
        let [action]: [_; 1] = actions.try_into().unwrap();
        assert_eq!(action.edit_phase(), Some(terminal));
        let result = ui.deliver(&action);
        if terminal == EditPhase::Cancel {
            assert_eq!(result, InspectorAction::Handled);
            assert_eq!(ui.positions(), before);
        } else {
            assert!(
                matches!(result, InspectorAction::Applied(receipt) if receipt.applied().changes().len() == 2)
            );
            assert_eq!(
                ui.positions(),
                [
                    UiValue::Vec3([1.0, 15.0, 3.0]),
                    UiValue::Vec3([4.0, 35.0, 9.0])
                ]
            );
        }
        assert!(assert_shared(&ui).draft().is_none());
        ui.refresh();
        assert_eq!(projected_drafts(&ui), [UiValue::Null, UiValue::Null]);
    }
    assert_eq!(ui.history.undo_len(), 1);
    ui.refresh();
    assert!(
        ui.history
            .try_undo(|edits| ReflectedSink::new(&mut ui.entries)
                .apply(edits[0].reversed())
                .map(drop))
            .unwrap()
    );
    assert_eq!(ui.positions(), before);
    ui.refresh();
    assert_eq!(assert_shared(&ui).value(), &Consensus::Mixed);
}

#[test]
fn studio_scrub_applies_a_cumulative_delta_once_to_every_target() {
    let mut ui = StudioInspector::new();
    let before = ui.positions();
    assert!(
        ui.drag(PointerPhase::Down(PointerButton::Primary), 0.0)
            .is_empty()
    );
    let mut actions = ui.scrub(200.0, 200.0);
    actions.extend(ui.scrub(300.0, 500.0));
    assert_eq!(ui.positions(), before);
    assert_eq!(ui.history.undo_len(), 0);
    let [commit]: [_; 1] = ui
        .drag(PointerPhase::Up(PointerButton::Primary), 500.0)
        .try_into()
        .unwrap();
    let proposal = ui
        .base
        .proposal_for_action(&ui.tree, &commit.action)
        .unwrap();
    let key = ui.base.edit_key_for_action(&commit.action).unwrap();
    assert_eq!(
        ui.base.state(key.control()).unwrap().edit_baseline(key),
        Some(&UiValue::Null)
    );
    assert_eq!(proposal.phase(), EditPhase::Commit);
    assert_eq!(proposal.mode(), &EditMode::RelativeDelta(5.0));
    actions.push(commit.clone());
    let phases: Vec<_> = actions
        .iter()
        .map(|action| {
            let edit = action.edit.as_ref().unwrap();
            assert_eq!(edit.tx(), proposal.tx());
            assert_eq!(edit.reason(), proposal.reason());
            (edit.phase(), edit.mode().clone())
        })
        .collect();
    assert_eq!(
        phases,
        [
            (EditPhase::Begin, EditMode::RelativeDelta(0.0)),
            (EditPhase::Live, EditMode::RelativeDelta(2.0)),
            (EditPhase::Live, EditMode::RelativeDelta(5.0)),
            (EditPhase::Commit, EditMode::RelativeDelta(5.0)),
        ]
    );
    let InspectorAction::Applied(receipt) = ui.deliver(&commit) else {
        panic!("expected a canonical edit receipt");
    };
    assert_eq!(receipt.applied().changes().len(), 2);
    let after = [
        UiValue::Vec3([1.0, 15.0, 3.0]),
        UiValue::Vec3([4.0, 35.0, 9.0]),
    ];
    assert_eq!(ui.positions(), after);
    assert_eq!(ui.history.undo_len(), 1);
    ui.refresh();
    let outcome = WriteOutcome::Accepted {
        canonical: UiValue::Null,
        revision: ui.base.state(key.control()).unwrap().revision(),
    };
    assert!(
        ui.base
            .acknowledge_write(&mut ui.tree, &mut ui.store, key, outcome.clone())
    );
    assert!(
        !ui.base
            .acknowledge_write(&mut ui.tree, &mut ui.store, key, outcome)
    );
    for action in &actions {
        assert_eq!(ui.deliver(action), InspectorAction::Handled);
    }
    assert_eq!(ui.positions(), after);
    assert_eq!(ui.history.undo_len(), 1);
    assert!(
        ui.history
            .try_undo(|edits| ReflectedSink::new(&mut ui.entries)
                .apply(edits[0].reversed())
                .map(drop))
            .unwrap()
    );
    assert_eq!(ui.positions(), before);
}

#[test]
fn studio_scrub_conflicts_on_a_target_changed_after_begin() {
    for refresh in [false, true] {
        let mut ui = StudioInspector::new();
        assert!(
            ui.drag(PointerPhase::Down(PointerButton::Primary), 0.0)
                .is_empty()
        );
        let first_move = ui.scrub(200.0, 200.0);
        assert_eq!(first_move.len(), 2);
        ui.set_positions([10.0, 40.0]);
        if refresh {
            ui.refresh();
        }
        let next_move = ui.scrub(300.0, 500.0);
        assert_eq!(next_move.len(), 1);
        let [commit]: [_; 1] = ui
            .drag(PointerPhase::Up(PointerButton::Primary), 500.0)
            .try_into()
            .unwrap();
        let InspectorAction::Rejected(issue) = ui.deliver(&commit) else {
            panic!("expected a Begin-baseline conflict");
        };
        assert_eq!(issue.code(), "edit.conflict");
        assert_eq!(
            ui.positions(),
            [
                UiValue::Vec3([1.0, 10.0, 3.0]),
                UiValue::Vec3([4.0, 40.0, 9.0])
            ]
        );
        assert_eq!(ui.history.undo_len(), 0);
    }
}

#[test]
fn studio_scrub_cancels_without_writing_and_typed_input_is_absolute() {
    let mut ui = StudioInspector::new();
    let before = ui.positions();
    ui.drag(PointerPhase::Down(PointerButton::Primary), 0.0);
    let first_move = ui.scrub(200.0, 200.0);
    assert!(
        ui.inspector
            .draft("position", Some(VectorChannel::Y))
            .is_some()
    );
    let [cancel]: [_; 1] = ui
        .dispatch(InputEvent::PointerCancel {
            id: PointerId::Mouse,
        })
        .try_into()
        .unwrap();
    let edit = cancel.edit.as_ref().unwrap();
    assert_eq!(edit.phase(), EditPhase::Cancel);
    assert_eq!(edit.tx(), first_move[0].edit.as_ref().unwrap().tx());
    assert_eq!(ui.deliver(&cancel), InspectorAction::Handled);
    assert!(
        ui.inspector
            .draft("position", Some(VectorChannel::Y))
            .is_none()
    );
    assert_eq!(ui.positions(), before);
    assert_eq!(ui.history.undo_len(), 0);
    assert!(ui.tree.set_focus_in(ui.mount.root(), ui.input));
    ui.tree.set_text_editing(ui.input, true);
    let text = UiValue::F64(12.0);
    let [begin, live]: [_; 2] = ui
        .dispatch(InputEvent::TextCommit("12".into()))
        .try_into()
        .unwrap();
    for (action, phase, mode) in [
        (&begin, EditPhase::Begin, EditMode::Absolute(UiValue::Null)),
        (&live, EditPhase::Live, EditMode::Absolute(text.clone())),
    ] {
        let edit = action.edit.as_ref().unwrap();
        assert_eq!((edit.phase(), edit.mode()), (phase, &mode));
        assert_eq!(ui.deliver(action), InspectorAction::Handled);
    }
    let [commit]: [_; 1] = ui
        .dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
            repeat: false,
        })
        .try_into()
        .unwrap();
    let edit = commit.edit.as_ref().unwrap();
    assert_eq!(edit.tx(), begin.edit.unwrap().tx());
    assert_eq!(edit.tx(), live.edit.unwrap().tx());
    assert_eq!(
        (edit.phase(), edit.mode()),
        (EditPhase::Commit, &EditMode::Absolute(text))
    );
    assert!(matches!(ui.deliver(&commit), InspectorAction::Applied(_)));
    assert_eq!(
        ui.positions(),
        [
            UiValue::Vec3([1.0, 12.0, 3.0]),
            UiValue::Vec3([4.0, 12.0, 9.0])
        ]
    );
    assert_eq!(ui.history.undo_len(), 1);
}

#[test]
fn native_descriptor_owns_model_rows_and_edit_requests() {
    let tag = ModelInspectorParts::TAG_SPEC;
    let descriptor = tag.authoring_descriptor().unwrap();
    assert_eq!(
        descriptor.effective_property("model").unwrap().kind(),
        "InspectorModel"
    );
    assert_eq!(
        descriptor.effective_property("rows").unwrap().kind(),
        "List<InspectorRow>"
    );
    assert_eq!(
        descriptor
            .effective_property("edit_request")
            .unwrap()
            .kind(),
        "String"
    );
    let mut catalog = fret_data::schema::DescriptorCatalog::default();
    catalog.register(descriptor).unwrap();
    parse_blueprint_with_tags(&model_source(SKIN), &[tag])
        .unwrap()
        .compile_with_descriptor_catalog(&catalog, &[("fret-inspector", tag)])
        .unwrap();
    for source in [
        SKIN.replace("number: 12.0", "number: \"wrong\""),
        SKIN.replace("number: 12.0", "channel: true"),
        SKIN.replace("selection: InspectorModel", "selection: Consensus<Number?>")
            .replace(
                "model: selection",
                "model: { document: selection, targets: [] }",
            ),
    ] {
        assert!(parse_blueprint_with_tags(&model_source(&source), &[tag]).is_err());
    }
    for source in [
        SKIN.replace("model: selection, ", ""),
        SKIN.replace("model: selection", "model: \"wrong\""),
        SKIN.replace("edit_request: \"edit\"", "edit_request: 1"),
    ] {
        let mut store = DataStore::new();
        let selection = store.path("selection");
        let model = InspectorModel::new(DOCUMENT, vec![A]);
        assert!(store.set(selection, model.to_value()));
        initialize_rows(&mut store);
        let blueprint = parse_blueprint_with_tags(&model_source(&source), &[tag]).unwrap();
        assert!(
            blueprint
                .compile(&[tag])
                .unwrap()
                .mount(&mut UiTree::new(), &mut store, "Main", tracked_mount())
                .is_err(),
            "{source}"
        );
    }
}

#[test]
fn native_channel_loops_and_requests_use_live_model_and_latest_accepted_value() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let selection = store.path("selection");
    initialize_rows(&mut store);
    let model = InspectorModel::new(DOCUMENT, vec![A, B]);
    assert!(store.set(selection, model.to_value()));
    let mut entries = Entries(BTreeMap::from([
        (target(A), Entry::new()),
        (target(B), Entry::new()),
    ]));
    entries
        .0
        .get_mut(&target(B))
        .unwrap()
        .values
        .insert("position", UiValue::Vec3([1.0, 8.0, 3.0]));
    entries
        .0
        .get_mut(&target(B))
        .unwrap()
        .values
        .remove("offset");
    entries.0.get_mut(&target(B)).unwrap().tint_locked = true;
    let mut mount =
        parse_blueprint_with_tags(&model_source(SKIN), &[ModelInspectorParts::TAG_SPEC])
            .unwrap()
            .compile(&[ModelInspectorParts::TAG_SPEC])
            .unwrap()
            .mount(&mut tree, &mut store, "Main", tracked_mount())
            .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let mut parts = ModelInspectorParts::attach(&tree, &store, &mount, panel).unwrap();
    let mut controller = InspectorController::default();
    controller.set_favorites(SchemaId("Entry".into()), ["tint", "rotation", "position"]);
    parts
        .publish(&mut controller, &entries, &mut tree, &mut store, &mut mount)
        .unwrap();
    controller.set_field_driven("rotation", true);
    parts
        .publish(&mut controller, &entries, &mut tree, &mut store, &mut mount)
        .unwrap();
    assert!(mount.state_path(None, "rows").is_none());

    let button = |id| node_with_test_id(&mount, &store, id).unwrap();
    let x = button("Position/0");
    let y = button("Favorite Position/1");
    let labels: Vec<_> = mount
        .live_nodes()
        .filter_map(|node| mount.active_prop(&store, node, "value"))
        .collect();
    assert!(labels.contains(&"X: 1.0".into()));
    assert!(labels.contains(&"Y: mixed".into()));
    assert!(labels.contains(&"X: unset".into()));
    assert!(labels.contains(&"Y: unset".into()));
    assert!(labels.contains(&"X: field.unavailable".into()));
    assert!(labels.contains(&"W: 4.0".into()));
    assert!(labels.contains(&"Rotation: driven".into()));
    assert!(labels.contains(&"R: 2.0".into()));
    assert!(labels.contains(&"Locked by permissions".into()));
    assert!(!mount.live_nodes().any(|node| {
        mount
            .active_prop(&store, node, "test_id")
            .is_some_and(|test_id| {
                matches!(
                    test_id.as_str(),
                    Some(
                        "Optional UV/0"
                            | "UV/0"
                            | "Rotation/0"
                            | "Tint/0"
                            | "Favorite Rotation/0"
                            | "Favorite Tint/0"
                    )
                )
            })
    }));
    assert!(!store.set(parts.rows(), UiValue::Null));
    assert!(mount.host_action("edit").is_some());
    for node in [x, y] {
        assert!(
            mount
                .request_route(&tree, &store, node, &EventKind::Click)
                .is_some()
        );
        assert!(tree.trigger(node, &EventKind::Click, ChangeSource::Keyboard));
    }
    assert_eq!(tree.queued_authored_input().0.len(), 2);
    assert!(
        tree.queued_authored_input()
            .0
            .iter()
            .all(|(_, event)| event.input_is_current(&tree))
    );
    let requests = store
        .publish_frame(&mut tree, [&mut mount])
        .unwrap()
        .into_published_actions();
    assert_eq!(requests.len(), 2, "{requests:?}");
    for request in &requests {
        let result = parts.handle_action(
            &mut controller,
            &tree,
            &store,
            &mount,
            request,
            &mut ReflectedSink::new(&mut entries),
        );
        assert!(matches!(result, InspectorAction::Applied(_)), "{result:?}");
    }
    for target in [target(A), target(B)] {
        assert_eq!(
            entries.0[&target].values["position"],
            UiValue::Vec3([12.0, 12.0, 3.0])
        );
    }

    let model = InspectorModel::new(DOCUMENT, vec![B]);
    assert!(store.set(selection, model.to_value()));
    assert_eq!(
        parts.handle_action(
            &mut controller,
            &tree,
            &store,
            &mount,
            &requests[0],
            &mut ReflectedSink::new(&mut entries),
        ),
        InspectorAction::Handled,
    );
    mount.flush(&mut tree, &mut store).unwrap();
    parts
        .publish(&mut controller, &entries, &mut tree, &mut store, &mut mount)
        .unwrap();
    let result = parts.handle_action(
        &mut controller,
        &tree,
        &store,
        &mount,
        &requests[0],
        &mut ReflectedSink::new(&mut entries),
    );
    assert!(!matches!(result, InspectorAction::Applied(_)));
}

#[test]
fn typed_property_inspector_color_and_revert_override_apply_to_every_target() {
    let skin = r#"
        extern readonly selection: InspectorModel
        extern readonly rows: List<InspectorRow>
        action edit(InspectorEditRequest) = "edit"
        export component PropertyInspector() {
            reflection_inspector &panel(model: selection, rows: rows, edit_request: "edit") {
                col as part sections {
                    for row in rows key row.id {
                        if row.path == "tint" && row.scalar.kind == "color" && row.scalar.editable {
                            button(value: "Set tint", test_id: "set_tint") {
                                on click => emit edit({ channel: row.scalar.id, color: #ff0000 })
                            }
                        }
                        if row.path == "weight" {
                            text(row.override_state, test_id: "override_state")
                            if row.override_state == "overridden" {
                                button(value: "Revert weight", test_id: "revert_weight") {
                                    on click => emit edit({ op: "revert_override", path: row.path })
                                }
                            }
                        }
                    }
                }
            }
        }
    "#;
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let selection = store.path("selection");
    initialize_rows(&mut store);
    assert!(store.set(
        selection,
        InspectorModel::new(DOCUMENT, vec![A, B]).to_value(),
    ));
    let mut entries = Entries(BTreeMap::from([
        (target(A), Entry::new()),
        (target(B), Entry::new()),
    ]));
    let mut mount =
        parse_blueprint_with_tags(&model_source(skin), &[ModelInspectorParts::TAG_SPEC])
            .unwrap()
            .compile(&[ModelInspectorParts::TAG_SPEC])
            .unwrap()
            .mount(&mut tree, &mut store, "PropertyInspector", tracked_mount())
            .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let mut parts = ModelInspectorParts::attach(&tree, &store, &mount, panel).unwrap();
    let mut controller = InspectorController::default();
    parts
        .publish(&mut controller, &entries, &mut tree, &mut store, &mut mount)
        .unwrap();
    let state = node_with_test_id(&mount, &store, "override_state").unwrap();
    assert_eq!(
        mount.active_prop(&store, state, "value"),
        Some("overridden".into())
    );
    for key in ["set_tint", "revert_weight"] {
        let button = node_with_test_id(&mount, &store, key).unwrap();
        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Keyboard));
        let [request]: [_; 1] = store
            .publish_frame(&mut tree, [&mut mount])
            .unwrap()
            .into_published_actions()
            .try_into()
            .unwrap();
        let result = parts.handle_action(
            &mut controller,
            &tree,
            &store,
            &mount,
            &request,
            &mut ReflectedSink::new(&mut entries),
        );
        let InspectorAction::Applied(receipt) = result else {
            panic!("expected {key} to apply, got {result:?}");
        };
        assert_eq!(receipt.applied().changes().len(), 2);
    }
    for entry in entries.0.values() {
        assert_eq!(
            entry.values["tint"],
            Color::from_linear(1.0, 0.0, 0.0, 1.0).into()
        );
        assert_eq!(entry.local, None);
        assert_eq!(entry.get_field("weight"), Some(17.0.into()));
    }
    parts
        .publish(&mut controller, &entries, &mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(
        mount.active_prop(&store, state, "value"),
        Some("inherited".into())
    );
    assert!(node_with_test_id(&mount, &store, "revert_weight").is_none());
}

#[test]
fn inspector_attachment_publishes_flat_rows_for_an_authored_skin() {
    let source = compile_skin(
        r#"@fret(1)
        extern readonly ledger_model: InspectorModel
        extern readonly ledger_fields: List<InspectorRow>
        extern ledger_rows: List<InspectorFieldRow>
        export component Main() {
            state query: String = ""
            reflection_inspector &panel(model: ledger_model, rows: ledger_fields, editors: ledger_rows) {
                col {
                    text_input &filter(value <=> query using .change) as part filter
                    col as part sections
                }
            }
        }"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let selection = store.path("ledger_model");
    assert!(store.set(selection, InspectorModel::new(DOCUMENT, vec![A]).to_value()));
    let fields = store.path("ledger_fields");
    assert!(store.set(fields, UiValue::List([].into())));
    let rows = store.path("ledger_rows");
    assert!(store.set(rows, UiValue::List([].into())));
    let mut mount = source
        .mount(&mut tree, &mut store, "Main", tracked_mount())
        .unwrap();
    let panel = mount
        .live_nodes()
        .find(|&node| mount.tag(node) == Some("reflection_inspector"))
        .unwrap();
    let mut parts = InspectorParts::attach(&tree, &store, &mount, panel).unwrap();
    let mut controller = InspectorController::default();
    controller.set_selection(DOCUMENT, [A]);
    let mut entries = Entries(BTreeMap::from([(target(A), Entry::new())]));
    controller.refresh(&entries);
    parts
        .publish(&mut controller, &mut tree, &mut store, &mut mount)
        .unwrap();
    let rows = store.get(parts.rows).and_then(UiValue::as_list).unwrap();
    assert!(rows.iter().any(|row| {
        let row = row.as_object().unwrap();
        row["role"].as_str() == Some("channel") && row["path"].as_str() == Some("position")
    }));
    assert!(rows.iter().any(|row| {
        let row = row.as_object().unwrap();
        row.get("path").and_then(UiValue::as_str) == Some("tint")
            && row.get("color_value") == Some(&Color::from_linear(2.0, 0.5, 0.25, 0.4).into())
    }));

    let previous = rows.to_vec();
    assert!(
        entries
            .resolve_mut(target(A))
            .unwrap()
            .set_field("title", "Updated".into())
    );
    controller.refresh(&entries);
    parts
        .publish(&mut controller, &mut tree, &mut store, &mut mount)
        .unwrap();
    let rows = store.get(parts.rows).and_then(UiValue::as_list).unwrap();
    assert_eq!(previous.len(), rows.len());
    let mut changed = 0;
    for (old, new) in previous.iter().zip(rows) {
        let (UiValue::Object(old), UiValue::Object(new)) = (old, new) else {
            panic!("expected inspector row objects");
        };
        assert_eq!(old["id"], new["id"]);
        if old == new {
            assert!(
                std::sync::Arc::ptr_eq(old, new),
                "{}",
                new["id"].as_str().unwrap()
            );
        } else {
            assert_eq!(new["path"].as_str(), Some("title"));
            assert_eq!(new["editor"].as_str(), Some("Updated"));
            changed += 1;
        }
    }
    assert_eq!(changed, 1);
}

fn projected_field<'a>(
    ui: &'a StudioInspector,
    path: &str,
) -> &'a BTreeMap<fret_data::reflect::SmolStr, UiValue> {
    let studio = ui
        .store
        .public_value(ui.store.find_path("studio_model").unwrap())
        .unwrap()
        .as_object()
        .unwrap();
    studio["groups"]
        .as_list()
        .unwrap()
        .iter()
        .flat_map(|g| g.as_object().unwrap()["fields"].as_list().unwrap())
        .map(|v| v.as_object().unwrap())
        .find(|field| {
            field["address"]
                .as_str()
                .unwrap()
                .ends_with(&format!("field/{path}"))
        })
        .unwrap()
}

#[test]
fn studio_mixed_vector_bounds_intersect_each_axis_independently() {
    let mut ui = StudioInspector::new();
    ui.inspector.set_soft_bounds("position", [0., 10.]);
    for (id, value) in [(A, [2., 4., 1.]), (B, [9., 5., 1.])] {
        ui.entries
            .0
            .get_mut(&target(id))
            .unwrap()
            .values
            .insert("position", UiValue::Vec3(value));
    }
    ui.refresh();
    let axes = projected_field(&ui, "position")["channels"]
        .as_list()
        .unwrap();
    for (index, label, lo, hi) in [(0, "X", -2., 1.), (1, "Y", -4., 5.)] {
        let axis = axes[index].as_object().unwrap();
        assert_eq!(axis["label"].as_str(), Some(label));
        assert_eq!(axis["mixed"], UiValue::Bool(true));
        assert_eq!(axis["mixed_min"], UiValue::F64(lo));
        assert_eq!(axis["mixed_max"], UiValue::F64(hi));
    }
}

#[test]
fn studio_consensus_tracks_each_axis_including_partial_and_all_mixed_vectors() {
    let mut ui = StudioInspector::new();
    for (path, value, expected) in [
        ("offset", UiValue::Vec2([4., 9.]), vec![false, true]),
        (
            "position",
            UiValue::Vec3([1., 20., 3.]),
            vec![false, true, false],
        ),
        ("rotation", UiValue::Vec4([2., 3., 4., 5.]), vec![true; 4]),
    ] {
        ui.entries
            .0
            .get_mut(&target(B))
            .unwrap()
            .values
            .insert(path, value);
        ui.refresh();
        let field = projected_field(&ui, path);
        assert_eq!(
            field["status"].as_object().unwrap()["mixed"],
            UiValue::Bool(true)
        );
        let channels = field["channels"].as_list().unwrap();
        assert_eq!(channels.len(), expected.len());
        for (c, mixed) in channels.iter().zip(expected) {
            let c = c.as_object().unwrap();
            assert_eq!(c["mixed"], UiValue::Bool(mixed));
            assert_eq!(c["consensus"] == UiValue::U64(2), mixed);
            assert_eq!(c["value"] == UiValue::Null, mixed);
            assert_eq!(c["read_only"], UiValue::Bool(false));
        }
    }
}

fn scrub_request(
    original: &PublishedAction,
    field: &BTreeMap<fret_data::reflect::SmolStr, UiValue>,
    axis: Option<usize>,
    delta: f64,
) -> PublishedAction {
    let mut request = original.clone();
    let UiAction::Trigger {
        payload: Some(UiValue::Object(data)),
        ..
    } = &mut request.action
    else {
        panic!("expected edit request")
    };
    let data = std::sync::Arc::make_mut(data);
    data.insert("field".into(), field["id"].clone());
    data.insert(
        "channel".into(),
        axis.map_or(UiValue::Null, |i| {
            field["channels"].as_list().unwrap()[i].as_object().unwrap()["id"].clone()
        }),
    );
    data.insert(
        "value".into(),
        UiValue::List([UiValue::U64(0), UiValue::F64(delta)].into()),
    );
    request.edit = Some(
        request
            .edit
            .take()
            .unwrap()
            .with_mode(EditMode::RelativeDelta(delta)),
    );
    request
}

#[test]
fn fractional_integer_drag_settles_and_allows_an_immediate_second_transaction() {
    let mut ui = StudioInspector::new();
    for expected in [12, 14] {
        ui.drag(PointerPhase::Down(PointerButton::Primary), 0.);
        let moves = ui.drag(PointerPhase::Move([200., 0.]), 200.);
        let end = ui.drag(PointerPhase::Up(PointerButton::Primary), 200.);
        let field = projected_field(&ui, "items[0]");
        assert_eq!(
            field["numeric"].as_object().unwrap()["precision"],
            UiValue::I64(0)
        );
        let begin = scrub_request(&moves[0], field, None, 0.);
        let commit = scrub_request(&end[0], field, None, 1.5);
        assert_eq!(ui.deliver(&begin), InspectorAction::Handled);
        assert!(ui.inspector.draft("items[0]", None).is_some());
        assert!(matches!(ui.deliver(&commit), InspectorAction::Applied(_)));
        assert!(ui.inspector.draft("items[0]", None).is_none());
        for id in [A, B] {
            assert_eq!(
                ui.entries.0[&target(id)].get_field("items[0]"),
                Some(UiValue::I64(expected))
            );
        }
        let key = ui.base.edit_key_for_action(&end[0].action).unwrap();
        let revision = ui.base.state(key.control()).unwrap().revision();
        assert!(ui.base.acknowledge_write(
            &mut ui.tree,
            &mut ui.store,
            key,
            WriteOutcome::Accepted {
                canonical: UiValue::Null,
                revision
            }
        ));
    }
}

fn sibling_axis_gesture(ui: &mut StudioInspector, y_delta: f64) -> PublishedAction {
    let before = ui.positions();
    let undo_len = ui.history.undo_len();
    ui.drag(PointerPhase::Down(PointerButton::Primary), 0.);
    let moves = ui.drag(PointerPhase::Move([200., 0.]), 200.);
    let end = ui.drag(PointerPhase::Up(PointerButton::Primary), 200.);
    let field = projected_field(ui, "position");
    let [x, y] = [0, 1].map(|i| scrub_request(&moves[0], field, Some(i), 0.));
    let commit_x = scrub_request(&end[0], field, Some(0), 2.);
    let commit_y = scrub_request(&end[0], field, Some(1), y_delta);
    for request in [x, y, commit_x] {
        assert_eq!(ui.deliver(&request), InspectorAction::Handled);
    }
    assert_eq!(ui.history.undo_len(), undo_len);
    assert_eq!(ui.positions(), before);
    commit_y
}

#[test]
fn sibling_axis_terminals_commit_one_vector_and_undo_both_axes() {
    let mut ui = StudioInspector::new();
    let before = ui.positions();
    let commit = sibling_axis_gesture(&mut ui, 3.);
    assert!(matches!(ui.deliver(&commit), InspectorAction::Applied(_)));
    for axis in [VectorChannel::X, VectorChannel::Y] {
        assert!(ui.inspector.draft("position", Some(axis)).is_none());
    }
    assert_eq!(
        ui.positions(),
        [UiValue::Vec3([3., 13., 3.]), UiValue::Vec3([6., 33., 9.])]
    );
    assert_eq!(ui.history.undo_len(), 1);
    assert!(
        ui.history
            .try_undo(|edits| ReflectedSink::new(&mut ui.entries)
                .apply(edits[0].reversed())
                .map(drop))
            .unwrap()
    );
    assert_eq!(ui.positions(), before);
}

#[test]
fn vector_validation_and_sink_rejection_preserve_axis_drafts_until_corrected() {
    for sink_rejects in [false, true] {
        let mut ui = StudioInspector::new();
        let before = ui.positions();
        // Reject the second target to also exercise rollback of the first write.
        ui.entries.0.get_mut(&target(B)).unwrap().rejects_position = sink_rejects;
        let y_delta = if sink_rejects { 7. } else { f64::MAX };
        let commit = sibling_axis_gesture(&mut ui, y_delta);
        let InspectorAction::Rejected(issue) = ui.deliver(&commit) else {
            panic!("expected vector rejection");
        };
        assert_eq!(
            issue.code().as_str(),
            if sink_rejects {
                "position.rejected"
            } else {
                "field.invalid_value"
            }
        );
        assert_eq!(ui.history.undo_len(), 0);
        assert_eq!(ui.positions(), before);
        assert_eq!(ui.deliver(&commit), InspectorAction::Handled);
        ui.refresh();
        for (axis, delta) in [(VectorChannel::X, 2.), (VectorChannel::Y, y_delta)] {
            let draft = ui.inspector.draft("position", Some(axis)).unwrap();
            assert_eq!(draft.mode(), &EditMode::RelativeDelta(delta));
            assert_eq!(draft.issue(), Some(&issue));
        }
        let key = ui.base.edit_key_for_action(&commit.action).unwrap();
        assert!(ui.base.acknowledge_write(
            &mut ui.tree,
            &mut ui.store,
            key,
            WriteOutcome::Rejected(issue)
        ));
        ui.entries.0.get_mut(&target(B)).unwrap().rejects_position = false;
        let corrected = sibling_axis_gesture(&mut ui, 3.);
        assert!(matches!(
            ui.deliver(&corrected),
            InspectorAction::Applied(_)
        ));
        assert_eq!(
            ui.positions(),
            [UiValue::Vec3([3., 13., 3.]), UiValue::Vec3([6., 33., 9.])]
        );
        assert_eq!(ui.history.undo_len(), 1);
        for axis in [VectorChannel::X, VectorChannel::Y] {
            assert!(ui.inspector.draft("position", Some(axis)).is_none());
        }
    }
}

#[test]
fn studio_mixed_drag_wheel_and_step_share_signed_bounds() {
    let float = |min, max| FieldKind::Float {
        min: Some(min),
        max: Some(max),
        drag_speed: 0.5,
    };
    let unsigned = FieldKind::UInt {
        min: Some(10),
        max: Some(u64::MAX),
    };
    for (kind, initial, bounds, expected) in [
        (
            float(0., 100.),
            [20.0.into(), 80.0.into()],
            [-20., 20.],
            [[15.0.into(), 75.0.into()], [25.0.into(), 85.0.into()]],
        ),
        (
            float(10., 100.),
            [20.0.into(), 80.0.into()],
            [-10., 20.],
            [[15.0.into(), 75.0.into()], [25.0.into(), 85.0.into()]],
        ),
        (
            float(-50., 50.),
            [(-40.0).into(), 40.0.into()],
            [-10., 10.],
            [[(-45.0).into(), 35.0.into()], [(-35.0).into(), 45.0.into()]],
        ),
        (
            unsigned,
            [13_u64.into(), (u64::MAX - 2).into()],
            [-3., 2.],
            [
                [10_u64.into(), (u64::MAX - 5).into()],
                [15_u64.into(), u64::MAX.into()],
            ],
        ),
    ] {
        let mut ui = StudioInspector::new();
        for (sign, expected) in [-1.0_f64, 1.0].into_iter().zip(expected) {
            for input in ["drag", "wheel", "keyboard"] {
                let editor = ui.configure_weight(kind.clone(), initial.clone());
                let numeric = projected_field(&ui, "weight")["numeric"]
                    .as_object()
                    .unwrap();
                assert_eq!(
                    [
                        numeric["mixed_min"].as_f64().unwrap(),
                        numeric["mixed_max"].as_f64().unwrap()
                    ],
                    bounds
                );
                assert!(ui.tree.set_focus_in(ui.mount.root(), editor));
                let events = match input {
                    "drag" => {
                        ui.place_scrub(editor);
                        // Ten pixels request five units for floats and reach both unsigned bounds.
                        let dx = sign as f32 * 10.;
                        assert!(
                            ui.drag(PointerPhase::Down(PointerButton::Primary), 0.)
                                .is_empty()
                        );
                        let mut actions = ui.drag(PointerPhase::Move([dx, 0.0]), dx);
                        actions.extend(ui.drag(PointerPhase::Up(PointerButton::Primary), dx));
                        actions
                    }
                    "wheel" => {
                        let bounds = ui.tree.visual_bounds(editor).unwrap();
                        ui.dispatch(InputEvent::Wheel {
                            id: PointerId::Mouse,
                            point: [
                                bounds.x + bounds.width * 0.5,
                                bounds.y + bounds.height * 0.5,
                            ],
                            delta: [0.0, -sign as f32],
                            modifiers: Default::default(),
                        })
                    }
                    _ => ui.key(KeyCode::Arrow(if sign < 0. {
                        NavDirection::Down
                    } else {
                        NavDirection::Up
                    })),
                };
                let (commit, previews) = events
                    .split_last()
                    .unwrap_or_else(|| panic!("{kind:?} produced no {input} action"));
                for event in previews {
                    assert_eq!(ui.deliver(event), InspectorAction::Handled);
                }
                assert_eq!(ui.weight(), initial);
                let edit = commit.edit.as_ref().unwrap();
                assert_eq!(edit.phase(), EditPhase::Commit);
                assert_eq!(
                    edit.mode(),
                    &EditMode::RelativeDelta((sign * 5.0).clamp(bounds[0], bounds[1])),
                    "{kind:?} {input}"
                );
                assert!(
                    matches!(ui.deliver(commit), InspectorAction::Applied(_)),
                    "{kind:?} {input}"
                );
                assert_eq!(ui.weight(), expected, "{kind:?} {input}");
                let key = ui.base.edit_key_for_action(&commit.action).unwrap();
                let revision = ui.base.state(key.control()).unwrap().revision();
                assert!(ui.base.acknowledge_write(
                    &mut ui.tree,
                    &mut ui.store,
                    key,
                    WriteOutcome::Accepted {
                        canonical: UiValue::Null,
                        revision
                    }
                ));
            }
        }
        assert_eq!(ui.history.undo_len(), 6);
    }
}

#[test]
fn studio_unsigned_text_edits_preserve_the_entire_u64_range() {
    let mut ui = StudioInspector::new();
    let kind = FieldKind::UInt {
        min: None,
        max: None,
    };
    let values = [0_u64, i64::MAX as u64 + 2, u64::MAX];
    for (from, to) in values.into_iter().zip(values.into_iter().cycle().skip(1)) {
        let input = ui.configure_weight(kind.clone(), [from.into(), from.into()]);
        let field = projected_field(&ui, "weight");
        assert_eq!(field["kind"], UiValue::U64(3)); // InspectorFieldKind.UInt
        assert_eq!(
            field["numeric"].as_object().unwrap()["kind"],
            UiValue::U64(2)
        );
        assert_eq!(field["uint_value"], UiValue::U64(from));
        assert!(ui.tree.set_focus_in(ui.mount.root(), input));
        ui.tree.set_text_editing(input, true);
        let previous = from.to_string();
        assert_eq!(ui.tree.text_edit(input).unwrap().draft(), previous);
        let _ = ui.tree.set_text_selection_utf16(input, [0, previous.len()]);
        let mut actions = ui.dispatch(InputEvent::TextCommit(to.to_string().into()));
        actions.extend(ui.key(KeyCode::Enter));
        let mut applied = 0;
        for action in &actions {
            match ui.deliver(action) {
                InspectorAction::Applied(_) => {
                    applied += 1;
                    if let Some(key) = ui.base.edit_key_for_action(&action.action) {
                        let revision = ui.base.state(key.control()).unwrap().revision();
                        assert!(ui.base.acknowledge_write(
                            &mut ui.tree,
                            &mut ui.store,
                            key,
                            WriteOutcome::Accepted {
                                canonical: to.to_string().into(),
                                revision
                            }
                        ));
                    }
                }
                InspectorAction::Handled => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(applied, 1);
        assert_eq!(ui.weight(), [to.into(), to.into()]);
    }
}

#[test]
fn studio_projection_exposes_animated_unkeyed_and_can_copy() {
    let mut ui = StudioInspector::new();
    for (keyframes, animated, can_keyframe, keyframed, animated_unkeyed) in [
        (None, false, false, false, false),
        (Some(None), false, true, false, false),
        (Some(None), true, true, false, true),
        (Some(Some(1.0.into())), true, true, true, false),
    ] {
        for entry in ui.entries.0.values_mut() {
            entry.keyframes = keyframes
                .clone()
                .map(|value| value.into_iter().map(|v| (0, v)).collect());
            entry.animated = animated;
        }
        ui.refresh();
        let status = projected_field(&ui, "weight")["status"]
            .as_object()
            .unwrap();
        assert_eq!(status["can_keyframe"], can_keyframe.into());
        assert_eq!(status["keyframed"], keyframed.into());
        assert_eq!(status["animated_unkeyed"], animated_unkeyed.into());
        assert_eq!(status["can_copy"], false.into());
    }

    // Mixed keyframe state across targets does not report animated_unkeyed or keyframed.
    ui.entries.0.get_mut(&target(A)).unwrap().keyframes = Some(BTreeMap::new());
    ui.entries.0.get_mut(&target(A)).unwrap().animated = true;
    ui.entries.0.get_mut(&target(B)).unwrap().keyframes =
        Some(BTreeMap::from([(0, 1.0_f64.into())]));
    ui.entries.0.get_mut(&target(B)).unwrap().animated = true;
    ui.refresh();
    let status = projected_field(&ui, "weight")["status"]
        .as_object()
        .unwrap();
    assert_eq!(status["keyframed"], false.into());
    assert_eq!(status["animated_unkeyed"], false.into());

    // Enabling copy reflects on readable scalar/vector/color (including read-only) fields,
    // stays false for collections and unavailable fields, and clears when disabled.
    ui.entries.0.get_mut(&target(A)).unwrap().title_locked = true;
    ui.entries
        .0
        .get_mut(&target(B))
        .unwrap()
        .values
        .remove("maybe");
    assert!(!ui.inspector.copy_enabled());
    ui.inspector.set_copy_enabled(true);
    assert!(ui.inspector.copy_enabled());
    ui.refresh();
    for path in ["title", "weight", "position", "tint"] {
        let status = projected_field(&ui, path)["status"].as_object().unwrap();
        assert_eq!(
            status["can_copy"],
            true.into(),
            "expected can_copy on {path}"
        );
    }
    for path in ["items", "maybe"] {
        let status = projected_field(&ui, path)["status"].as_object().unwrap();
        assert_eq!(
            status["can_copy"],
            false.into(),
            "unexpected can_copy on {path}"
        );
    }
    ui.inspector.set_copy_enabled(false);
    ui.refresh();
    for path in ["title", "weight", "position", "tint"] {
        let status = projected_field(&ui, path)["status"].as_object().unwrap();
        assert_eq!(
            status["can_copy"],
            false.into(),
            "can_copy did not clear on {path}"
        );
    }
}

fn find_color_picker_row(
    ui: &StudioInspector,
    row_id: u64,
) -> (fret_base::ControlId, NodeId, NodeId, NodeId) {
    ui.mount
        .live_nodes()
        .find_map(|node| {
            if ui.mount.tag(node) != Some(ColorPickerParts::STUDIO_TAG.tag)
                || ui.mount.authored_row_key(&ui.store, node) != Some(row_id)
            {
                return None;
            }
            let popover = std::iter::successors(ui.tree.parent(node), |&n| ui.tree.parent(n))
                .find(|&n| ui.mount.tag(n) == Some("popover"))?;
            let control = ui.base.control(popover)?;
            let state = ui.base.state(control)?;
            Some((
                control,
                state.part(PartId("trigger"))?,
                state.part(PartId("content"))?,
                node,
            ))
        })
        .unwrap_or_else(|| panic!("missing color picker for row {row_id}"))
}

fn click_node(ui: &mut StudioInspector, node: NodeId) {
    let _ = ui.tree.scroll_into_view(ui.mount.root(), node);
    ui.layout();
    let rect = ui.tree.visual_bounds(node).unwrap();
    let point = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    let surface = ui.mount.root();
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        ui.base.dispatch(
            &mut ui.tree,
            &mut ui.store,
            surface,
            phase.at(PointerId::Mouse, point),
            Default::default(),
        );
    }
    ui.base
        .flush(&mut ui.tree, &mut ui.store, &mut ui.mount)
        .unwrap();
    ui.layout();
}

#[test]
fn studio_projection_tracks_active_color_picker_view_across_switch_and_close() {
    let mut ui = StudioInspector::with_favorites(&["tint"]);
    let studio_field_by_group = |ui: &StudioInspector, group_label: &str, path: &str| {
        let studio = ui
            .store
            .public_value(ui.store.find_path("studio_model").unwrap())
            .unwrap()
            .as_object()
            .unwrap();
        studio["groups"]
            .as_list()
            .unwrap()
            .iter()
            .map(|g| g.as_object().unwrap())
            .find(|g| g["label"].as_str() == Some(group_label))
            .unwrap()["fields"]
            .as_list()
            .unwrap()
            .iter()
            .map(|f| f.as_object().unwrap())
            .find(|f| f["path"].as_str() == Some(path))
            .unwrap()
            .clone()
    };

    let fav_tint_id = studio_field_by_group(&ui, "Favorites", "tint")["id"]
        .as_u64()
        .unwrap();
    let val_tint_id = studio_field_by_group(&ui, "Values", "tint")["id"]
        .as_u64()
        .unwrap();
    assert_ne!(fav_tint_id, val_tint_id);
    assert_eq!(
        studio_field_by_group(&ui, "Favorites", "tint")["picker_view"],
        UiValue::Null
    );
    assert_eq!(
        studio_field_by_group(&ui, "Values", "tint")["picker_view"],
        UiValue::Null
    );
    assert_eq!(projected_field(&ui, "weight")["picker_view"], UiValue::Null);

    let (fav_ctrl, fav_trigger, _, fav_root) = find_color_picker_row(&ui, fav_tint_id);
    click_node(&mut ui, fav_trigger);
    assert_eq!(
        ui.base.state(fav_ctrl).unwrap().accepted_value(),
        &true.into()
    );
    // Before a ColorPickerController attaches, the default local view has open == false.
    ui.refresh();
    assert_eq!(
        studio_field_by_group(&ui, "Favorites", "tint")["picker_view"],
        UiValue::Null
    );

    let initial = Color::from_linear(2.0, 0.5, 0.25, 0.4);
    let mut fav_picker = ColorPickerController::attach(
        &mut ui.tree,
        &mut ui.store,
        &ui.mount,
        fav_root,
        ColorPicker::new(initial).unwrap(),
    )
    .unwrap();
    ui.refresh();
    let fav_view = studio_field_by_group(&ui, "Favorites", "tint")["picker_view"]
        .as_object()
        .cloned()
        .expect("favorite tint should project active picker_view");
    assert_eq!(fav_view["open"], true.into());
    assert_eq!(fav_view["linear"].as_color(), Some(initial));
    assert_eq!(
        studio_field_by_group(&ui, "Values", "tint")["picker_view"],
        UiValue::Null
    );
    assert_eq!(projected_field(&ui, "weight")["picker_view"], UiValue::Null);

    let updated = Color::from_linear(0.2, 0.75, 0.4, 0.9);
    fav_picker
        .sync_confirmed_color(&mut ui.tree, &mut ui.store, updated)
        .unwrap();
    ui.refresh();
    let fav_view = studio_field_by_group(&ui, "Favorites", "tint")["picker_view"]
        .as_object()
        .cloned()
        .unwrap();
    assert_eq!(fav_view["linear"].as_color(), Some(updated));

    // Closing the controller clears picker_view even before the popover layer closes.
    fav_picker.close(&mut ui.tree, &mut ui.store).unwrap();
    ui.refresh();
    assert_eq!(
        studio_field_by_group(&ui, "Favorites", "tint")["picker_view"],
        UiValue::Null
    );
    click_node(&mut ui, fav_trigger);
    assert_eq!(
        ui.base.state(fav_ctrl).unwrap().accepted_value(),
        &false.into()
    );

    // Switching to the Values copy of tint populates only that row.
    let (val_ctrl, val_trigger, _, val_root) = find_color_picker_row(&ui, val_tint_id);
    click_node(&mut ui, val_trigger);
    assert_eq!(
        ui.base.state(val_ctrl).unwrap().accepted_value(),
        &true.into()
    );
    let mut val_picker = ColorPickerController::attach(
        &mut ui.tree,
        &mut ui.store,
        &ui.mount,
        val_root,
        ColorPicker::new(updated).unwrap(),
    )
    .unwrap();
    ui.refresh();
    assert_eq!(
        studio_field_by_group(&ui, "Favorites", "tint")["picker_view"],
        UiValue::Null
    );
    let val_view = studio_field_by_group(&ui, "Values", "tint")["picker_view"]
        .as_object()
        .cloned()
        .expect("values tint should project active picker_view");
    assert_eq!(val_view["open"], true.into());
    assert_eq!(val_view["linear"].as_color(), Some(updated));
    val_picker.close(&mut ui.tree, &mut ui.store).unwrap();
}

#[test]
fn studio_projection_tracks_color_picker_session_open_switch_and_close() {
    use fret_inspector::{
        ColorEditTarget, ColorPickerSession, InspectorSession, color::ColorPickerPopover,
    };

    let blueprint = studio_blueprint_with_source(
        r#"import { PropertyInspector, InspectorModel as StudioModel, studio_dark, compact } from "@fret_ui/studio""#,
        r#"
struct InspectorFieldRow {
    id: String
    role: String
    label: String
    in_favorites: Bool
    editor: String
    kind: String? = null
    path: String? = null
    depth: Int? = null
    state: String? = null
    value: String? = null
    number_value: Number? = null
    int_value: Int? = null
    uint_value: u64? = null
    bool_value: Bool? = null
    color_value: Color? = null
    vec2_value: List<Number>? = null
    vec3_value: List<Number>? = null
    vec4_value: List<Number>? = null
    count: Int? = null
    optional: Bool? = null
    present: Bool? = null
    presence_state: String? = null
    keyframe: String? = null
    override_state: String? = null
    read_only: Bool? = null
    driven: Bool? = null
    favorite: Bool? = null
    read_only_reason: String? = null
    reason: String? = null
    error_code: String? = null
    error: String? = null
    list_item: Bool? = null
    widget: String? = null
    options: List<String>? = null
    unit: String? = null
    tooltip: String? = null
    precision: Int? = null
    step: Number? = null
    expanded: Bool? = null
    asset_status: String? = null
    missing_count: Int? = null
    incompatible_count: Int? = null
}

extern readonly selection: InspectorModel
extern readonly rows: List<InspectorRow>
extern editors: List<InspectorFieldRow>
extern readonly studio_model: StudioModel

export component Main() {
    state query: String = ""
    reflection_inspector &panel(model: selection, rows: rows, editors: editors, studio_model: studio_model) {
        PropertyInspector(model: studio_model, query <=> query, w: 800dp, h: 800dp)
            @theme(apply: [studio_dark, compact])
    }
}
"#,
    );
    let mut tags = CONTROL_TAGS.to_vec();
    tags.extend([InspectorParts::TAG_SPEC, ColorPickerParts::STUDIO_TAG]);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let model = InspectorModel::new(DOCUMENT, vec![A]);
    let selection = store.path("selection");
    assert!(store.set(selection, model.to_value()));
    initialize_rows(&mut store);
    let editors = store.path("editors");
    assert!(store.set(editors, UiValue::List([].into())));
    let studio = store.path("studio_model");
    assert!(store.set(studio, model.initial_studio_value()));
    let mount = blueprint
        .compile(&tags)
        .unwrap()
        .mount(&mut tree, &mut store, "Main", tracked_mount())
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let mut controller = InspectorController::default();
    controller.set_selection(DOCUMENT, [A]);
    let mut entry = Entry::new();
    let tint_color = Color::from_linear(0.25, 0.5, 0.75, 1.0);
    let accent_color = Color::from_linear(0.9, 0.2, 0.1, 1.0);
    entry.values.insert("tint", tint_color.into());
    entry.weight_kind = Some(FieldKind::Rgb);
    entry.local = Some(accent_color.into());
    let mut entries = Entries(BTreeMap::from([(target(A), entry)]));
    let mut session =
        InspectorSession::attach(&tree, &mut store, mount, panel, controller).unwrap();
    session.sync_reflection(&mut tree, &entries);
    session.publish(&mut tree, &mut store).unwrap();

    let mut base = BaseRuntime::default();
    base.attach(&mut tree, &mut store, session.mount()).unwrap();

    let field_by_path = |store: &DataStore, path: &str| {
        store.public_value(studio).unwrap().as_object().unwrap()["groups"]
            .as_list()
            .unwrap()
            .iter()
            .flat_map(|g| g.as_object().unwrap()["fields"].as_list().unwrap())
            .map(|f| f.as_object().unwrap())
            .find(|f| {
                f["address"]
                    .as_str()
                    .is_some_and(|addr| addr.ends_with(&format!("field/{path}")))
            })
            .unwrap()
            .clone()
    };
    let popover_for = |tree: &UiTree,
                       store: &DataStore,
                       session: &InspectorSession,
                       base: &BaseRuntime,
                       row_id: u64| {
        let controls = session
            .mount()
            .live_nodes()
            .find(|&node| {
                session.mount().tag(node) == Some(ColorPickerParts::STUDIO_TAG.tag)
                    && session.mount().authored_row_key(store, node) == Some(row_id)
            })
            .unwrap();
        let popover_node = std::iter::successors(tree.parent(controls), |&n| tree.parent(n))
            .find(|&n| session.mount().tag(n) == Some("popover"))
            .unwrap();
        let control_state = base.state(base.control(popover_node).unwrap()).unwrap();
        let trigger = control_state.part(PartId("trigger")).unwrap();
        let panel = control_state.part(PartId("content")).unwrap();
        (
            trigger,
            panel,
            ColorPickerPopover::studio(tree, session.mount(), trigger).unwrap(),
        )
    };

    let tint = field_by_path(&store, "tint");
    let tint_id = tint["id"].as_u64().unwrap();
    let tint_addr = tint["address"].as_str().unwrap().to_owned();
    let accent = field_by_path(&store, "weight");
    let accent_id = accent["id"].as_u64().unwrap();
    let accent_addr = accent["address"].as_str().unwrap().to_owned();

    let mut color_session = ColorPickerSession::<ColorEditTarget>::default();
    let (tint_trigger, _tint_panel, tint_popover) =
        popover_for(&tree, &store, &session, &base, tint_id);
    let tint_target = session
        .color_edit_target(&tree, tint_trigger, &tint_addr)
        .unwrap();
    color_session
        .open_inspector(
            &mut tree,
            &mut store,
            &mut session,
            tint_popover,
            tint_target,
        )
        .unwrap();
    session.publish(&mut tree, &mut store).unwrap();
    assert_eq!(
        field_by_path(&store, "tint")["picker_view"]
            .as_object()
            .unwrap()["linear"]
            .as_color(),
        Some(tint_color)
    );
    assert_eq!(
        field_by_path(&store, "weight")["picker_view"],
        UiValue::Null
    );

    exercise_document_popup(
        &mut session,
        &mut color_session,
        &mut tree,
        &mut store,
        &mut base,
        &mut entries,
    );

    // Switch session to the second color field (weight, Rgb).
    let (accent_trigger, _accent_panel, accent_popover) =
        popover_for(&tree, &store, &session, &base, accent_id);
    let accent_target = session
        .color_edit_target(&tree, accent_trigger, &accent_addr)
        .unwrap();
    color_session
        .open_inspector(
            &mut tree,
            &mut store,
            &mut session,
            accent_popover,
            accent_target,
        )
        .unwrap();
    session.publish(&mut tree, &mut store).unwrap();
    assert_eq!(field_by_path(&store, "tint")["picker_view"], UiValue::Null);
    assert_eq!(
        field_by_path(&store, "weight")["picker_view"]
            .as_object()
            .unwrap()["linear"]
            .as_color(),
        Some(accent_color)
    );

    // Close session and verify picker_view clears.
    assert!(color_session.close_inspector(&mut tree, &mut store, &mut session));
    session.publish(&mut tree, &mut store).unwrap();
    assert_eq!(field_by_path(&store, "tint")["picker_view"], UiValue::Null);
    assert_eq!(
        field_by_path(&store, "weight")["picker_view"],
        UiValue::Null
    );

    // Reopen tint, retire its panel subtree before retire_closed_inspector runs, and confirm
    // picker_view drops to null immediately (and stays null across repeated publishes).
    let (tint_trigger, tint_panel, tint_popover) =
        popover_for(&tree, &store, &session, &base, tint_id);
    let tint_target = session
        .color_edit_target(&tree, tint_trigger, &tint_addr)
        .unwrap();
    color_session
        .open_inspector(
            &mut tree,
            &mut store,
            &mut session,
            tint_popover,
            tint_target,
        )
        .unwrap();
    session.publish(&mut tree, &mut store).unwrap();
    assert!(
        field_by_path(&store, "tint")["picker_view"]
            .as_object()
            .is_some()
    );
    assert!(tree.remove_subtree(tint_panel));
    session.publish(&mut tree, &mut store).unwrap();
    assert_eq!(field_by_path(&store, "tint")["picker_view"], UiValue::Null);
    session.publish(&mut tree, &mut store).unwrap();
    assert_eq!(field_by_path(&store, "tint")["picker_view"], UiValue::Null);
}

fn exercise_document_popup(
    inspector: &mut fret_inspector::InspectorSession,
    popup: &mut fret_inspector::ColorPickerSession<fret_inspector::ColorEditTarget>,
    tree: &mut UiTree,
    store: &mut DataStore,
    controls: &mut BaseRuntime,
    entries: &mut Entries,
) {
    use fret_inspector::{
        ColorEditTarget, EditReceipt, InspectorDocument, ReflectedDocument, WriteRejection,
    };

    struct Document<'a> {
        entries: &'a mut Entries,
        history: EditHistory<DocumentEdit>,
        preview: Option<Color>,
    }
    impl InspectorDocument for Document<'_> {
        fn targets(&self) -> &dyn InspectorTargets {
            self.entries
        }
        fn apply_edit(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
            ReflectedDocument::new(self.entries, &mut self.history).apply_edit(edit)
        }
        fn color_preview(&mut self, target: &ColorEditTarget, preview: Option<Color>) {
            assert_eq!(target.path(), "tint");
            self.preview = preview;
        }
    }
    let mut document = Document {
        entries,
        history: EditHistory::default(),
        preview: None,
    };
    let baseline = inspector.controller().selected_color("tint").unwrap();
    let surface = inspector.mount().root();
    let layout = || LayoutPass::new(ViewportMetrics::new([1000.0, 1000.0]));
    tree.layout(layout());
    controls.flush(tree, store, inspector.mount_mut()).unwrap();
    tree.layout(layout());
    let plane = popup.part(tree, inspector.mount(), "plane").unwrap();
    let rect = tree.visual_bounds(plane).unwrap();
    let start = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    let end = [start[0] + 10., start[1] + 12.];
    for commit in [false, true] {
        let mut dispatch = |event: InputEvent, document: &mut Document<'_>| {
            let mut response =
                controls.dispatch(tree, store, surface, event.clone(), Default::default());
            popup
                .handle_input(tree, store, surface, &event, &mut response, |_, _, _| None)
                .unwrap();
            popup
                .settle_inspector_with_document(tree, store, inspector, document)
                .unwrap()
        };
        for event in [
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start),
            PointerPhase::Move([10., 12.]).at(PointerId::Mouse, end),
        ] {
            let result = dispatch(event, &mut document);
            assert!(result.refresh && !result.changed, "{result:?}");
            assert_ne!(document.preview.unwrap(), baseline);
            assert_eq!(document.history.undo_len(), 0);
            assert_eq!(
                document.entries.0[&target(A)].values["tint"],
                baseline.into()
            );
        }
        let draft = document.preview.unwrap();
        let terminal = if commit {
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end)
        } else {
            InputEvent::PointerCancel {
                id: PointerId::Mouse,
            }
        };
        assert_eq!(dispatch(terminal, &mut document).changed, commit);
        assert_eq!(document.preview, None);
        assert_eq!(document.history.undo_len(), usize::from(commit));
        assert_eq!(
            document.entries.0[&target(A)].values["tint"],
            UiValue::Color(if commit { draft } else { baseline })
        );
    }
    assert!(
        document
            .history
            .try_undo(|edits| ReflectedSink::new(document.entries)
                .apply(edits[0].reversed())
                .map(drop))
            .unwrap()
    );
    assert_eq!(
        document.entries.0[&target(A)].values["tint"],
        baseline.into()
    );
    inspector.sync_document(tree, store, &document).unwrap();
    popup.sync_inspector(tree, store, inspector).unwrap();
}

#[test]
fn open_switch_and_mid_drag_target_deletion_clear_document_color_preview() {
    use fret_inspector::{
        ColorEditTarget, ColorPickerSession, EditReceipt, InspectorDocument, InspectorSession,
        ReflectedDocument, WriteRejection,
        color::{ColorPickerParts, ColorPickerPopover},
    };

    struct RecordingDocument<'a> {
        entries: &'a mut Entries,
        history: EditHistory<DocumentEdit>,
        previews: Vec<(String, Option<Color>)>,
    }

    impl InspectorDocument for RecordingDocument<'_> {
        fn targets(&self) -> &dyn InspectorTargets {
            self.entries
        }
        fn apply_edit(&mut self, edit: DocumentEdit) -> Result<EditReceipt, WriteRejection> {
            ReflectedDocument::new(self.entries, &mut self.history).apply_edit(edit)
        }
        fn color_preview(&mut self, target: &ColorEditTarget, preview: Option<Color>) {
            self.previews.push((target.path().to_owned(), preview));
        }
    }

    let blueprint = studio_blueprint_with_source(
        r#"import { PropertyInspector, InspectorModel as StudioModel, studio_dark, compact } from "@fret_ui/studio""#,
        r#"
struct InspectorFieldRow {
    id: String
    role: String
    label: String
    in_favorites: Bool
    editor: String
    kind: String? = null
    path: String? = null
    depth: Int? = null
    state: String? = null
    value: String? = null
    number_value: Number? = null
    int_value: Int? = null
    uint_value: u64? = null
    bool_value: Bool? = null
    color_value: Color? = null
    vec2_value: List<Number>? = null
    vec3_value: List<Number>? = null
    vec4_value: List<Number>? = null
    count: Int? = null
    optional: Bool? = null
    present: Bool? = null
    presence_state: String? = null
    keyframe: String? = null
    override_state: String? = null
    read_only: Bool? = null
    driven: Bool? = null
    favorite: Bool? = null
    read_only_reason: String? = null
    reason: String? = null
    error_code: String? = null
    error: String? = null
    list_item: Bool? = null
    widget: String? = null
    options: List<String>? = null
    unit: String? = null
    tooltip: String? = null
    precision: Int? = null
    step: Number? = null
    expanded: Bool? = null
    asset_status: String? = null
    missing_count: Int? = null
    incompatible_count: Int? = null
}

extern readonly selection: InspectorModel
extern readonly rows: List<InspectorRow>
extern editors: List<InspectorFieldRow>
extern readonly studio_model: StudioModel

export component Main() {
    state query: String = ""
    reflection_inspector &panel(model: selection, rows: rows, editors: editors, studio_model: studio_model) {
        PropertyInspector(model: studio_model, query <=> query, w: 800dp, h: 800dp)
            @theme(apply: [studio_dark, compact])
    }
}
"#,
    );
    let mut tags = CONTROL_TAGS.to_vec();
    tags.extend([InspectorParts::TAG_SPEC, ColorPickerParts::STUDIO_TAG]);
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let model = InspectorModel::new(DOCUMENT, vec![A]);
    let selection = store.path("selection");
    assert!(store.set(selection, model.to_value()));
    initialize_rows(&mut store);
    let editors = store.path("editors");
    assert!(store.set(editors, UiValue::List([].into())));
    let studio = store.path("studio_model");
    assert!(store.set(studio, model.initial_studio_value()));
    let mount = blueprint
        .compile(&tags)
        .unwrap()
        .mount(&mut tree, &mut store, "Main", tracked_mount())
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let mut controller = InspectorController::default();
    controller.set_selection(DOCUMENT, [A]);
    let mut entry = Entry::new();
    let tint_color = Color::from_linear(0.25, 0.5, 0.75, 1.0);
    let accent_color = Color::from_linear(0.9, 0.2, 0.1, 1.0);
    entry.values.insert("tint", tint_color.into());
    entry.weight_kind = Some(FieldKind::Rgb);
    entry.local = Some(accent_color.into());
    let mut entries = Entries(BTreeMap::from([(target(A), entry)]));
    let mut session =
        InspectorSession::attach(&tree, &mut store, mount, panel, controller).unwrap();
    session.sync_reflection(&mut tree, &entries);
    session.publish(&mut tree, &mut store).unwrap();

    let mut base = BaseRuntime::default();
    base.attach(&mut tree, &mut store, session.mount()).unwrap();

    let field_by_path = |store: &DataStore, path: &str| {
        store.public_value(studio).unwrap().as_object().unwrap()["groups"]
            .as_list()
            .unwrap()
            .iter()
            .flat_map(|g| g.as_object().unwrap()["fields"].as_list().unwrap())
            .map(|f| f.as_object().unwrap())
            .find(|f| {
                f["address"]
                    .as_str()
                    .is_some_and(|addr| addr.ends_with(&format!("field/{path}")))
            })
            .unwrap()
            .clone()
    };
    let popover_for = |tree: &UiTree,
                       store: &DataStore,
                       session: &InspectorSession,
                       base: &BaseRuntime,
                       row_id: u64| {
        let controls = session
            .mount()
            .live_nodes()
            .find(|&node| {
                session.mount().tag(node) == Some(ColorPickerParts::STUDIO_TAG.tag)
                    && session.mount().authored_row_key(store, node) == Some(row_id)
            })
            .unwrap();
        let popover_node = std::iter::successors(tree.parent(controls), |&n| tree.parent(n))
            .find(|&n| session.mount().tag(n) == Some("popover"))
            .unwrap();
        let control_state = base.state(base.control(popover_node).unwrap()).unwrap();
        let trigger = control_state.part(PartId("trigger")).unwrap();
        ColorPickerPopover::studio(tree, session.mount(), trigger).unwrap()
    };

    let tint = field_by_path(&store, "tint");
    let tint_id = tint["id"].as_u64().unwrap();
    let tint_addr = tint["address"].as_str().unwrap().to_owned();
    let accent = field_by_path(&store, "weight");
    let accent_id = accent["id"].as_u64().unwrap();
    let accent_addr = accent["address"].as_str().unwrap().to_owned();

    let mut color_session = ColorPickerSession::<ColorEditTarget>::default();
    let tint_popover = popover_for(&tree, &store, &session, &base, tint_id);
    let tint_target = session
        .color_edit_target(&tree, tint_popover.trigger(), &tint_addr)
        .unwrap();
    let mut document = RecordingDocument {
        entries: &mut entries,
        history: EditHistory::default(),
        previews: Vec::new(),
    };
    color_session
        .open_inspector_with_document(
            &mut tree,
            &mut store,
            &mut session,
            tint_popover,
            tint_target,
            &mut document,
        )
        .unwrap();
    session.publish(&mut tree, &mut store).unwrap();

    let surface = session.mount().root();
    let layout = || LayoutPass::new(ViewportMetrics::new([1000.0, 1000.0]));
    tree.layout(layout());
    base.flush(&mut tree, &mut store, session.mount_mut())
        .unwrap();
    tree.layout(layout());
    let plane = color_session.part(&tree, session.mount(), "plane").unwrap();
    let rect = tree.visual_bounds(plane).unwrap();
    let start = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    let drag = [start[0] + 10., start[1] + 12.];
    for event in [
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start),
        PointerPhase::Move([10., 12.]).at(PointerId::Mouse, drag),
    ] {
        let mut response = base.dispatch(
            &mut tree,
            &mut store,
            surface,
            event.clone(),
            Default::default(),
        );
        color_session
            .handle_input(
                &mut tree,
                &mut store,
                surface,
                &event,
                &mut response,
                |_, _, _| None,
            )
            .unwrap();
        let settled = color_session
            .settle_inspector_with_document(&mut tree, &mut store, &mut session, &mut document)
            .unwrap();
        assert!(!settled.closed);
    }
    assert!(
        document
            .previews
            .last()
            .is_some_and(|(path, preview)| path == "tint" && preview.is_some())
    );
    document.previews.clear();

    // P2-6: Switching directly from target A ("tint") to target B ("weight") via
    // open_inspector_with_document must clear A's preview via color_preview(A, None).
    let accent_popover = popover_for(&tree, &store, &session, &base, accent_id);
    let accent_target = session
        .color_edit_target(&tree, accent_popover.trigger(), &accent_addr)
        .unwrap();
    color_session
        .open_inspector_with_document(
            &mut tree,
            &mut store,
            &mut session,
            accent_popover,
            accent_target,
            &mut document,
        )
        .unwrap();
    assert_eq!(document.previews, vec![("tint".to_owned(), None)]);
    session.publish(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    base.flush(&mut tree, &mut store, session.mount_mut())
        .unwrap();
    tree.layout(layout());

    // Start dragging target B ("weight") so it has an active live preview.
    let plane = color_session.part(&tree, session.mount(), "plane").unwrap();
    let rect = tree.visual_bounds(plane).unwrap();
    let start = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    let drag1 = [start[0] + 8., start[1] + 8.];
    let drag2 = [start[0] + 16., start[1] + 16.];
    for event in [
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start),
        PointerPhase::Move([8., 8.]).at(PointerId::Mouse, drag1),
    ] {
        let mut response = base.dispatch(
            &mut tree,
            &mut store,
            surface,
            event.clone(),
            Default::default(),
        );
        color_session
            .handle_input(
                &mut tree,
                &mut store,
                surface,
                &event,
                &mut response,
                |_, _, _| None,
            )
            .unwrap();
        color_session
            .settle_inspector_with_document(&mut tree, &mut store, &mut session, &mut document)
            .unwrap();
    }
    assert!(
        document
            .previews
            .last()
            .is_some_and(|(path, preview)| path == "weight" && preview.is_some())
    );
    document.previews.clear();

    // P2-6 open-error path: failing to open an invalid popover while target B has an active
    // preview must still clear target B's preview via color_preview(B, None).
    let broken_popover = ColorPickerPopover::new(
        tint_popover.trigger(),
        tint_popover.panel(),
        panel, // not a color-picker-controls node
        store.path("broken_open"),
    );
    let tint_target_retry = session
        .color_edit_target(&tree, tint_popover.trigger(), &tint_addr)
        .unwrap();
    assert!(
        color_session
            .open_inspector_with_document(
                &mut tree,
                &mut store,
                &mut session,
                broken_popover,
                tint_target_retry,
                &mut document,
            )
            .is_err()
    );
    assert_eq!(document.previews, vec![("weight".to_owned(), None)]);
    assert!(color_session.controller().is_none());

    // Reopen "weight" and start a drag, then delete the sole reflected target mid-drag BEFORE
    // settle_inspector_with_document runs refresh(document.targets()).
    let accent_target2 = session
        .color_edit_target(&tree, accent_popover.trigger(), &accent_addr)
        .unwrap();
    color_session
        .open_inspector_with_document(
            &mut tree,
            &mut store,
            &mut session,
            accent_popover,
            accent_target2,
            &mut document,
        )
        .unwrap();
    session.publish(&mut tree, &mut store).unwrap();
    tree.layout(layout());
    base.flush(&mut tree, &mut store, session.mount_mut())
        .unwrap();
    tree.layout(layout());
    let plane = color_session.part(&tree, session.mount(), "plane").unwrap();
    let rect = tree.visual_bounds(plane).unwrap();
    let start = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    for event in [
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start),
        PointerPhase::Move([8., 8.]).at(PointerId::Mouse, drag1),
    ] {
        let mut response = base.dispatch(
            &mut tree,
            &mut store,
            surface,
            event.clone(),
            Default::default(),
        );
        color_session
            .handle_input(
                &mut tree,
                &mut store,
                surface,
                &event,
                &mut response,
                |_, _, _| None,
            )
            .unwrap();
        color_session
            .settle_inspector_with_document(&mut tree, &mut store, &mut session, &mut document)
            .unwrap();
    }
    document.previews.clear();

    // Delete the sole reflected target mid-drag, then queue another drag move and settle.
    document.entries.0.clear();
    let next_move = PointerPhase::Move([8., 8.]).at(PointerId::Mouse, drag2);
    let mut response = base.dispatch(
        &mut tree,
        &mut store,
        surface,
        next_move.clone(),
        Default::default(),
    );
    color_session
        .handle_input(
            &mut tree,
            &mut store,
            surface,
            &next_move,
            &mut response,
            |_, _, _| None,
        )
        .unwrap();
    // P2-7: settle_inspector_with_document must detect the target disappeared after refresh,
    // immediately close the gesture, and emit ONLY color_preview(old, None) — never Some(...).
    let settled = color_session
        .settle_inspector_with_document(&mut tree, &mut store, &mut session, &mut document)
        .unwrap();
    assert!(settled.closed);
    assert!(color_session.controller().is_none());
    assert_eq!(document.previews, vec![("weight".to_owned(), None)]);
}
