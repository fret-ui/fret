use std::time::Duration;

use fret_a11y::{
    ActionResult,
    accesskit::{Action, Role},
};
use fret_base::TreeRow;
use fret_core::{KeyCode, NavDirection, UiAction, layout::Direction};
use fret_test::FretTester;

#[cfg(feature = "registry-goldens")]
use super::capture_skin;
use super::{Consumer, key, mount};
use crate::craft_harness::keyed;

pub(super) const TREE_SKINS: [(&str, &str, &str); 2] = [
    (
        r#"@fret(1)

import "@fret_ui/studio/themes/light.fret"

import { TreeOutliner } from "@fret_ui/studio/components/tree_outliner.fret"

state selection: List<RowKey> = [1u64]

export component Main() {
    TreeOutliner(view_height: 120px, row_capacity: 20, selection <=> selection, w: 300px)
}
"#,
        "TreeOutlinerPoolRow",
        "row",
    ),
    (
        r#"@fret(1)

import "@fret_ui/studio/themes/light.fret"

import { WorkbenchOutliner } from "@fret_ui/studio/components/workbench_outliner.fret"

state search: String = ""

export component Main() {
    WorkbenchOutliner(query <=> search, w: 300px, h: 208px)
}
"#,
        "WorkbenchOutlinerPoolRow",
        "row",
    ),
];

#[test]
fn tree_skins_keep_leaf_semantics_and_retire_collapsed_rows() {
    for (source, template, item_id) in TREE_SKINS {
        let mut ui = mount(source);
        let root = ui.root();
        let outline = keyed(&ui, "outline");
        let control = ui.base.control(outline).unwrap();
        ui.layout();
        ui.with_mount(|tree, store, base, _| {
            let mut child = TreeRow::new_typed(2u64, "Camera");
            child.parent = Some(1u64.into());
            base.set_tree_view_rows_by_key(
                tree,
                store,
                control,
                [
                    TreeRow::new_typed(1u64, "Scene"),
                    child,
                    TreeRow::new_typed(3u64, "Light"),
                ],
            )
            .unwrap();
        })
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let row = |ui: &FretTester, key: u64| {
            ui.base
                .tree_view(control)
                .unwrap()
                .row_node_by_key(&key.into())
        };
        let folder = row(&ui, 1).unwrap();
        assert_eq!(ui.tree.find_by_key(folder, item_id), Some(folder));
        assert!(ui.tree.set_focus_in(root, outline));

        let mut consumer = Consumer::new(&ui);
        let outline_id = consumer.id(outline);
        let folder_id = consumer.id(folder);
        let light_id = consumer.id(row(&ui, 3).unwrap_or_else(|| {
            panic!(
                "{template}: light is not mounted; outline {:?}; viewport {:?}",
                ui.tree.bounds(outline),
                ui.tree.scroll_viewport_rect(keyed(&ui, "rows"))
            )
        }));
        assert_eq!(consumer.node(outline_id).role(), Role::Tree);
        assert_eq!(consumer.node(folder_id).data().is_expanded(), Some(false));
        assert_eq!(consumer.node(light_id).data().is_expanded(), None);

        for code in [KeyCode::Home, KeyCode::Arrow(NavDirection::Right)] {
            assert!(ui.dispatch(key(code)).consumed);
            ui.pump(Duration::ZERO).unwrap();
        }
        consumer.replay(&ui);
        assert_eq!(consumer.node(folder_id).data().is_expanded(), Some(true));
        let camera = row(&ui, 2).unwrap();
        let camera_id = consumer.id(camera);
        let leaf = consumer.node(camera_id);
        assert_eq!(leaf.role(), Role::TreeItem);
        assert_eq!(leaf.data().level(), Some(1));
        assert_eq!(leaf.data().is_expanded(), None);
        #[cfg(feature = "registry-goldens")]
        capture_skin(&ui, template);
        for action in [Action::Expand, Action::Collapse] {
            assert!(!leaf.data().supports_action(action));
        }

        assert!(
            ui.dispatch(key(KeyCode::Arrow(NavDirection::Right)))
                .consumed
        );
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(
            ui.tree.semantic_node(outline).unwrap().active_descendant,
            Some(camera)
        );
        let ActionResult::Widget(collapse) = consumer.action(&mut ui, folder_id, Action::Collapse)
        else {
            panic!("expanded tree item must deliver its Collapse action");
        };
        assert!(ui.run_semantic_action(collapse));
        ui.pump(Duration::ZERO).unwrap();
        consumer.replay(&ui);
        assert_eq!(consumer.node(folder_id).data().is_expanded(), Some(false));
        assert!(consumer.get(camera_id).is_none());
        assert_eq!(consumer.node(light_id).data().is_expanded(), None);

        let ActionResult::Widget(expand) = consumer.action(&mut ui, folder_id, Action::Expand)
        else {
            panic!("collapsed tree item must deliver its Expand action");
        };
        assert!(ui.run_semantic_action(expand));
        ui.pump(Duration::ZERO).unwrap();
        consumer.replay(&ui);
        let fresh_camera = consumer.id(row(&ui, 2).unwrap());
        assert_ne!(fresh_camera, camera_id);
        assert_eq!(consumer.node(fresh_camera).data().is_expanded(), None);
    }
}

