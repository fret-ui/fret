use std::{ops::Range, sync::Arc, time::Duration};

use fret_core::{
    EditMode, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId, PointerButton,
    PointerId, PseudoState, UiAction, UiTree,
    input::PointerPhase,
    layout::{Direction, ViewportMetrics},
    semantics::SemanticsRole as Role,
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue, ValueKey,
    patch::{
        CompiledModule, EnvironmentScope, MountOptions, VirtualAdapterError, VirtualAdapters,
        VirtualAxis, VirtualAxisSize, VirtualAxisWindow, VirtualKeyOracle, VirtualRevision,
        VirtualWindowItem, VirtualWindowSnapshot,
    },
};
use fret_render::Rect;
use fret_test::{Finder, FretTester};
use fret_tooling::{
    Severity,
    oracle::{LayoutInput, LayoutPolicy, inspect_layout_in_viewport},
};

use crate::{
    craft_harness::{
        SceneBuilder, keyed, modified_key_down, only, record, required_bounds, set_fixture_locale,
    },
    package_fixtures::{self, standard_tags},
};

const SCALES: [f32; 4] = [1.0, 1.25, 1.5, 2.0];
const DIRECTIONS: [Direction; 2] = [Direction::Ltr, Direction::Rtl];
const GERMAN: &str = "Einstellungen für Barrierefreiheit und Benutzeroberfläche";
const CJK: &str = "高解像度エクスポート設定とカラープロファイルの自動保存と共有プレビュー出力";
const EXPORT: &str = "@fret_ui/stories/src/app/export_preview.fret";
const PREFERENCES: &str = "@fret_ui/stories/src/app/preferences_workbench.fret";
const LIBRARY: &str = "@fret_ui/stories/src/app/list_detail.fret";
const IME_HANDOFF: Duration = Duration::from_millis(150);

const PATTERNS: &str = r#"@fret(1)
import "@fret_ui/app/core" as app
extern readonly title: String
extern readonly detail: String
action activate_row() = "pattern.activate"
action inspect_row() = "pattern.inspect"
export component Scene() {
    col(w: 100%, gap: 16dp, pad: 16dp, bg: $app::AppTokens.surface.base) @theme(apply: app::regular) {
        app::PageHeader(title: title, description: detail, key: "page") {
            fill leading { text("Workspace", selectable: false) }
            fill status { app::Badge(label: "Draft", tone: .Neutral) }
            fill actions {
                app::Button(label: "Review", variant: .Outline)
                app::Button(label: "Publish")
            }
        }
        app::FieldGroup(title: "Output", hint: "Applied on export.", key: "group") {
            fill header_action { app::Button(label: "Help", variant: .Ghost) }
            fill {
                app::SettingsRow(label: title, description: detail, unit: "px", divider: true, key: "setting") {
                    fill leading { frame(key: "leading", w: 16dp, h: 16dp, bg: $app::AppTokens.text.muted, a11y: .decorative) }
                    fill trailing { app::Switch(label: "Enable") }
                }
                app::SettingsRow(label: "Preview", key: "preview_setting") {
                    app::Switch(label: "Show")
                }
            }
        }
        app::ListRow(title: title, subtitle: detail, a11y_label: "Open report", selected: true, key: "report") {
            on activate => emit activate_row()
            fill trailing {
                app::Button(label: "Inspect", variant: .Ghost) {
                    on activate => emit inspect_row()
                }
            }
        }
        app::ListRow(title: "Offline report", disabled: true)
        app::ActionBar(key: "actions") {
            fill leading { text(detail, w: 100%, selectable: true) }
            fill secondary { app::Button(label: "Back", variant: .Outline) }
            fill { app::Button(label: "Finish") }
        }
    }
}
"#;

fn write(store: &mut DataStore, path: &str, value: UiValue) {
    let path = store.path(path);
    assert!(store.set(path, value));
}

fn pattern_store() -> DataStore {
    let mut store = DataStore::new();
    write(&mut store, "title", GERMAN.into());
    write(&mut store, "detail", CJK.into());
    store
}

fn story(uri: &str) -> Arc<CompiledModule> {
    let project = package_fixtures::project(uri, |_| None);
    assert!(
        project
            .diagnostics
            .iter()
            .all(|item| item.severity != Severity::Warning || !item.uri.ends_with(".fret")),
        "{uri}: {:?}",
        project.diagnostics
    );
    package_fixtures::blueprint(&project)
        .compile(standard_tags())
        .unwrap()
}

fn mount_story(
    module: Arc<CompiledModule>,
    size: [f32; 2],
    scale: f32,
    direction: Direction,
    mut store: DataStore,
    virtual_adapters: Option<VirtualAdapters>,
) -> FretTester {
    set_fixture_locale(&mut store, direction);
    let environment = SurfaceEnvironment::new(ViewportMetrics::new(size), scale, scale)
        .with_font_scale(scale)
        .with(|environment| environment.reduced_motion = Some(true));
    let mut ui = FretTester::mount_compiled(
        module,
        "Story",
        size.into(),
        store,
        MountOptions {
            virtual_adapters,
            environment: EnvironmentScope::Initial(environment),
            track_changes: true,
            ..MountOptions::default()
        },
    )
    .unwrap();
    ui.set_environment(environment);
    ui.set_screen_overlay(true);
    pump(&mut ui);
    ui
}

fn pump(ui: &mut FretTester) {
    ui.pump(Duration::ZERO).unwrap();
}

fn publish_reply(ui: &mut FretTester, path: &str, value: UiValue) {
    write(&mut ui.store, path, value);
    // Publish the host snapshot, then drain the local completion it queues.
    pump(ui);
    pump(ui);
}

fn label(ui: &FretTester, role: Role, label: &str) -> NodeId {
    only(ui, Finder::Role(role).and(Finder::Label(label)))
}

fn descendants(tree: &UiTree, root: NodeId) -> Vec<NodeId> {
    let mut pending = vec![root];
    let mut nodes = Vec::new();
    while let Some(node) = pending.pop() {
        nodes.push(node);
        pending.extend(tree.children(node).iter().rev().copied());
    }
    nodes
}

