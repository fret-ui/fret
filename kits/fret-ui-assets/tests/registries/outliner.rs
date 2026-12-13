use fret_data::UiValue;
use fret_test::FretTester;

use crate::{fixtures::keyed, gallery::SCENE_KEY};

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

cpu_only! { include!("outliner_cases.rs"); }