#[test]
fn compact_pooled_outliner_accessories_emit_the_bound_row_key() {
    use fret_test::Finder;

    let mut ui = mount(TREE_SKINS[1].0);
    let outline = keyed(&ui, "outline");
    let control = ui.base.control(outline).unwrap();
    ui.layout();
    ui.with_mount(|tree, store, base, _| {
        base.set_tree_view_rows_by_key(tree, store, control, [TreeRow::new_typed("mesh", "Mesh")])
            .unwrap();
    })
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let row = ui
        .base
        .tree_view(control)
        .unwrap()
        .row_node_by_key(&"mesh".into())
        .expect("compact row template must mount the mesh row");
    assert_eq!(ui.tree.find_by_key(row, "row"), Some(row));
    for (label, expected) in [
        ("Hide Mesh", "studio.outliner.visibility"),
        ("Lock Mesh", "studio.outliner.lock"),
        ("Change layer for Mesh", "studio.outliner.layer"),
    ] {
        let accessory = crate::skins::common::unique(&ui, Finder::Label(label));
        let bounds = ui.tree.visual_bounds(accessory).unwrap();
        let hit = ui.tree.hit_test(
            ui.root(),
            [
                bounds.x + bounds.width / 2.0,
                bounds.y + bounds.height / 2.0,
            ],
        );
        ui.click(&Finder::Label(label), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let output = ui.take_output();
        assert!(
            matches!(output.actions.as_slice(), [UiAction::Trigger { action, payload: Some(payload), .. }]
                if ui.store.action_interner().resolve(*action) == Some(expected)
                    && payload.as_str() == Some("mesh")),
            "{label}: {bounds:?} hits {hit:?}, output={:?}",
            output.actions,
        );
    }
}

#[test]
fn pooled_outliner_chevron_turns_toward_the_children_in_both_directions() {
    for (direction, rotation) in [(Direction::Ltr, 1.0), (Direction::Rtl, -1.0)] {
        let mut ui = mount(TREE_SKINS[1].0);
        ui.tree.set_root_language(direction, None);
        let outline = keyed(&ui, "outline");
        let control = ui.base.control(outline).unwrap();
        ui.layout();
        ui.with_mount(|tree, store, base, _| {
            let mut child = TreeRow::new_typed("leaf", "Leaf");
            child.parent = Some("branch".into());
            base.set_tree_view_rows_by_key(
                tree,
                store,
                control,
                [TreeRow::new_typed("branch", "Branch"), child],
            )
            .unwrap();
        })
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let chevron = keyed(&ui, "disclosure-chevron");
        let x_axis = |ui: &FretTester| {
            let [x, y, ..] = ui.tree.world_affine(chevron).unwrap().to_cols_array();
            [x, y]
        };
        assert_eq!(x_axis(&ui), [1.0, 0.0]);
        for expanded in [true, false] {
            assert!(
                ui.with_mount(|tree, store, base, _| {
                    base.set_tree_row_expanded(tree, store, control, "branch", expanded)
                })
                .unwrap()
                .unwrap()
            );
            ui.pump(Duration::ZERO).unwrap();
            let [x, y] = x_axis(&ui);
            if expanded {
                assert!(
                    x.abs() < 1e-5 && (y - rotation).abs() < 1e-5,
                    "{direction:?}: [{x}, {y}]"
                );
            } else {
                assert_eq!([x, y], [1.0, 0.0]);
            }
        }
    }
}