fn text_leaf(ui: &FretTester, root: NodeId, value: &str) -> NodeId {
    descendants(&ui.tree, root)
        .into_iter()
        .find(|&node| {
            ui.tree.is_painted(node)
                && ui
                    .tree
                    .text_content(node)
                    .is_some_and(|text| text.as_str() == value)
        })
        .unwrap_or_else(|| panic!("missing text {value:?}"))
}

fn contains_text(ui: &FretTester, value: &str) -> bool {
    descendants(&ui.tree, ui.root()).into_iter().any(|node| {
        ui.tree.is_painted(node)
            && ui
                .tree
                .text_content(node)
                .is_some_and(|text| text.as_str() == value)
    })
}

fn painted_text(ui: &FretTester) -> Vec<&str> {
    descendants(&ui.tree, ui.root())
        .into_iter()
        .filter(|&node| ui.tree.is_painted(node))
        .filter_map(|node| ui.tree.text_content(node).map(|text| text.as_str()))
        .collect()
}

fn layout_clean(ui: &mut FretTester, size: [f32; 2], scale: f32, context: &str) {
    let root = ui.root();
    let (tree, text) = ui.tree_and_text_cache();
    let failures = inspect_layout_in_viewport(
        LayoutInput {
            tree,
            root,
            source: None,
            text,
            text_scale: scale,
            policy: LayoutPolicy::Preview,
        },
        Rect::new(0.0, 0.0, size[0], size[1]),
    )
    .issues
    .into_iter()
    .map(|issue| {
        let path = std::iter::successors(Some(issue.node), |&node| tree.parent(node))
            .filter_map(|node| tree.key(node))
            .collect::<Vec<_>>();
        (
            issue.kind,
            path,
            tree.text_content(issue.node),
            issue.finding.measurements,
        )
    })
    .collect::<Vec<_>>();
    assert!(
        failures.is_empty(),
        "{context} {size:?} at {scale}x: {failures:?}"
    );
}

fn separate(a: Rect, b: Rect) {
    assert!(
        a.x + a.width <= b.x + 0.01
            || b.x + b.width <= a.x + 0.01
            || a.y + a.height <= b.y + 0.01
            || b.y + b.height <= a.y + 0.01,
        "overlapping siblings {a:?} and {b:?}"
    );
}

fn logical_end(rect: Rect, direction: Direction) -> f32 {
    if direction == Direction::Ltr {
        rect.x + rect.width
    } else {
        rect.x
    }
}

fn press(ui: &mut FretTester, key: KeyCode, modifiers: Modifiers) -> fret_core::InputResponse {
    let response = modified_key_down(ui, key.clone(), modifiers);
    ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(key, modifiers),
    });
    pump(ui);
    response
}

fn key(ui: &mut FretTester, key: KeyCode) -> fret_core::InputResponse {
    press(ui, key, Modifiers::default())
}

fn tab_to(ui: &mut FretTester, target: NodeId) {
    for _ in 0..18 {
        if ui.tree.focused() == Some(target) {
            return;
        }
        key(ui, KeyCode::Tab);
    }
    panic!(
        "could not tab to {target:?}, focused {:?}",
        ui.tree.focused()
    );
}

fn preedit(ui: &mut FretTester, text: &str) {
    ui.dispatch(InputEvent::ImePreedit {
        text: text.into(),
        selection_utf16: None,
    });
    pump(ui);
}

fn actions(ui: &mut FretTester, name: &str) -> Vec<UiValue> {
    ui.take_output()
        .actions
        .into_iter()
        .filter_map(|event| {
            let UiAction::Trigger {
                action, payload, ..
            } = event
            else {
                return None;
            };
            (ui.store.action_interner().resolve(action) == Some(name))
                .then(|| payload.unwrap_or(UiValue::Null))
        })
        .collect()
}

fn replace_text(ui: &mut FretTester, value: &str) {
    press(ui, KeyCode::Character("a".into()), Modifiers::PRIMARY);
    preedit(ui, value);
    let response = ui.dispatch(InputEvent::TextCommit(value.into()));
    assert!(response.consumed, "{response:?}");
    ui.pump(IME_HANDOFF).unwrap();
}

#[test]
fn composition_geometry_wraps_and_mirrors_at_every_scale() {
    let module = package_fixtures::compile(PATTERNS, standard_tags());
    for scale in SCALES {
        for direction in DIRECTIONS {
            let mut narrow_heights = None;
            for width in [380, 1440] {
                let size = [width, 1920];
                let mut ui = SceneBuilder::from_compiled(module.clone(), size)
                    .store(pattern_store())
                    .font_scale(scale)
                    .direction(direction)
                    .mount();
                layout_clean(
                    &mut ui,
                    size.map(|n| n as f32),
                    scale,
                    &format!("patterns {direction:?}"),
                );
                let page = keyed(&ui, "page");
                let title = required_bounds(&ui, text_leaf(&ui, page, GERMAN));
                let description = required_bounds(&ui, text_leaf(&ui, page, CJK));
                let publish = required_bounds(&ui, label(&ui, Role::Button, "Publish"));
                let setting = keyed(&ui, "setting");
                let helper = required_bounds(&ui, text_leaf(&ui, setting, CJK));
                separate(title, description);
                separate(description, publish);
                if width == 380 {
                    narrow_heights = Some((title.height, helper.height));
                    assert!(
                        publish.y >= description.y + description.height,
                        "{direction:?} at {scale}x: {description:?}, {publish:?}"
                    );
                } else {
                    let (narrow_title, narrow_helper) = narrow_heights.unwrap();
                    assert!(narrow_title > title.height, "German title at {scale}x");
                    assert!(narrow_helper > helper.height, "CJK helper at {scale}x");
                }
                let leading = required_bounds(&ui, keyed(&ui, "leading"));
                let copy = required_bounds(&ui, text_leaf(&ui, setting, GERMAN));
                let trailing = required_bounds(&ui, label(&ui, Role::Switch, "Enable"));
                let next = required_bounds(&ui, label(&ui, Role::Switch, "Show"));
                separate(leading, copy);
                separate(copy, trailing);
                assert!(
                    (logical_end(trailing, direction) - logical_end(next, direction)).abs() < 0.1
                );
                assert_eq!(leading.x < trailing.x, direction == Direction::Ltr);
                let row = keyed(&ui, "report");
                separate(
                    required_bounds(&ui, text_leaf(&ui, row, GERMAN)),
                    required_bounds(&ui, label(&ui, Role::Button, "Inspect")),
                );
                let bar = keyed(&ui, "actions");
                let metadata = required_bounds(&ui, text_leaf(&ui, bar, CJK));
                let back = required_bounds(&ui, label(&ui, Role::Button, "Back"));
                let finish = required_bounds(&ui, label(&ui, Role::Button, "Finish"));
                separate(metadata, back);
                separate(metadata, finish);
                separate(back, finish);
            }
        }
    }
}

