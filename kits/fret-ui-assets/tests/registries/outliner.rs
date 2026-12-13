use std::{sync::Arc, time::Duration};

use fret_core::{
    InputEvent, KeyCode, PseudoState, UiAction, UiTree,
    input::{PointerId, PointerPhase},
    semantics::SemanticsRole,
};
use fret_data::{DataStore, UiValue, patch::MountOptions};
use fret_test::FretTester;

use crate::{
    craft_harness::key_down as key,
    fixtures::{RegistryFixture, assert_trigger, keyed, mount_studio_component, tags},
    gallery::{CAMERA_KEY, SCENE_KEY, STUDIO_SIZE, gallery_data, mount_gallery, studio_workspace},
    palette::registry_palette,
    visual_qa,
};

pub(super) fn attach_outliner(ui: &mut FretTester) {
    let outline = keyed(ui, "outline");
    ui.with_mount(|tree, store, base, _| {
        let id = base.control(outline).unwrap();
        let rows: Vec<_> = store
            .get(store.find_path("gallery.outliner").unwrap())
            .and_then(UiValue::as_list)
            .unwrap()
            .iter()
            .map(|value| {
                let UiValue::Object(fields) = value else {
                    panic!("expected an outliner row")
                };
                let key = fields["id"].as_u64().unwrap();
                let mut row = fret_base::TreeRow::new_typed(key, fields["label"].as_str().unwrap());
                row.parent = fields["parent"].as_u64().map(Into::into);
                row.expanded = key == SCENE_KEY;
                row
            })
            .collect();
        base.set_tree_view_rows_by_key(tree, store, id, rows)
            .unwrap();
    })
    .unwrap();
}

pub(super) fn outliner(ui: &FretTester) -> &fret_base::TreeView {
    ui.base
        .tree_view(ui.base.control(keyed(ui, "outline")).unwrap())
        .unwrap()
}

