mod app_controls;
mod hud;
mod inspector_enum;
mod studio_color;
mod studio_tools;

use std::{sync::Arc, time::Duration};

use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler};
use fret_a11y::{Accessibility, GraftTarget, accesskit};
use fret_core::{
    InputEvent, KeyCode, KeyStroke, NodeId, PointerButton, PointerId, SeatId, UiAction, UiValue,
    input::PointerPhase, semantics::SemanticsRole, text::TextLayoutCache,
};
use fret_data::{
    DataStore, UiBlueprint,
    patch::{CompiledModule, CustomTagSpec, MountOptions},
};
use fret_inspector::{DocumentId, ModelInspectorParts, TargetId};
use fret_test::FretTester;

use crate::skins::common::{inspector_model_types, inspector_store};

const HUD: &[(&str, &[u8], &[u8])] = &[
    (
        "index",
        include_bytes!("../../../../../registries/recipes/hud/src/index.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/index.fret"),
    ),
    (
        "hotbar",
        include_bytes!("../../../../../registries/recipes/hud/src/hotbar.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/hotbar.fret"),
    ),
    (
        "radial_wheel",
        include_bytes!("../../../../../registries/recipes/hud/src/radial_wheel.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/radial_wheel.fret"),
    ),
    (
        "dialog_box",
        include_bytes!("../../../../../registries/recipes/hud/src/dialog_box.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/dialog_box.fret"),
    ),
    (
        "quest_tracker",
        include_bytes!("../../../../../registries/recipes/hud/src/quest_tracker.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/quest_tracker.fret"),
    ),
    (
        "cue_profiles",
        include_bytes!("../../../../../registries/recipes/hud/src/cue_profiles.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/cue_profiles.fret"),
    ),
    (
        "typewriter_dialog",
        include_bytes!("../../../../../registries/recipes/hud/src/typewriter_dialog.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/typewriter_dialog.fret"),
    ),
    (
        "inventory_transfer",
        include_bytes!("../../../../../registries/recipes/hud/src/inventory_transfer.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/inventory_transfer.fret"),
    ),
    (
        "keybind_capture",
        include_bytes!("../../../../../registries/recipes/hud/src/keybind_capture.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/keybind_capture.fret"),
    ),
    (
        "hold_action",
        include_bytes!("../../../../../registries/recipes/hud/src/hold_action.fret"),
        include_bytes!("../../../assets/fret-ui-hud/src/hold_action.fret"),
    ),
];

fn load_with_cues(source: &str, cue: Option<&str>) -> UiBlueprint {
    for &(name, canonical, embedded) in HUD {
        assert_eq!(canonical, embedded, "HUD mirror differs: {name}");
    }
    if let Some(cue) = cue {
        // Four samples of silent, unsigned 8-bit mono PCM at 8 kHz.
        const SILENT_WAV: &str = concat!(
            "RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0",
            "\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0",
            "data\x04\0\0\0\x7f\x7f\x7f\x7f",
        );
        crate::package_fixtures::fixture_with_files(source, &[(cue, SILENT_WAV)])
    } else {
        crate::package_fixtures::fixture(source)
    }
}

fn tags(inspector: CustomTagSpec) -> Vec<CustomTagSpec> {
    fret_base::CONTROL_TAGS
        .iter()
        .copied()
        .chain([
            inspector,
            fret_inspector::asset::ASSET_PICKER_TAG,
            fret_inspector::color::ColorPickerParts::STUDIO_TAG,
            fret_inspector::color::ColorPickerParts::tag("hdr_color_picker"),
        ])
        .chain(fret_devtools::DevToolsParts::TAGS.iter().copied())
        .chain(fret_game::mount::GAME_TAGS.iter().copied())
        .collect()
}

fn mount(imports: &str, body: &str, store: DataStore, size: (f32, f32)) -> FretTester {
    mount_with_cues(imports, body, store, size, None)
}

fn mount_with_cues(
    imports: &str,
    body: &str,
    store: DataStore,
    size: (f32, f32),
    cue: Option<&str>,
) -> FretTester {
    mount_compiled(&compile_with_cues(imports, body, cue), store, size)
}

fn compile_with_cues(imports: &str, body: &str, cue: Option<&str>) -> Arc<CompiledModule> {
    let imports = imports.replacen("@fret(1)", "", 1);
    let source = format!(
        r#"
        @fret(1)

        {imports}
        extern carousel_page: Int = "carousel_page"
        extern readonly progress: Number = "progress"
        extern readonly speaker: String = "speaker"
        extern readonly announcement: String = "announcement"
        action choose(RowKey) = "choose"
        action choose_radial(String) = "choose_radial"
        action activate(RowKey) = "activate"
        action browse() = "browse"
        action track(RowKey) = "track"
        action aim(String?) = "aim"
        action request_step(RowKey) = "step"
        export component Main() {{
            state page: Int = 1
            state open: Bool = false
            state hex: String = ""
            state query: String = ""
            col(w: 100%, h: 100%, gap: 10px, pad: 8px) {{
                {body}
                button(key: "other", a11y_label: "Other player", w: 124px, h: 28px) as part other
            }}
        }}
        "#
    );
    let blueprint = load_with_cues(&source, cue);
    let tags = tags(ModelInspectorParts::TAG_SPEC);
    let module = blueprint.compile(&tags).unwrap();
    let analysis = module.analyze();
    assert!(analysis.errors.is_empty(), "{:?}", analysis.errors);
    assert!(analysis.warnings.is_empty(), "{:?}", analysis.warnings);
    module
}