#[test]
fn settings_row_wraps_a_wide_control_without_collapsing_the_label_at_2x() {
    const SOURCE: &str = r#"@fret(1)
import { SettingsRow, Button } from "@fret_ui/app"
export component Story() {
    col(w: 100%, pad: 12dp) {
        SettingsRow(label: "Render quality", description: "Sets the sampling budget.", key: "settings") {
            Button(label: "High quality", w: 320dp, block: true)
        }
    }
}
"#;
    let module = package_fixtures::compile(SOURCE, standard_tags());
    for direction in DIRECTIONS {
        let size = [380.0, 260.0];
        let mut ui = mount_story(module.clone(), size, 2.0, direction, DataStore::new(), None);
        let row = keyed(&ui, "settings");
        let caption = required_bounds(&ui, text_leaf(&ui, row, "Render quality"));
        let trailing = required_bounds(&ui, label(&ui, Role::Button, "High quality"));
        assert_eq!(ui.scale_factor(), 2.0);
        assert!(
            caption.width >= 128.0 && caption.height > 0.0,
            "{direction:?}: {caption:?}"
        );
        assert!(trailing.width >= 320.0 && trailing.y >= caption.y + caption.height);
        separate(caption, trailing);
        layout_clean(
            &mut ui,
            size,
            2.0,
            "Settings row with wide trailing control",
        );
    }
}

#[test]
fn list_row_separates_keyboard_and_pointer_activation_from_accessories() {
    let mut ui = SceneBuilder::new(PATTERNS, [900, 1280])
        .store(pattern_store())
        .mount();
    let row = label(&ui, Role::Button, "Open report");
    let accessory = label(&ui, Role::Button, "Inspect");
    let disabled = label(&ui, Role::Button, "Offline report");
    tab_to(&mut ui, row);
    assert!(
        ui.tree
            .pseudo_state(row)
            .contains(PseudoState::FOCUS_VISIBLE)
    );
    key(&mut ui, KeyCode::Enter);
    assert_eq!(actions(&mut ui, "pattern.activate").len(), 1);
    key(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(accessory));
    key(&mut ui, KeyCode::Space);
    assert_eq!(actions(&mut ui, "pattern.inspect").len(), 1);
    press(
        &mut ui,
        KeyCode::Tab,
        Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    assert_eq!(ui.tree.focused(), Some(row));
    let bounds = required_bounds(&ui, row);
    let point = [bounds.x + 8.0, bounds.y + bounds.height / 2.0];
    assert_eq!(
        ui.tree.hit_test(ui.root(), point),
        Some(row),
        "row bounds {bounds:?}, root {:?}",
        required_bounds(&ui, ui.root()),
    );
    ui.dispatch(PointerPhase::Move([8.0, 0.0]).at(PointerId::Mouse, point));
    pump(&mut ui);
    assert!(ui.tree.pseudo_state(row).contains(PseudoState::HOVERED));
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, point));
    assert!(ui.tree.pseudo_state(row).contains(PseudoState::ACTIVE));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point));
    pump(&mut ui);
    assert_eq!(actions(&mut ui, "pattern.activate").len(), 1);
    assert!(
        ui.tree
            .pseudo_state(disabled)
            .contains(PseudoState::DISABLED)
    );
}

#[test]
fn flagship_layouts_hold_at_every_scale_in_both_directions() {
    for (uri, workbench, declared) in [
        (EXPORT, "export_workbench", [720.0, 760.0]),
        (PREFERENCES, "preferences_workbench", [720.0, 740.0]),
        (LIBRARY, "library_workbench", [960.0, 640.0]),
    ] {
        let module = story(uri);
        for scale in SCALES {
            for direction in DIRECTIONS {
                for size in [declared, [380.0, declared[1]]] {
                    let mut ui = mount_story(
                        module.clone(),
                        size,
                        scale,
                        direction,
                        DataStore::new(),
                        None,
                    );
                    assert_eq!(ui.scale_factor(), scale);
                    let bounds = required_bounds(&ui, keyed(&ui, workbench));
                    assert_eq!([bounds.width, bounds.height], size, "{uri}/{direction:?}");
                    if uri == LIBRARY && size[0] == 380.0 {
                        let list = required_bounds(&ui, keyed(&ui, "library_list"));
                        let field =
                            required_bounds(&ui, label(&ui, Role::TextInput, "Display name"));
                        assert!(
                            list.y + list.height <= field.y,
                            "{direction:?}: {list:?} and {field:?}"
                        );
                    }
                    layout_clean(&mut ui, size, scale, &format!("{uri} {direction:?}"));
                    fret_test::check_a11y_invariants(&ui.snapshot()).unwrap();
                }
            }
        }
    }
}

fn export_update(attempt: i64, progress: f64, complete: bool, error: &str) -> UiValue {
    record([
        ("attempt", attempt.into()),
        ("progress", progress.into()),
        ("complete", complete.into()),
        ("error", error.into()),
    ])
}

#[test]
fn export_keeps_its_draft_through_ime_validation_failure_and_retry() {
    let module = story(EXPORT);
    for direction in DIRECTIONS {
        replay_export_replies(module.clone(), direction);
    }
}