#[test]
fn studio_outliner_prefers_its_own_namespaced_row_and_accepts_qualified_overrides() {
    let mut pack = RegistryFixture::read("studio");
    pack.replace(
        "custom_row.fret",
        r#"@fret(1)

export component OutlinerRow() {
    state row_key: String = ""
    state label: String = ""
    frame &custom_row(key: "custom_row") as part item {
        text &label(label, key: "label")
    }
}
"#
        .into(),
    );
    pack.replace(
        "fixture.fret",
        r#"@fret(1)

import "@fret_ui/studio/components/tree_outliner.fret" as studio

import "./custom_row.fret" as custom

extern selection: List<RowKey>

export component DefaultRow() {
    studio::TreeOutliner(selection: selection)
}

export component QualifiedRow() {
    studio::TreeOutliner(selection: selection, row_template: "custom::OutlinerRow")
}

export component TreeOutlinerRow() {
    state row_key: String = ""
    state label: String = ""
    frame &host_row() as part item {
        text &label(label, key: "label")
    }
}
"#
        .into(),
    );
    let module = pack.load("fixture.fret").compile(&tags()).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut base = fret_base::BaseRuntime::default();
    let key = "scene".into();
    let [first, second] = [
        (
            "DefaultRow",
            "First scene",
            "studio::TreeOutlinerPoolRow",
            "row",
        ),
        (
            "QualifiedRow",
            "Second scene",
            "custom::OutlinerRow",
            "custom_row",
        ),
    ]
    .map(|(entry, title, template, row_id)| {
        let mount = module
            .mount(
                &mut tree,
                &mut store,
                entry,
                MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
        base.attach(&mut tree, &mut store, &mount).unwrap();
        let outline = tree.find_by_key(mount.root(), "outline").unwrap();
        let authored = mount.active_prop(&store, outline, "row-template").unwrap();
        assert_eq!(
            mount.resolve_entry_template(outline, authored.as_str().unwrap()),
            Some(template),
            "{entry}: {authored:?}",
        );
        let id = base.control(outline).unwrap();
        base.set_tree_view_rows(
            &mut tree,
            &mut store,
            id,
            [fret_base::TreeRow::new("scene", title)],
        )
        .unwrap();
        let view = base.tree_view(id).unwrap();
        let row = view
            .row_node("scene")
            .unwrap_or_else(|| panic!("{entry} has no row"));
        assert_eq!(tree.key(row), Some(row_id));
        let row_mount = view.row_mount(&key).unwrap();
        let label = tree.find_by_key(row_mount.root(), "label").unwrap();
        assert!(Arc::ptr_eq(row_mount.module(), &module));
        assert_eq!(row_mount.presenting_surface(), mount.root());
        assert_eq!(
            tree.text_content(label).map(|text| text.as_str()),
            Some(title)
        );
        assert_eq!(
            tree.semantic_node(row).unwrap().role,
            SemanticsRole::TreeItem
        );
        let path = view.row_path(&key, "label").unwrap();
        (mount, row, path)
    });
    assert_ne!(first.1, second.1);
    assert_ne!(first.2, second.2);
    assert_eq!(
        store.get(first.2).and_then(UiValue::as_str),
        Some("First scene")
    );
    assert_eq!(
        store.get(second.2).and_then(UiValue::as_str),
        Some("Second scene")
    );
}

#[test]
fn studio_outliner_indentation_follows_the_theme_spacing() {
    let mut pack = RegistryFixture::read("studio");
    pack.replace(
        "indentation.fret",
        r#"@fret(1)

import { studio_dark } from "@fret_ui/studio/themes/dark.fret"

import { TreeOutliner } from "@fret_ui/studio/components/tree_outliner.fret"

export component Fixture() {
    TreeOutliner(label: "Scene objects", view_height: 96px) @theme(apply: studio_dark)
}
"#
        .into(),
    );
    let mut tester = mount_gallery(pack.load("indentation.fret"), STUDIO_SIZE, false);
    let indent = |tester: &FretTester| {
        let [root, child] = [SCENE_KEY, CAMERA_KEY].map(|key| {
            let row = outliner(tester).row_node_by_key(&key.into()).unwrap();
            let label = tester.tree.find_by_key(row, "label").unwrap();
            tester.tree.visual_bounds(label).unwrap().x
        });
        child - root
    };
    assert_eq!(indent(&tester), 16.0);
    let theme = "themes/dark.fret";
    let source = std::str::from_utf8(&pack.assets[theme].0).unwrap();
    let spacing = "xl: Length = 12px";
    assert!(source.contains(spacing));
    pack.replace(theme, source.replace(spacing, "xl: Length = 19px"));
    tester.reload(pack.load("indentation.fret")).unwrap();
    tester.pump(Duration::ZERO).unwrap();
    assert_eq!(indent(&tester), 23.0);
}

#[test]
fn studio_outliner_applies_hover_styles_to_resident_rows() {
    let mut pack = RegistryFixture::read("studio");
    let mut tester = mount_gallery(studio_workspace(&mut pack, "dark"), STUDIO_SIZE, false);
    let paint = registry_palette("studio", "dark");
    let [normal, selected] =
        [SCENE_KEY, CAMERA_KEY].map(|key| outliner(&tester).row_node_by_key(&key.into()).unwrap());
    let motion = |tester: &mut FretTester, point| {
        tester.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));
        let outline = tester.base.control(keyed(tester, "outline")).unwrap();
        tester
            .base
            .refresh_tree_view(&mut tester.tree, &mut tester.store, outline)
            .unwrap();
        tester.pump(Duration::ZERO).unwrap();
    };
    let cursor_at = |tester: &mut FretTester, row| {
        let bounds = tester.tree.visual_bounds(row).unwrap();
        motion(
            tester,
            [
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
            ],
        );
    };
    let fill_of = |tester: &FretTester, row| tester.tree.style(row).unwrap().background;
    let unselected_fill = fill_of(&tester, normal);
    assert_eq!(
        fill_of(&tester, selected),
        paint("$surface.selected-secondary")
    );
    assert!(tester.tree.set_accessibility_focus(tester.root(), selected));
    tester.pump(Duration::ZERO).unwrap();
    let selected_fill = paint("$accent.subtle");
    assert_eq!(fill_of(&tester, selected), selected_fill);

    cursor_at(&mut tester, normal);
    assert_eq!(
        fill_of(&tester, normal),
        paint("$surface.hover"),
        "normal row state {:?}, bounds {:?}",
        tester.tree.pseudo_state(normal),
        tester.tree.visual_bounds(normal)
    );
    cursor_at(&mut tester, selected);
    assert_eq!(fill_of(&tester, normal), unselected_fill);
    let (fill, _, quad) = visual_qa::quad(&tester, tester.tree.visual_bounds(selected).unwrap());
    assert_ne!(fill, selected_fill);
    assert_ne!(fill, paint("$surface.hover"));
    assert_eq!(quad.unwrap().border_color, paint("$accent.text"));
    let state = tester.tree.pseudo_state(selected);
    assert!(state.contains(PseudoState::SELECTED));

    motion(&mut tester, [1.0, 1.0]);
    assert_eq!(fill_of(&tester, selected), selected_fill);
}

