use std::sync::{Arc, OnceLock};

use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, UiTree,
    input::DropZone,
    layout::{LayoutPass, ViewportMetrics},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, FieldKind,
    blueprint::parse_blueprint_with_tags,
    patch::{CompiledModule, MountOptions},
};
use fret_fuzz::inspector_stateful;
use fret_inspector::asset::{
    ASSET_PICKER_TAG, AssetCatalog, AssetId, AssetInfo, AssetPicker, AssetPickerConfig,
    asset_drag_payload,
};

const ASSET_PICKER_SKIN: &str = r#"@fret(1)
struct AssetOption {
    id: String
    name: String
    asset_type: String
    reference: String
    label: String
}
struct AssetPickerModel {
    reference: String = ""
    label: String = ""
    status: String = "empty"
    can_clear: Bool = false
    options: List<AssetOption> = []
    result_extent: Length = 0dp
}
struct AssetResult {
    id: u64
    label: String
    offset: Length
    height: Length
}
extern readonly asset_picker_rows: VirtualAdapter<AssetResult>
action pick_asset(String) = "fret.inspector.asset.pick"
action clear_asset() = "fret.inspector.asset.clear"

component SearchCombo(options: List<AssetOption>, ...root: Props<Layout>) wraps headless::Combobox {
    event change(asset: String)
    combobox(value: "", w: 220dp, h: 26dp, ...root) {
        text_input(w: 220dp, h: 26dp) @wire(headless::Combobox::Input)
        col(w: 220dp) @wire(headless::Combobox::Content) {
            for entry in options key entry.id {
                text(entry.name, item_key: entry.id, w: 220dp, h: 24dp)
                    @wire(headless::Combobox::Option)
            }
        }
    }
}

export component FuzzAssetPicker() {
    state inventory: AssetPickerModel = {}
    asset_picker &picker(model: inventory, w: 240dp) {
        col(w: 240dp) {
            frame &drop(w: 240dp, h: 24dp, hit: .opaque) as part drop_target {
                text(inventory.label, w: 220dp)
            }
            SearchCombo(options: inventory.options) as part search {
                on change(asset) => emit pick_asset(asset)
            }
            scroll_view(w: 240dp, h: 96dp, axis: .y) as part results {
                stack(w: 240dp, h: inventory.result_extent) as part result_rows {
                    for asset in @virtual(asset_picker_rows, extent: 24dp, capacity: 6, overscan: 1, when: inventory.result_extent > 0dp) {
                        frame(item_key: f"{asset.id}", w: 220dp, h: asset.height, anchor: .top_start, offset_block: asset.offset) as part item {
                            text(asset.label, w: 200dp, h: asset.height)
                        }
                    }
                }
            }
            button(value: "Clear", w: 60dp, h: 24dp, disabled: !inventory.can_clear) as part clear {
                on click => emit clear_asset()
            }
        }
    }
}
"#;

fn cached_picker_module() -> &'static Arc<CompiledModule> {
    static MODULE: OnceLock<Arc<CompiledModule>> = OnceLock::new();
    MODULE.get_or_init(|| {
        let mut tags = CONTROL_TAGS.to_vec();
        tags.push(ASSET_PICKER_TAG);
        parse_blueprint_with_tags(ASSET_PICKER_SKIN, &tags)
            .expect("fuzz asset picker parses")
            .compile(&tags)
            .expect("fuzz asset picker compiles")
    })
}

fn fuzz_mounted_asset_picker(stream: &[u8]) {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut runtime = BaseRuntime::default();
    let mut text = TextLayoutCache::new();
    let mut mount = cached_picker_module()
        .mount(
            &mut tree,
            &mut store,
            "FuzzAssetPicker",
            MountOptions::default().with(|opts| opts.track_changes = true),
        )
        .expect("mount fuzz asset picker");
    runtime
        .attach(&mut tree, &mut store, &mount)
        .expect("attach asset picker controls");
    let root = mount.named_node("picker").expect("picker node exists");
    let mut picker = AssetPicker::attach(
        &mut tree,
        &mut store,
        &mut runtime,
        &mount,
        root,
        AssetPickerConfig::default(),
    )
    .expect("attach AssetPicker");

    let mut catalog = AssetCatalog::new([
        AssetInfo::new(AssetId(1), "models/chair", "Chair", "Mesh"),
        AssetInfo::new(AssetId(2), "models/table", "Table שלום", "Mesh"),
        AssetInfo::new(AssetId(3), "materials/glass", "Glass", "Material"),
    ])
    .expect("catalog valid");
    let field = FieldKind::Asset {
        types: vec!["Mesh".into()],
    };
    let mut reference = String::from("models/chair");

    for chunk in stream.chunks(3).take(16) {
        let op = chunk[0] % 5;
        let a = chunk.get(1).copied().unwrap_or(0);
        let b = chunk.get(2).copied().unwrap_or(0);
        match op {
            0 => {
                let id = AssetId(u64::from(a % 12) + 1);
                let _ = catalog.upsert(AssetInfo::new(
                    id,
                    format!("models/mesh_{}", id.0),
                    format!("Mesh {} العربية", id.0),
                    if b & 1 == 0 { "Mesh" } else { "Material" },
                ));
            }
            1 => {
                let _ = catalog.remove(AssetId(u64::from(a % 12) + 1));
            }
            2 => {
                reference = match a % 4 {
                    0 => String::new(),
                    1 => "models/chair".into(),
                    2 => "models/missing".into(),
                    _ => "materials/glass".into(),
                };
            }
            3 => {
                let payload = asset_drag_payload(AssetId(u64::from(a % 8) + 1));
                let target = picker.parts().drop_target().unwrap_or(root);
                let _ = picker.allows_drop(&tree, &catalog, target, &payload, DropZone::Inside);
            }
            _ => {
                let event = InputEvent::KeyDown {
                    stroke: KeyStroke::logical(
                        match a % 3 {
                            0 => KeyCode::Arrow(NavDirection::Down),
                            1 => KeyCode::Arrow(NavDirection::Up),
                            _ => KeyCode::Escape,
                        },
                        Modifiers::default(),
                    ),
                    repeat: false,
                };
                let _ = picker.dispatch(
                    &mut tree,
                    &mut store,
                    &mut runtime,
                    &mut mount,
                    &catalog,
                    event,
                    Default::default(),
                );
            }
        }
        picker
            .refresh(
                &mut tree,
                &mut store,
                &mut runtime,
                &mut mount,
                &catalog,
                &field,
                &reference,
            )
            .expect("asset picker refresh succeeds");
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([320.0, 220.0])).with_text(&mut text, 1.0),
        );
        picker
            .refresh_layout(&mut tree, &mut store, &mut runtime, &mut mount)
            .expect("asset picker refresh_layout succeeds");
        assert!(picker.mounted_result_count(&tree) <= picker.result_count().max(6));
    }
}

/// Vertical soak sweep for `fret-inspector` (`InspectorController`, `ReflectedSink`,
/// `EditHistory`, `ColorPicker`, `AssetCatalog`, and mounted `AssetPicker`).
pub(super) fn fuzz_inspector(stream: &[u8]) {
    if let Some(report) = inspector_stateful(stream) {
        assert!(report.color_ops >= 1);
    }
    fuzz_mounted_asset_picker(stream);
}