fn replay_export_replies(module: Arc<CompiledModule>, direction: Direction) {
    let mut store = DataStore::new();
    write(
        &mut store,
        "export_preview.update",
        export_update(0, 0.0, false, ""),
    );
    let mut ui = mount_story(module, [700.0, 850.0], 1.0, direction, store, None);
    let editor = label(&ui, Role::TextInput, "File name");
    tab_to(&mut ui, editor);
    preedit(&mut ui, "書き出し");
    key(&mut ui, KeyCode::Enter);
    assert!(actions(&mut ui, "export_preview.export").is_empty());
    key(&mut ui, KeyCode::Escape);
    ui.pump(IME_HANDOFF).unwrap();
    press(&mut ui, KeyCode::Character("a".into()), Modifiers::PRIMARY);
    key(&mut ui, KeyCode::Backspace);
    key(&mut ui, KeyCode::Enter);
    assert!(actions(&mut ui, "export_preview.export").is_empty());
    assert!(contains_text(&ui, "Enter a file name."));
    assert!(!contains_text(
        &ui,
        "The format determines the file extension."
    ));
    replace_text(&mut ui, "Atlas proof");
    let png = label(&ui, Role::RadioButton, "PNG");
    tab_to(&mut ui, png);
    let next = if direction == Direction::Ltr {
        NavDirection::Right
    } else {
        NavDirection::Left
    };
    key(&mut ui, KeyCode::Arrow(next));
    assert_eq!(
        ui.tree.focused(),
        Some(label(&ui, Role::RadioButton, "JPEG"))
    );
    let quality = label(&ui, Role::Slider, "Quality");
    tab_to(&mut ui, quality);
    key(&mut ui, KeyCode::Arrow(next));
    assert!(contains_text(&ui, "86%"));
    assert!(
        contains_text(&ui, "Atlas proof.jpeg"),
        "editor: {:?}, JPEG: {:?}, footer: {:?}",
        ui.tree.text_edit(editor).map(|edit| edit.draft()),
        ui.tree.pseudo_state(label(&ui, Role::RadioButton, "JPEG")),
        painted_text(&ui),
    );
    let export = label(&ui, Role::Button, "Export image");
    tab_to(&mut ui, export);
    key(&mut ui, KeyCode::Enter);
    let export_request = |attempt| {
        record([
            ("attempt", UiValue::I64(attempt)),
            ("filename", "Atlas proof".into()),
            ("format", "jpeg".into()),
            ("quality", 86.0.into()),
            ("alpha", false.into()),
            ("profile", true.into()),
        ])
    };
    assert_eq!(
        actions(&mut ui, "export_preview.export"),
        vec![export_request(1)]
    );
    publish_reply(
        &mut ui,
        "export_preview.update",
        export_update(1, 42.0, false, ""),
    );
    assert!(contains_text(&ui, "42%"));
    for progress in [17.0, 42.0] {
        publish_reply(
            &mut ui,
            "export_preview.update",
            export_update(1, progress, false, ""),
        );
        assert!(contains_text(&ui, "42%"));
    }
    publish_reply(
        &mut ui,
        "export_preview.update",
        export_update(1, 42.0, false, "The export disk is full."),
    );
    assert!(contains_text(&ui, "The export disk is full."));
    assert!(contains_text(&ui, "Atlas proof.jpeg"));
    assert!(contains_text(&ui, "86%"));
    for late in [
        export_update(0, 100.0, true, ""),
        export_update(1, 42.0, false, "The export disk is full."),
        export_update(1, 60.0, false, ""),
    ] {
        write(&mut ui.store, "export_preview.update", late);
        pump(&mut ui);
        assert!(contains_text(&ui, "The export disk is full."));
        assert!(!contains_text(&ui, "Exporting…"));
    }
    let retry = label(&ui, Role::Button, "Retry export");
    tab_to(&mut ui, retry);
    key(&mut ui, KeyCode::Enter);
    assert_eq!(
        actions(&mut ui, "export_preview.export"),
        vec![export_request(2)]
    );
    assert!(!contains_text(&ui, "The export disk is full."));
    write(
        &mut ui.store,
        "export_preview.update",
        export_update(1, 100.0, true, ""),
    );
    pump(&mut ui);
    assert!(!contains_text(&ui, "Export complete"));
    publish_reply(
        &mut ui,
        "export_preview.update",
        export_update(2, 100.0, true, ""),
    );
    assert!(contains_text(&ui, "Export complete"));
    for late in [
        export_update(1, 99.0, false, ""),
        export_update(2, 100.0, true, ""),
        export_update(2, 90.0, false, "Duplicate failure"),
    ] {
        write(&mut ui.store, "export_preview.update", late);
        pump(&mut ui);
        assert!(contains_text(&ui, "Export complete"));
        assert!(!contains_text(&ui, "Duplicate failure"));
    }
    let export = label(&ui, Role::Button, "Export image");
    tab_to(&mut ui, export);
    key(&mut ui, KeyCode::Enter);
    assert_eq!(
        actions(&mut ui, "export_preview.export"),
        vec![export_request(3)]
    );
    let cancel = label(&ui, Role::Button, "Cancel");
    ui.click(
        &Finder::Role(Role::Button).and(Finder::Label("Cancel")),
        true,
    )
    .unwrap();
    pump(&mut ui);
    assert_eq!(
        actions(&mut ui, "export_preview.cancel"),
        vec![record([("attempt", 3_i64.into())])],
        "{direction:?}: {cancel:?}; {:?}",
        painted_text(&ui)
    );
    for late in [
        export_update(3, 50.0, false, ""),
        export_update(3, 100.0, true, ""),
    ] {
        write(&mut ui.store, "export_preview.update", late);
        pump(&mut ui);
        assert!(!contains_text(&ui, "Export complete"));
        assert!(!contains_text(&ui, "Exporting…"));
    }
}

