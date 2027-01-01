use std::{ops::Range, time::Duration};

use fret_base::{CollectionItem, RowKey, WriteOutcome};
use fret_core::{
    EditMode, EditPhase, KeyCode, NodeId, PseudoState, UiAction, input::NavDirection,
    semantics::SemanticsRole,
};
use fret_data::{
    DataStore, UiValue, ValueKey,
    patch::{
        EnvironmentScope, MountOptions, VirtualAdapterSnapshot, VirtualAdapters, VirtualItemKey,
        VirtualRowSize,
    },
};
use fret_test::{Finder, FretTester};

use crate::{
    craft_harness::{
        APP_FONTS, SceneBuilder, compile_scene, keyed, pin_fonts, record, required_bounds,
        required_text, surface_environment,
    },
    package_fixtures::{field_editor, parts},
};

use super::key_down;

#[track_caller]
fn write(ui: &mut FretTester, path: fret_core::PathId, expected: &UiValue) -> UiAction {
    let mut writes = ui
        .take_output()
        .into_actions()
        .into_iter()
        .filter(|action| {
            matches!(action,
        UiAction::SetPath { path: actual, phase: EditPhase::Commit, .. } if *actual == path)
        });
    let action = writes
        .next()
        .expect("a terminal write to the selection path");
    assert!(writes.next().is_none());
    assert!(
        matches!(&action, UiAction::SetPath { mode: EditMode::Absolute(value), .. } if value == expected),
        "{action:?}"
    );
    action
}

#[test]
fn tag_input_backspace_preserves_filtered_selection_and_skips_the_trailing_locked_chip() {
    let mut store = DataStore::new();
    let selection = store.path("tags.selection");
    let initial = UiValue::List([99u64.into(), 1u64.into(), 2u64.into()].into());
    assert!(store.set(selection, initial.clone()));
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { TagInput } from "@fret_ui/app"
extern selected: List<RowKey> = "tags.selection"
export component Scene() {
    TagInput(w: 360px, value <=> selected, local_chips: true, label: "Project tags",
        items: [{ id: 1u64, label: "Free" }, { id: 2u64, label: "Locked" }],
        selected_items: [{ id: 2u64, label: "Locked", removable: false }])
}
"#,
        [400, 156],
    )
    .store(store)
    .mount();
    let editor = field_editor(&ui);
    let mut chips = parts(&ui, "chip").collect::<Vec<_>>();
    chips.sort_by(|&a, &b| {
        required_bounds(&ui, a)
            .x
            .total_cmp(&required_bounds(&ui, b).x)
    });
    let [free, locked]: [NodeId; 2] = chips.try_into().expect("only the two presented chips");
    assert!(ui.tree.children(free).contains(&required_text(&ui, "Free")));
    assert!(
        ui.tree
            .children(locked)
            .contains(&required_text(&ui, "Locked"))
    );
    assert!(ui.tree.set_focus_in(ui.root(), editor));
    ui.pump(Duration::ZERO).unwrap();
    ui.take_output();
    key_down(&mut ui, KeyCode::Delete);
    assert!(ui.take_output().actions().is_empty());
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Left));
    let active = |ui: &FretTester| ui.tree.semantic_node(editor).unwrap().active_descendant;
    assert_eq!(active(&ui), Some(locked));
    key_down(&mut ui, KeyCode::Delete);
    assert!(ui.take_output().actions().is_empty());
    assert_eq!(ui.store.get(selection), Some(&initial));
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Right));
    assert_eq!(active(&ui), None);

    let remaining = UiValue::List([99u64.into(), 2u64.into()].into());
    key_down(&mut ui, KeyCode::Backspace);
    let action = write(&mut ui, selection, &remaining);
    assert!(ui.store.set(selection, remaining.clone()));
    let revision = ui.store.revision(selection).unwrap();
    assert!(ui.acknowledge_base_write(
        &action,
        WriteOutcome::Accepted {
            canonical: remaining.clone(),
            revision
        }
    ));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(parts(&ui, "chip").collect::<Vec<_>>(), [locked]);
    assert_eq!(ui.tree.focused(), Some(editor));
    key_down(&mut ui, KeyCode::Backspace);
    assert!(ui.take_output().actions().is_empty());
    assert_eq!(ui.store.get(selection), Some(&remaining));

    assert!(ui.store.set(selection, initial));
    ui.pump(Duration::ZERO).unwrap();
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Left));
    assert_eq!(active(&ui), Some(locked));
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Left));
    assert_ne!(active(&ui), Some(locked));
    key_down(&mut ui, KeyCode::Delete);
    write(&mut ui, selection, &remaining);
}