#[test]
fn studio_tree_outliner_renames_the_active_row_inline_with_f2() {
    use fret_core::semantics::SemanticsFlags;

    let mut store = gallery_data();
    let selection = store.path("gallery.outliner_selection");
    let mut ui = mount_studio_component(
        r#"TreeOutliner(selection <=> outliner_selection) {
    on rename(key: key, label: label) => emit scene_rename(key: key, label: label)
}"#,
        store,
    );
    attach_outliner(&mut ui);
    ui.pump(Duration::ZERO).unwrap();

    let outline = keyed(&ui, "outline");
    let row = outliner(&ui).row_node_by_key(&CAMERA_KEY.into()).unwrap();
    let label = ui.tree.find_by_key(row, "label").unwrap();
    let editor = outliner(&ui)
        .row_slots()
        .map(|(_, mount)| mount)
        .find(|mount| mount.is_live_node(row))
        .and_then(|mount| {
            mount
                .live_nodes()
                .find(|&node| mount.part(node) == Some("input"))
        })
        .expect("resident outliner row's inline editor");
    let row_bounds = ui.tree.bounds(row).unwrap();
    let label_bounds = ui.tree.bounds(label).unwrap();
    assert!(
        ui.tree
            .semantic_flags(editor)
            .contains(SemanticsFlags::HIDDEN)
    );
    assert!(ui.tree.set_focus_in(ui.root(), outline));
    key(&mut ui, KeyCode::Function(2));
    ui.pump(Duration::ZERO).unwrap();

    assert_eq!(ui.tree.focused(), Some(editor));
    assert!(ui.tree.is_text_editing(editor));
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "Camera Rig");
    let editor_bounds = ui.tree.bounds(editor).unwrap();
    assert!(editor_bounds.width > 0.0 && editor_bounds.height > 0.0);
    assert!(editor_bounds.y >= row_bounds.y);
    assert!(editor_bounds.y + editor_bounds.height <= row_bounds.y + row_bounds.height);
    assert_eq!(ui.tree.bounds(row), Some(row_bounds));
    assert_eq!(ui.tree.bounds(label), Some(label_bounds));

    assert!(
        ui.dispatch(InputEvent::TextCommit("Main camera".into()))
            .consumed
    );
    key(&mut ui, KeyCode::Enter);
    ui.pump(Duration::ZERO).unwrap();
    let actions = ui.take_output().actions;
    assert_trigger(&ui, &actions, editor, "scene.rename");
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { payload: Some(UiValue::Object(fields)), .. }]
        if fields["key"].as_u64() == Some(CAMERA_KEY) && fields["label"].as_str() == Some("Main camera"))
    );
    assert_eq!(ui.tree.focused(), Some(outline));
    assert!(
        ui.tree
            .semantic_flags(editor)
            .contains(SemanticsFlags::HIDDEN)
    );
    assert_eq!(ui.tree.bounds(row), Some(row_bounds));
    assert_eq!(ui.tree.bounds(label), Some(label_bounds));
    assert_eq!(
        ui.store.get(selection).unwrap().as_list().unwrap(),
        &[CAMERA_KEY.into()]
    );
}