#[test]
fn export_transparency_preserves_the_png_preference_and_projects_jpeg_disabled() {
    let module = story(EXPORT);
    for direction in DIRECTIONS {
        let mut store = DataStore::new();
        write(
            &mut store,
            "export_preview.update",
            export_update(0, 0.0, false, ""),
        );
        let mut ui = mount_story(module.clone(), [380.0, 960.0], 2.0, direction, store, None);
        let transparent = label(&ui, Role::Switch, "Transparent");
        for (caption, extension, checked, disabled) in [
            ("PNG", "png", true, false),
            ("JPEG", "jpeg", false, true),
            ("PNG", "png", true, false),
        ] {
            ui.click(
                &Finder::Role(Role::RadioButton).and(Finder::Label(caption)),
                true,
            )
            .unwrap();
            pump(&mut ui);
            let option = label(&ui, Role::RadioButton, caption);
            assert!(
                ui.tree.pseudo_state(option).contains(PseudoState::CHECKED),
                "{direction:?}/{caption}"
            );
            let state = ui.tree.pseudo_state(transparent);
            assert_eq!(
                state.contains(PseudoState::CHECKED),
                checked,
                "{direction:?}/{caption}"
            );
            assert_eq!(
                state.contains(PseudoState::DISABLED),
                disabled,
                "{direction:?}/{caption}"
            );
            let export = label(&ui, Role::Button, "Export image");
            tab_to(&mut ui, export);
            key(&mut ui, KeyCode::Enter);
            let [payload] = actions(&mut ui, "export_preview.export")
                .try_into()
                .unwrap();
            let UiValue::Object(payload) = payload else {
                panic!("expected export payload");
            };
            assert_eq!(payload.get("format"), Some(&extension.into()));
            assert_eq!(payload.get("alpha"), Some(&checked.into()));
            let cancel = label(&ui, Role::Button, "Cancel");
            tab_to(&mut ui, cancel);
            key(&mut ui, KeyCode::Enter);
            ui.pump_until_settled().unwrap();
            assert_eq!(actions(&mut ui, "export_preview.cancel").len(), 1);
            assert!(!contains_text(&ui, "Exporting…"));
        }
    }
}

fn preferences(density: u64, palette: u64, autosave: bool, restore: bool) -> UiValue {
    UiValue::from(vec![
        density.into(),
        palette.into(),
        autosave.into(),
        restore.into(),
    ])
}

fn preference_proposal(action: UiAction, draft: fret_core::PathId) -> UiValue {
    let UiAction::SetPath {
        path,
        mode: EditMode::Absolute(value),
        phase: fret_core::EditPhase::Commit,
        ..
    } = action
    else {
        panic!("expected the preference draft, got {action:?}");
    };
    assert_eq!(path, draft);
    value
}

fn accept_preferences(ui: &mut FretTester, path: &str, proposal: UiValue, expected: UiValue) {
    let draft = ui.store.find_path("preferences.draft").unwrap();
    let target = ui.store.find_path(path).unwrap();
    let actions = ui.take_output().actions;
    assert_eq!(actions.len(), 1, "{actions:?}");
    let value = preference_proposal(actions.into_iter().next().unwrap(), target);
    assert_eq!(value, proposal);
    assert!(ui.store.set(draft, expected));
    pump(ui);
}

fn focus_cycle(ui: &mut FretTester) -> Vec<NodeId> {
    let start = ui.tree.focused().unwrap();
    let mut order = vec![start];
    for _ in 0..18 {
        key(ui, KeyCode::Tab);
        let next = ui.tree.focused().unwrap();
        if next == start {
            return order;
        }
        if order.last() == Some(&next) {
            for &previous in order[..order.len() - 1].iter().rev() {
                press(
                    ui,
                    KeyCode::Tab,
                    Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                );
                assert_eq!(ui.tree.focused(), Some(previous));
            }
            return order;
        }
        assert!(
            !order.contains(&next),
            "focus stalled before returning to {start:?}"
        );
        order.push(next);
    }
    panic!("focus cycle did not close: {order:?}");
}

#[test]
fn default_density_matches_explicit_regular_geometry_and_focus_order() {
    let source = PATTERNS.replace("@theme(apply: app::regular)", "");
    let default = package_fixtures::compile(&source, standard_tags());
    let regular = package_fixtures::compile(PATTERNS, standard_tags());
    for direction in DIRECTIONS {
        for scale in [1.0, 2.0] {
            let [mut default, mut regular] = [default.clone(), regular.clone()].map(|module| {
                SceneBuilder::from_compiled(module, [380, 1600])
                    .direction(direction)
                    .font_scale(scale)
                    .store(pattern_store())
                    .mount()
            });
            let geometry = |ui: &FretTester| {
                descendants(&ui.tree, ui.root())
                    .into_iter()
                    .map(|node| (node, ui.tree.parent(node), ui.tree.bounds(node)))
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                geometry(&default),
                geometry(&regular),
                "{direction:?}/{scale}x"
            );
            for ui in [&mut default, &mut regular] {
                let first = label(ui, Role::Button, "Review");
                tab_to(ui, first);
            }
            assert_eq!(focus_cycle(&mut default), focus_cycle(&mut regular));
        }
    }
}

#[test]
fn densities_preserve_nodes_values_and_keyboard_order() {
    let mut store = DataStore::new();
    write(
        &mut store,
        "preferences.draft",
        preferences(2, 2, false, true),
    );
    let mut ui = mount_story(
        story(PREFERENCES),
        [720.0, 850.0],
        1.0,
        Direction::Ltr,
        store,
        None,
    );
    let dark = label(&ui, Role::RadioButton, "Dark");
    tab_to(&mut ui, dark);
    let nodes = descendants(&ui.tree, ui.root());
    let density_group = label(&ui, Role::RadioGroup, "Density");
    let focus_order = |ui: &mut FretTester, density| {
        let order = focus_cycle(ui);
        let selected = label(ui, Role::RadioButton, density);
        assert!(order.contains(&selected));
        order
            .into_iter()
            .map(|node| {
                if node == selected {
                    density_group
                } else {
                    node
                }
            })
            .collect::<Vec<_>>()
    };
    let order = focus_order(&mut ui, "Regular");
    let switch = label(&ui, Role::Switch, "Auto-save");
    let baseline = required_bounds(&ui, switch).height;
    for (density, name, comparison) in [
        (1, "Compact", std::cmp::Ordering::Less),
        (3, "Comfortable", std::cmp::Ordering::Greater),
    ] {
        write(
            &mut ui.store,
            "preferences.draft",
            preferences(density, 2, false, true),
        );
        pump(&mut ui);
        assert_eq!(descendants(&ui.tree, ui.root()), nodes);
        assert_eq!(ui.tree.focused(), Some(dark));
        assert_eq!(focus_order(&mut ui, name), order);
        assert_eq!(
            required_bounds(&ui, switch).height.total_cmp(&baseline),
            comparison
        );
        assert!(!ui.tree.pseudo_state(switch).contains(PseudoState::CHECKED));
    }
    let comfortable = label(&ui, Role::RadioButton, "Comfortable");
    tab_to(&mut ui, comfortable);
    key(&mut ui, KeyCode::Arrow(NavDirection::Left));
    accept_preferences(
        &mut ui,
        "preferences.draft.density",
        2u64.into(),
        preferences(2, 2, false, true),
    );
    tab_to(&mut ui, switch);
    key(&mut ui, KeyCode::Space);
    accept_preferences(
        &mut ui,
        "preferences.draft.autosave",
        true.into(),
        preferences(2, 2, true, true),
    );
    let reset = label(&ui, Role::Button, "Reset");
    tab_to(&mut ui, reset);
    key(&mut ui, KeyCode::Enter);
    let defaults = preferences(2, 1, true, true);
    accept_preferences(&mut ui, "preferences.draft", defaults.clone(), defaults);
}