fn mount_compiled(module: &Arc<CompiledModule>, store: DataStore, size: (f32, f32)) -> FretTester {
    let mut ui = FretTester::mount_compiled(
        Arc::clone(module),
        "Main",
        size,
        store,
        MountOptions::default(),
    )
    .unwrap();
    pump(&mut ui);
    ui
}

fn mount_studio_inspector(targets: Vec<TargetId>) -> FretTester {
    mount(
        &format!(
            r#"
import {{ PropertyInspector, InspectorModel as StudioModel, InspectorEditRequest as StudioEditRequest, InspectorColorEdit, studio_dark }} from "@fret_ui/studio"
{}
extern readonly selection: InspectorModel
extern readonly rows: List<InspectorRow>
extern readonly studio_model: StudioModel
action edit(StudioEditRequest) = "edit"
action edit_color(InspectorColorEdit) = "edit_color"
action reset(String) = "reset_override"
"#,
            inspector_model_types()
        ),
        r#"
reflection_inspector &inspector(model: selection, rows: rows, studio_model: studio_model, edit_request: "edit") {
    PropertyInspector(model: studio_model, w: 370px, h: 390px) @theme(apply: studio_dark) {
        on edit(request) => emit edit(request)
        on color_edit(request) => emit edit_color(request)
        on revert_override(path) => emit reset(path)
    }
}
"#,
        inspector_store(DocumentId(1), targets),
        (390.0, 480.0),
    )
}

fn pump(ui: &mut FretTester) {
    ui.pump(Duration::from_millis(180)).unwrap();
    ui.pump(Duration::ZERO).unwrap();
}

fn labelled(ui: &FretTester, label: &str) -> NodeId {
    ui.mounted()
        .unwrap()
        .live_nodes()
        .filter(|&node| {
            ui.tree.eligibility(node).is_painted()
                && ui.tree.semantic_node(node).is_some_and(|semantic| {
                    !matches!(
                        semantic.role,
                        SemanticsRole::Text | SemanticsRole::Menu | SemanticsRole::Group
                    ) && semantic.label.as_deref() == Some(label)
                })
        })
        .min_by_key(|&node| (ui.tree.focus_mode(node) == fret_core::FocusMode::None, node))
        .unwrap_or_else(|| panic!("missing visible label {label}"))
}

fn point(ui: &FretTester, node: NodeId) -> [f32; 2] {
    let bounds = ui.tree.visual_bounds(node).unwrap();
    [
        bounds.x + bounds.width * 0.5,
        bounds.y + bounds.height * 0.5,
    ]
}

fn click(ui: &mut FretTester, target: NodeId) {
    let point = point(ui, target);
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        ui.dispatch(phase.at(PointerId::Mouse, point));
    }
    pump(ui);
}

fn key(ui: &mut FretTester, code: KeyCode) {
    let stroke = KeyStroke::logical(code, Default::default());
    ui.dispatch(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp { stroke });
    pump(ui);
}

fn rows(values: impl IntoIterator<Item = UiValue>) -> UiValue {
    UiValue::List(values.into_iter().collect())
}

fn store(values: impl IntoIterator<Item = (&'static str, UiValue)>) -> DataStore {
    let mut store = DataStore::new();
    for (name, value) in values {
        let path = store.path(name);
        if value != UiValue::Null {
            assert!(store.set(path, value));
        }
    }
    store
}

fn triggers(ui: &mut FretTester) -> Vec<(String, Option<UiValue>, SeatId)> {
    ui.take_output()
        .actions
        .into_iter()
        .filter_map(|action| match action {
            UiAction::Trigger {
                action,
                payload,
                seat,
                ..
            } => Some((
                ui.store.action_interner().resolve(action).unwrap().into(),
                payload,
                seat,
            )),
            _ => None,
        })
        .collect()
}

struct A11y {
    bridge: Accessibility,
    consumer: Tree,
    text: TextLayoutCache,
}

struct Changes;

impl TreeChangeHandler for Changes {
    fn node_added(&mut self, _: &NodeRef) {}
    fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
    fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
    fn node_removed(&mut self, _: &NodeRef) {}
}

#[derive(Default)]
struct LiveChanges(Vec<String>);

impl TreeChangeHandler for LiveChanges {
    fn node_added(&mut self, node: &NodeRef) {
        if node.live() != accesskit::Live::Off
            && let Some(label) = node.label()
        {
            self.0.push(label);
        }
    }
    fn node_updated(&mut self, previous: &NodeRef, node: &NodeRef) {
        if previous.label() != node.label() {
            self.node_added(node);
        }
    }
    fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
    fn node_removed(&mut self, _: &NodeRef) {}
}

impl A11y {
    fn new(ui: &FretTester) -> Self {
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let mut text = TextLayoutCache::new();
        let initial = bridge
            .update(&ui.tree, ui.root(), &mut text, graft())
            .pop()
            .unwrap();
        Self {
            bridge,
            consumer: Tree::new(initial, true),
            text,
        }
    }

    fn update(&mut self, ui: &FretTester) {
        self.update_with(ui, &mut Changes);
    }

    fn update_with(&mut self, ui: &FretTester, handler: &mut impl TreeChangeHandler) {
        for update in self
            .bridge
            .update(&ui.tree, ui.root(), &mut self.text, graft())
        {
            self.consumer.update_and_process_changes(update, handler);
        }
    }

    fn node(&self, node: NodeId) -> NodeRef<'_> {
        self.consumer
            .state()
            .node_by_tree_local_id(
                self.bridge.published_id(node).unwrap(),
                accesskit::TreeId::ROOT,
            )
            .unwrap()
    }
}

fn graft() -> GraftTarget {
    GraftTarget {
        tree_id: accesskit::TreeId::ROOT,
        scale: 1.0,
    }
}