#[test]
fn explicit_false_still_infers_remote_chips_outside_the_result_set() {
    for metadata in [
        r#"selected_items: [{ id: 99u64, label: "Remote" }]"#,
        "results_revision: 1",
        "local_filter: false",
    ] {
        let source = r#"@fret(1)
import { TagInput } from "@fret_ui/app"
export component Scene() {
    state selected: List<RowKey> = [99u64]
    TagInput(w: 320dp, value <=> selected, remote: false, items: [], METADATA)
}
"#
        .replace("METADATA", metadata);
        let ui = SceneBuilder::new(&source, [340, 120]).mount();
        for part in ["chip", "chip_remove"] {
            let node = parts(&ui, part).next().unwrap();
            assert!(ui.tree.is_painted(node), "{metadata} {part}");
        }
    }
}

const ADAPTER: &str = "feedback.rows";
const ROW_HEIGHT: f32 = 24.0;

fn window(keys: &[u64], revision: u64, visible: Range<usize>) -> VirtualAdapterSnapshot {
    let rows = keys
        .iter()
        .map(|&key| {
            (
                ValueKey::U64(key),
                record([("id", key.into()), ("label", format!("Row {key}").into())]),
            )
        })
        .collect();
    VirtualAdapterSnapshot::new(
        1,
        revision,
        rows,
        visible,
        VirtualRowSize::Fixed(ROW_HEIGHT),
    )
    .unwrap()
}

fn publish(ui: &mut FretTester, snapshot: VirtualAdapterSnapshot) {
    ui.with_mount(|_, _, _, mount| mount.stage_virtual_adapter(ADAPTER, snapshot).unwrap())
        .unwrap();
    ui.pump(Duration::ZERO).unwrap();
}