#[test]
fn preferences_share_publication_and_rollback_between_two_windows() {
    let module = story(PREFERENCES);
    let mut store = DataStore::new();
    let saved = preferences(1, 1, true, false);
    write(&mut store, "preferences.saved", saved.clone());
    write(&mut store, "preferences.draft", saved.clone());
    let [mut left, mut right] = [UiTree::new(), UiTree::new()];
    let [mut first, mut second] = [&mut left, &mut right].map(|tree| {
        module
            .mount(
                tree,
                &mut store,
                "Story",
                MountOptions {
                    track_changes: true,
                    ..MountOptions::default()
                },
            )
            .unwrap()
    });
    let [mut left_base, mut right_base] =
        [(&mut left, &first), (&mut right, &second)].map(|(tree, mount)| {
            let mut base = fret_base::BaseRuntime::default();
            base.attach(tree, &mut store, mount).unwrap();
            base
        });
    let draft_path = store.find_path("preferences.draft").unwrap();
    let activate = |tree: &mut UiTree,
                    store: &mut DataStore,
                    base: &mut fret_base::BaseRuntime,
                    root,
                    caption| {
        let target = descendants(tree, root)
            .into_iter()
            .find(|&node| {
                tree.semantic_node(node)
                    .is_some_and(|sem| sem.label.as_deref() == Some(caption))
            })
            .unwrap();
        let request = fret_core::semantics::SemanticActionRequest::new(
            tree,
            target,
            fret_core::semantics::SemanticsActions::ACTIVATE,
            None,
        );
        assert!(
            base.dispatch_semantic_detailed(tree, store, root, fret_core::SeatId::PRIMARY, request)
                .handled
        );
    };
    activate(
        &mut left,
        &mut store,
        &mut left_base,
        first.root(),
        "Auto-save",
    );
    activate(
        &mut right,
        &mut store,
        &mut right_base,
        second.root(),
        "Comfortable",
    );
    let edited = store
        .publish_frames([(&mut left, [&mut first]), (&mut right, [&mut second])])
        .unwrap();
    assert_eq!(edited[0].id, edited[1].id);
    assert_eq!(store.get(draft_path), Some(&saved));
    let UiValue::List(snapshot) = &saved else {
        panic!("expected preferences record");
    };
    let mut merged = snapshot.to_vec();
    for (batch, field, index, expected) in [
        (0, "preferences.draft.autosave", 2, false.into()),
        (1, "preferences.draft.density", 0, 3u64.into()),
    ] {
        let path = store.find_path(field).unwrap();
        let [intent] = edited[batch].actions.as_slice() else {
            panic!("expected one field edit");
        };
        let value = preference_proposal(intent.action.clone(), path);
        assert_eq!(value, expected);
        merged[index] = value;
    }
    let pending = UiValue::from(merged);
    assert_eq!(pending, preferences(3, 1, false, false));
    store.enable_ingress().submit(draft_path, pending.clone());
    let batches = store
        .publish_frames([(&mut left, [&mut first]), (&mut right, [&mut second])])
        .unwrap();
    assert_eq!(batches[0].id, batches[1].id);
    let assert_preferences = |tree: &UiTree, root, status, autosave_checked| {
        let nodes = descendants(tree, root);
        assert!(nodes.iter().any(|&node| {
            tree.text_content(node)
                .is_some_and(|text| text.as_str() == status)
        }));
        let autosave = nodes
            .into_iter()
            .find(|&node| {
                tree.semantic_node(node).is_some_and(|semantic| {
                    semantic.role == Role::Switch && semantic.label.as_deref() == Some("Auto-save")
                })
            })
            .unwrap();
        assert_eq!(
            tree.pseudo_state(autosave).contains(PseudoState::CHECKED),
            autosave_checked
        );
    };
    for (tree, mount, base) in [
        (&mut left, &first, &mut left_base),
        (&mut right, &second, &mut right_base),
    ] {
        let delta = mount.take_delta(&mut store);
        base.reconcile(tree, &mut store, mount, &delta);
        assert_preferences(tree, mount.root(), "Uncommitted preferences", false);
        let comfortable = descendants(tree, mount.root())
            .into_iter()
            .find(|&node| {
                tree.semantic_node(node).is_some_and(|sem| {
                    sem.role == Role::RadioButton && sem.label.as_deref() == Some("Comfortable")
                })
            })
            .unwrap();
        assert!(
            tree.pseudo_state(comfortable)
                .contains(PseudoState::CHECKED)
        );
    }
    assert_eq!(store.get(draft_path), Some(&pending));
    activate(&mut left, &mut store, &mut left_base, first.root(), "Reset");
    let [source, peer]: [_; 2] = store
        .publish_frames([(&mut left, [&mut first]), (&mut right, [&mut second])])
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(source.id, peer.id);
    assert!(peer.actions.is_empty());
    let [reset]: [_; 1] = source
        .into_actions()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let next = preference_proposal(reset, draft_path);
    assert_eq!(next, saved);
    store.enable_ingress().submit(draft_path, next);
    let batches = store
        .publish_frames([(&mut left, [&mut first]), (&mut right, [&mut second])])
        .unwrap();
    assert_eq!(batches[0].id, batches[1].id);
    assert_eq!(store.get(draft_path), Some(&saved));
    for (tree, mount, base) in [
        (&mut left, &first, &mut left_base),
        (&mut right, &second, &mut right_base),
    ] {
        let delta = mount.take_delta(&mut store);
        base.reconcile(tree, &mut store, mount, &delta);
        assert_preferences(tree, mount.root(), "Using saved preferences", true);
    }
}

