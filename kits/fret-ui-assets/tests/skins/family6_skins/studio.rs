use std::time::Duration;

use fret_core::{InputEvent, KeyCode, KeyStroke, UiAction, UiValue, semantics::SemanticsFlags};
use fret_data::DataStore;

use super::{key, mount, mount_with_store};

#[test]
fn devtools_select_receives_tab_enter_and_owns_its_accessible_description() {
    use fret_core::{PseudoState, semantics::SemanticsRole};
    use fret_test::Finder;

    let mut ui = mount(
        r#"@fret(1)
import { DevToolsElement } from "@fret_ui/studio"
action choose(RowKey)
action expand(RowKey)
export component Main() {
    DevToolsElement(node: { id: 5u64, label: "Mesh", branch: true, expanded: false },
        tab_index: 1, a11y_description: "Selected for inspection") {
        on select(key) => emit choose(key)
        on toggle_branch(key) => emit expand(key)
    }
}
"#,
    );
    let select = crate::skins::common::unique(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Mesh")),
    );
    let expand = crate::skins::common::unique(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Expand Mesh")),
    );
    assert_eq!(ui.tree.parent(select), ui.tree.parent(expand));
    let select_sem = ui.tree.semantic_node(select).unwrap();
    assert_eq!(
        select_sem.description.as_deref(),
        Some("Selected for inspection")
    );
    assert!(
        ui.tree
            .semantic_flags(expand)
            .contains(SemanticsFlags::COLLAPSED)
    );
    ui.dispatch(key(KeyCode::Tab));
    assert_eq!(ui.tree.focused(), Some(select));
    assert!(
        ui.tree
            .pseudo_state(select)
            .contains(PseudoState::FOCUS_VISIBLE)
    );
    ui.dispatch(key(KeyCode::Enter));
    ui.dispatch(InputEvent::KeyUp {
        stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
    });
    ui.pump(Duration::ZERO).unwrap();
    let output = ui.take_output();
    assert!(
        matches!(output.actions.as_slice(), [UiAction::Trigger { action, payload: Some(UiValue::U64(5)), .. }]
            if ui.store.action_interner().resolve(*action) == Some("choose"))
    );
}

#[test]
fn studio_empty_states_replace_stale_rows_until_rows_are_enabled_again() {
    let mut store = DataStore::new();
    let empty = store.path("empty");
    assert!(store.set(empty, false.into()));
    let mut ui = mount_with_store(
        r#"@fret(1)
import { DataTable, TreeOutliner } from "@fret_ui/studio"
extern readonly empty: Bool

export component Main() {
    col(w: 300px) {
        DataTable(empty: empty, empty_label: "No files", viewport_height: 60px,
            rows: [{ id: 1u64, cells: [{ id: 1u64, label: "Stale file" }] }])
        TreeOutliner(mode: .Inline, empty: empty, empty_label: "No objects", view_height: 60px,
            items: [{ id: 2u64, label: "Stale object" }])
    }
}
"#,
        store,
    );
    for show_empty in [false, true, false] {
        if ui.store.get(empty).and_then(UiValue::as_bool) != Some(show_empty) {
            assert!(ui.store.set(empty, show_empty.into()));
        }
        ui.pump_until_settled().unwrap();
        let shows = |caption| {
            ui.tree.node_ids().any(|node| {
                ui.tree.eligibility(node).is_painted()
                    && ui
                        .tree
                        .text_content(node)
                        .is_some_and(|text| text.as_str() == caption)
            })
        };
        assert_eq!(shows("No files"), show_empty);
        assert_eq!(shows("No objects"), show_empty);
        assert_eq!(shows("Stale file"), !show_empty);
        assert_eq!(shows("Stale object"), !show_empty);
    }
}