#[test]
fn reordered_collection_recycles_without_transferring_cues_or_accepting_stale_receipts() {
    const SOURCE: &str = r#"@fret(1)
import { StudioScrollThumbSkin, StudioScrollTrackSkin, StudioTokens, studio_dark } from "@fret_ui/studio"
struct Row { id: RowKey; label: String }
extern readonly rows: VirtualAdapter<Row> = "feedback.rows"
extern selected: RowKey? = "feedback.selected"
extern readonly mounted: Bool = "feedback.mounted"
extern readonly reveal: RowKey? = "feedback.reveal"
export component Scene() {
    col(size: 100%) { if mounted {
    listbox(key: "collection", w: 212px, h: 96px, value <=> selected, a11y_label: "Reorderable rows") @theme(apply: studio_dark) {
        scroll_view &scroller(key: "adapter_viewport", size: 100%, axis: .y, focusable: false, ensure_visible_key: reveal)
            @wire(headless::Listbox::Content) as export part content @portal_host(space: .local, clip: .panel, modal: .local) {
            for row in @virtual(rows, extent: 24px, capacity: 8, overscan: 1) {
                row(w: 100%, h: 24px, item_key: row.id, a11y_label: row.label) @wire(headless::Listbox::Option) as export part option {
                    when .selected { bg: $StudioTokens.accent.subtle }
                    when .active { outline: { width: 2px, offset: -2px, color: $StudioTokens.border.focus } }
                    text(row.label, selectable: false)
                }
            }
        }
        stack(size: 100%, hit: .passthrough) @portal(to: &scroller) {
            scroll_bar(w: 8px, h: 100%, anchor: .top_end, orientation: .vertical, visibility: .always) {
                frame(key: "adapter_track", size: 100%, skin: StudioScrollTrackSkin) @wire(headless::ScrollBar::Track) as part track {
                    frame(key: "adapter_thumb", w: 6px, h: 18px, skin: StudioScrollThumbSkin) @wire(headless::ScrollBar::Thumb) as part thumb
                }
            }
        }
    }
    } }
}
"#;
    let mut keys = (1..=48).collect::<Vec<_>>();
    let mut store = DataStore::new();
    let selection = store.path("feedback.selected");
    let mounted = store.path("feedback.mounted");
    assert!(store.set(mounted, true.into()));
    let reveal = store.path("feedback.reveal");
    assert!(store.set(selection, 1u64.into()));
    let mut adapters = VirtualAdapters::default();
    adapters.insert(ADAPTER, window(&keys, 1, 0..4)).unwrap();
    let size = [232.0, 116.0];
    let environment = surface_environment(size).with(|env| env.reduced_motion = Some(true));
    let mut ui = FretTester::mount_compiled(
        compile_scene(SOURCE, "virtual collection feedback"),
        "Scene",
        size.into(),
        store,
        MountOptions::default().with(|options| {
            options.environment = EnvironmentScope::Initial(environment);
            options.virtual_adapters = Some(adapters);
            options.track_changes = true;
        }),
    )
    .unwrap();
    pin_fonts(&mut ui, APP_FONTS);
    ui.set_environment(environment);
    ui.pump_until_settled().unwrap();

    let owner = keyed(&ui, "collection");
    let viewport = keyed(&ui, "adapter_viewport");
    let thumb = keyed(&ui, "adapter_thumb");
    let thumb_start = required_bounds(&ui, thumb).y;
    let control = ui.base.control(owner).unwrap();
    let publish_order = |ui: &mut FretTester, keys: &[u64]| {
        let items = keys
            .iter()
            .map(|&key| CollectionItem::new_typed(key, format!("Row {key}")))
            .collect();
        assert!(
            ui.base
                .set_collection_items_by_key(&mut ui.tree, control, items)
        );
    };
    publish_order(&mut ui, &keys);
    ui.pump(Duration::ZERO).unwrap();
    let option = |ui: &FretTester, key| {
        ui.find_all(&Finder::Role(SemanticsRole::Option))
            .into_iter()
            .find(|&node| {
                ui.mounted().unwrap().virtual_item_key(&ui.tree, node)
                    == Some(&VirtualItemKey::Row(ValueKey::U64(key)))
            })
    };
    let first = option(&ui, 1).expect("realized selected row");
    let second = option(&ui, 2).unwrap();
    assert!(ui.tree.pseudo_state(first).contains(PseudoState::SELECTED));
    ui.click(&Finder::Id(second), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let commit = write(&mut ui, selection, &2u64.into());
    let receipt = ui.base.edit_key_for_action(&commit).unwrap();
    let retired_semantics = ui.tree.semantics_id(second);
    assert!(ui.store.set(selection, 2u64.into()));
    let revision = ui.store.revision(selection).unwrap();
    assert!(ui.acknowledge_base_write(
        &commit,
        WriteOutcome::Accepted {
            canonical: 2u64.into(),
            revision,
        }
    ));
    ui.pump(Duration::ZERO).unwrap();

    keys.rotate_left(2);
    publish_order(&mut ui, &keys);
    let bottom = ui.tree.scroll_limit(viewport)[1];
    assert!(bottom > 1000.0);
    assert!(
        ui.tree
            .set_scroll_offset(viewport, [0.0, ROW_HEIGHT * 20.0])
    );
    publish(&mut ui, window(&keys, 2, 20..24));
    assert!(option(&ui, 1).is_none());
    assert!(option(&ui, 2).is_none());
    assert!(ui.tree.node_for_semantics_id(retired_semantics).is_none());
    assert!(!ui.base.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        receipt,
        WriteOutcome::Accepted {
            canonical: 1u64.into(),
            revision,
        }
    ));
    assert_eq!(ui.store.get(selection), Some(&2u64.into()));
    assert!(required_bounds(&ui, thumb).y > thumb_start + 20.0);
    assert!(
        ui.find_all(&Finder::Role(SemanticsRole::Option))
            .iter()
            .all(
                |&node| !ui.tree.pseudo_state(node).contains(PseudoState::SELECTED)
                    && ui.tree.state_attr(node, "data-active").is_none()
            )
    );

    assert!(ui.tree.set_focus_in(ui.root(), owner));
    key_down(&mut ui, KeyCode::End);
    assert_eq!(
        ui.base
            .collection(control)
            .unwrap()
            .pending_reveal_row_key(&ui.tree),
        Some(&RowKey::from(2u64))
    );
    let requested = ui
        .base
        .collection(control)
        .unwrap()
        .pending_focus_index(&ui.tree)
        .unwrap();
    assert_eq!(keys[requested], 2);
    let page = (required_bounds(&ui, viewport).height / ROW_HEIGHT) as usize;
    let start = requested.min(keys.len() - page);
    publish(&mut ui, window(&keys, 3, start..start + page));
    // Resolve the requested key against the recycled window's new layout.
    assert!(ui.store.set(reveal, keys[requested].into()));
    ui.pump_until_settled().unwrap();
    let selected = option(&ui, 2).unwrap();
    let adjacent = option(&ui, 1).unwrap();
    assert!(
        ui.tree
            .pseudo_state(selected)
            .contains(PseudoState::SELECTED)
    );
    assert_eq!(ui.tree.state_attr(selected, "data-active"), Some("true"));
    assert_ne!(
        ui.tree.style(selected).unwrap().background,
        ui.tree.style(adjacent).unwrap().background
    );
    assert_eq!(
        ui.tree
            .style(selected)
            .unwrap()
            .decoration
            .unwrap()
            .ring_width,
        2.0
    );
    assert!(
        !ui.tree
            .pseudo_state(adjacent)
            .contains(PseudoState::SELECTED)
    );
    assert_eq!(ui.tree.state_attr(adjacent, "data-active"), None);
    assert_eq!(
        ui.tree.semantic_node(owner).unwrap().active_descendant,
        Some(selected)
    );
    assert_eq!(
        ui.tree.semantic_node(selected).unwrap().position_in_set,
        Some(48)
    );
    assert_eq!(
        ui.base
            .collection(control)
            .unwrap()
            .pending_reveal_row_key(&ui.tree),
        None
    );
    assert!((ui.tree.scroll_offset(viewport)[1] - bottom).abs() < 1.0);
    let view = required_bounds(&ui, viewport);
    let row = required_bounds(&ui, selected);
    assert!(row.y >= view.y && row.y + row.height <= view.y + view.height + 0.75);
    let track = required_bounds(&ui, keyed(&ui, "adapter_track"));
    let thumb = required_bounds(&ui, thumb);
    assert!((thumb.y + thumb.height - track.y - track.height).abs() < 0.75);

    // Leave an edit in flight while the host replaces the collection window.
    ui.click(&Finder::Id(adjacent), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let pending = write(&mut ui, selection, &1u64.into());
    let stale = ui.base.edit_key_for_action(&pending).unwrap();
    assert!(ui.store.set(mounted, false.into()));
    ui.pump(Duration::ZERO).unwrap();
    assert!(ui.base.control(owner).is_none());
    assert!(ui.store.set(reveal, 3u64.into()));
    assert!(ui.store.set(mounted, true.into()));
    publish(&mut ui, window(&keys, 4, 0..4));
    let owner = keyed(&ui, "collection");
    assert_ne!(ui.base.control(owner).unwrap(), control);
    let current = option(&ui, 4).unwrap();
    ui.click(&Finder::Id(current), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let fresh = write(&mut ui, selection, &4u64.into());
    assert_ne!(ui.base.edit_key_for_action(&fresh).unwrap(), stale);
    assert!(!ui.base.acknowledge_write(
        &mut ui.tree,
        &mut ui.store,
        stale,
        WriteOutcome::Accepted {
            canonical: 1u64.into(),
            revision
        }
    ));
    assert_eq!(ui.store.get(selection), Some(&2u64.into()));
    assert!(ui.store.set(selection, 4u64.into()));
    let revision = ui.store.revision(selection).unwrap();
    assert!(ui.acknowledge_base_write(
        &fresh,
        WriteOutcome::Accepted {
            canonical: 4u64.into(),
            revision
        }
    ));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.store.get(selection), Some(&4u64.into()));
    assert_eq!(
        ui.tree.semantic_node(owner).unwrap().active_descendant,
        Some(current)
    );
    for node in ui.find_all(&Finder::Role(SemanticsRole::Option)) {
        assert_eq!(
            ui.tree.pseudo_state(node).contains(PseudoState::SELECTED),
            node == current
        );
    }
}