const ITEM_COUNT: usize = 10_000;

#[derive(Debug)]
struct LibraryKeys(VirtualRevision);

impl VirtualKeyOracle for LibraryKeys {
    fn revision(&self) -> VirtualRevision {
        self.0
    }

    fn key_at(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        index: usize,
    ) -> Result<Option<ValueKey>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        Ok((index < ITEM_COUNT).then(|| ValueKey::U64(index as u64 + 1)))
    }

    fn index_of(
        &self,
        revision: VirtualRevision,
        axis: VirtualAxis,
        key: &ValueKey,
    ) -> Result<Option<usize>, VirtualAdapterError> {
        assert_eq!((revision, axis), (self.0, VirtualAxis::Row));
        Ok(match key {
            ValueKey::U64(id) if (1..=ITEM_COUNT as u64).contains(id) => Some(*id as usize - 1),
            _ => None,
        })
    }
}

fn asset_item(id: u64, title: &str) -> UiValue {
    record([
        ("id", id.into()),
        ("title", title.into()),
        ("kind", "Image".into()),
        ("subtitle", "Brand assets".into()),
    ])
}

fn save_reply(attempt: i64, id: u64, error: &str) -> UiValue {
    record([
        ("attempt", attempt.into()),
        ("id", id.into()),
        ("error", error.into()),
    ])
}

fn asset_window(revision: u64, visible: Range<usize>, row_extent: f32) -> VirtualWindowSnapshot {
    let revision = VirtualRevision {
        generation: 1,
        revision,
    };
    let admitted = visible.start.saturating_sub(3)..(visible.end + 3).min(ITEM_COUNT);
    let items = admitted.map(|row| VirtualWindowItem {
        row,
        column: None,
        value: asset_item(row as u64 + 1, &format!("Preview {}", row + 1)),
        fields: vec![],
    });
    VirtualWindowSnapshot::new(
        revision,
        Arc::new(LibraryKeys(revision)),
        VirtualAxisWindow {
            count: ITEM_COUNT,
            visible,
            sticky: vec![],
            pinned: vec![],
            sizes: VirtualAxisSize::Fixed(row_extent),
        },
        None,
        items,
    )
    .unwrap()
}

#[test]
fn list_detail_realizes_a_bounded_keyed_window_and_recycles_it() {
    let module = story(LIBRARY);
    for direction in DIRECTIONS {
        replay_library_windows(module.clone(), direction);
    }
}

fn replay_library_windows(module: Arc<CompiledModule>, direction: Direction) {
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("list_detail.items", asset_window(1, 0..8, 136.0))
        .unwrap();
    let mut store = DataStore::new();
    write(&mut store, "list_detail.selection", 1u64.into());
    let mut ui = mount_story(
        module,
        [380.0, 850.0],
        2.0,
        direction,
        store,
        Some(adapters),
    );
    let list = keyed(&ui, "library_list");
    let realized = |ui: &FretTester| descendants(&ui.tree, list).len();
    assert!(realized(&ui) < 150);
    let first = label(&ui, Role::Option, "Preview 1");
    let second = label(&ui, Role::Option, "Preview 2");
    ui.click(&Finder::Id(second), true).unwrap();
    pump(&mut ui);
    accept_selection(&mut ui, 2);
    assert!(ui.tree.pseudo_state(second).contains(PseudoState::SELECTED));
    // Publish the final window after the viewport reaches its range.
    let view = keyed(&ui, "library_rows");
    let bottom = ui.tree.scroll_limit(view)[1];
    assert!(bottom > 0.0 && ui.tree.set_scroll_offset(view, [0.0, bottom]));
    pump(&mut ui);
    ui.with_mount(|_, _, _, mount| {
        mount
            .stage_virtual_adapter("list_detail.items", asset_window(2, 9988..10_000, 136.0))
            .unwrap()
    })
    .unwrap();
    ui.pump_until_settled().unwrap();
    assert!(realized(&ui) < 200);
    assert!(
        ui.snapshot()
            .nodes
            .iter()
            .all(|node| node.id != first || node.semantics.label.as_deref() != Some("Preview 1"))
    );
    let last = label(&ui, Role::Option, "Preview 10000");
    assert_ne!(last, list);
    tab_to(&mut ui, list);
    key(&mut ui, KeyCode::End);
    key(&mut ui, KeyCode::Enter);
    accept_selection(&mut ui, ITEM_COUNT as u64);
    assert!(ui.tree.pseudo_state(last).contains(PseudoState::SELECTED));
    assert!(contains_text(&ui, "Preview 10000"));
    assert_eq!(
        ui.tree
            .text_edit(label(&ui, Role::TextInput, "Display name"))
            .unwrap()
            .draft(),
        "Preview 10000"
    );
}

fn accept_selection(ui: &mut FretTester, id: u64) {
    let selection = ui.store.find_path("list_detail.selection").unwrap();
    let proposals = ui.take_output().actions;
    let commit = proposals
        .iter()
        .find(|proposal| {
            matches!(proposal, UiAction::SetPath {
        path, mode: EditMode::Absolute(UiValue::U64(key)), phase: fret_core::EditPhase::Commit, ..
    } if *path == selection && *key == id)
        })
        .unwrap_or_else(|| panic!("no proposal for {id}: {proposals:?}"));
    assert!(ui.store.set(selection, id.into()));
    write(
        &mut ui.store,
        "list_detail.active_item",
        asset_item(id, &format!("Preview {id}")),
    );
    assert!(ui.acknowledge_base_write(
        commit,
        fret_base::WriteOutcome::Accepted {
            canonical: id.into(),
            revision: ui.store.revision(selection).unwrap(),
        }
    ));
    pump(ui);
}

#[test]
fn list_detail_ime_does_not_search_or_save_until_committed_and_save_can_retry() {
    let module = story(LIBRARY);
    for direction in DIRECTIONS {
        replay_library_replies(module.clone(), direction);
    }
}

fn replay_library_replies(module: Arc<CompiledModule>, direction: Direction) {
    let mut adapters = VirtualAdapters::default();
    adapters
        .insert("list_detail.items", asset_window(1, 0..8, 68.0))
        .unwrap();
    let mut store = DataStore::new();
    write(&mut store, "list_detail.selection", 1u64.into());
    write(
        &mut store,
        "list_detail.active_item",
        asset_item(1, "Preview 1"),
    );
    let mut ui = mount_story(
        module,
        [900.0, 850.0],
        1.0,
        direction,
        store,
        Some(adapters),
    );
    let search = label(&ui, Role::SearchBox, "Search library");
    tab_to(&mut ui, search);
    preedit(&mut ui, "資料");
    key(&mut ui, KeyCode::Enter);
    assert!(actions(&mut ui, "list_detail.search").is_empty());
    assert!(ui.dispatch(InputEvent::TextCommit("資料".into())).consumed);
    pump(&mut ui);
    assert!(actions(&mut ui, "list_detail.search").is_empty());
    ui.pump(IME_HANDOFF).unwrap();
    key(&mut ui, KeyCode::Enter);
    assert_eq!(
        actions(&mut ui, "list_detail.search"),
        vec![record([("query", "資料".into())])],
    );
    let editor = label(&ui, Role::TextInput, "Display name");
    tab_to(&mut ui, editor);
    replace_text(&mut ui, "Final proof");
    preedit(&mut ui, "編集");
    key(&mut ui, KeyCode::Enter);
    assert!(actions(&mut ui, "list_detail.save").is_empty());
    key(&mut ui, KeyCode::Escape);
    ui.pump(IME_HANDOFF).unwrap();
    key(&mut ui, KeyCode::Enter);
    assert_eq!(
        actions(&mut ui, "list_detail.save"),
        vec![record([
            ("attempt", 1_i64.into()),
            ("id", 1_u64.into()),
            ("title", "Final proof".into()),
        ])]
    );
    assert!(contains_text(&ui, "Saving…"), "{:?}", painted_text(&ui));
    publish_reply(
        &mut ui,
        "list_detail.save_reply",
        save_reply(1, 1, "The library is offline."),
    );
    assert!(
        contains_text(&ui, "The library is offline."),
        "{:?}",
        painted_text(&ui),
    );
    for late in [
        save_reply(0, 1, ""),
        save_reply(1, 1, "The library is offline."),
        save_reply(1, 2, "Other asset"),
    ] {
        publish_reply(&mut ui, "list_detail.save_reply", late);
        assert!(contains_text(&ui, "The library is offline."));
        assert!(!contains_text(&ui, "Saving…"));
    }
    let retry = label(&ui, Role::Button, "Retry save");
    tab_to(&mut ui, retry);
    key(&mut ui, KeyCode::Space);
    assert_eq!(
        actions(&mut ui, "list_detail.save"),
        vec![record([
            ("attempt", 2_i64.into()),
            ("id", 1_u64.into()),
            ("title", "Final proof".into()),
        ])]
    );
    assert!(!contains_text(&ui, "The library is offline."));
    write(
        &mut ui.store,
        "list_detail.active_item",
        asset_item(1, "Final proof"),
    );
    publish_reply(&mut ui, "list_detail.save_reply", save_reply(2, 1, ""));
    assert!(contains_text(&ui, "All changes saved"));
    for late in [
        save_reply(1, 1, "Stale reply"),
        save_reply(2, 1, ""),
        save_reply(2, 1, "Stale reply"),
    ] {
        publish_reply(&mut ui, "list_detail.save_reply", late);
        assert!(contains_text(&ui, "All changes saved"));
        assert!(!contains_text(&ui, "Stale reply"));
        assert!(!contains_text(&ui, "Saving…"));
    }
    tab_to(&mut ui, editor);
    replace_text(&mut ui, "Discarded edit");
    let revert = label(&ui, Role::Button, "Revert");
    tab_to(&mut ui, revert);
    key(&mut ui, KeyCode::Enter);
    assert!(contains_text(&ui, "All changes saved"));
    assert!(actions(&mut ui, "list_detail.save").is_empty());

    tab_to(&mut ui, editor);
    replace_text(&mut ui, "Changed title");
    key(&mut ui, KeyCode::Enter);
    assert_eq!(actions(&mut ui, "list_detail.save").len(), 1);
    let cancel = label(&ui, Role::Button, "Cancel save");
    tab_to(&mut ui, cancel);
    key(&mut ui, KeyCode::Enter);
    ui.pump_until_settled().unwrap();
    assert_eq!(
        actions(&mut ui, "list_detail.cancel"),
        vec![record([("attempt", 3_i64.into()), ("id", 1u64.into())])]
    );
    publish_reply(
        &mut ui,
        "list_detail.save_reply",
        save_reply(3, 1, "Cancelled request failed"),
    );
    assert!(!contains_text(&ui, "Cancelled request failed"));
    assert!(contains_text(&ui, "Unsaved changes"));

    ui.click(&Finder::Label("Save").and(Finder::Role(Role::Button)), true)
        .unwrap();
    assert_eq!(actions(&mut ui, "list_detail.save").len(), 1);
    publish_reply(
        &mut ui,
        "list_detail.save_reply",
        save_reply(4, 2, "Wrong record"),
    );
    assert!(contains_text(&ui, "Saving…"));
    publish_reply(
        &mut ui,
        "list_detail.save_reply",
        save_reply(4, 1, "Title was rejected"),
    );
    assert!(contains_text(&ui, "Title was rejected"));
    ui.click(
        &Finder::Role(Role::TextInput).and(Finder::Label("Display name")),
        true,
    )
    .unwrap();
    replace_text(&mut ui, "Final proof");
    pump(&mut ui);
    assert!(contains_text(&ui, "All changes saved"));
    assert!(!contains_text(&ui, "Title was rejected"));
    replace_text(&mut ui, "Changed title");
    assert!(contains_text(&ui, "Unsaved changes"));
    assert!(!contains_text(&ui, "Title was rejected"));
}
