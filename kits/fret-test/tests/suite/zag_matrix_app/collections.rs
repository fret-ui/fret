use fret_a11y::accesskit::{Action, Live, Role};
use fret_base::{Collection, WriteIssue};
use fret_core::{
    ChangeSource, InputEvent, KeyCode, NavDirection, NodeId, PointerButton, PointerId, UiAction,
    Utf16Range, input::PointerPhase, layout::Direction, semantics::SemanticsRole,
};
use fret_data::{UiValue, frame::SettlementOutcome};
use fret_test::{Finder, FretTester};

use super::{
    Projection, accept, center, commit, control, focus, frame, mount, one, part, press, reject, set,
};

const COMBOBOX: &str = r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import "@fret_ui/app/core" as app

extern picked: RowKey?

extern replaced: Bool

export component Main() {
    col(w: 100%, h: 100%, pad: 16px) {
        app::Combobox(
            value <=> picked,
            label: "Species",
            items: replaced ? [
            { id: 3u64, label: "Cedar" }, { id: 4u64, label: "Dogwood" },
        ] : [
            { id: 5u64, label: "First", disabled: true },
            { id: 1u64, label: "Aster" }, { id: 2u64, label: "Birch" },
            { id: 6u64, label: "Last", disabled: true },
        ],
        )
    }
}
"#;

const TAGS: &str = r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import "@fret_ui/app/core" as app

extern picked: List<RowKey>

export component Main() {
    col(w: 100%, h: 100%, pad: 16px) {
        app::TagInput(value <=> picked, items: [{ id: 1u64, label: "Aster" }, { id: 2u64, label: "Birch" }, { id: 3u64, label: "Cedar" }])
    }
}
"#;

fn collection(ui: &FretTester, part: NodeId) -> &Collection {
    ui.base
        .collection(ui.base.part_owner(part).unwrap().control())
        .unwrap()
}

#[track_caller]
fn option(ui: &FretTester, label: &str) -> NodeId {
    one(
        ui,
        Finder::Role(SemanticsRole::Option).and(Finder::Label(label)),
    )
}

#[track_caller]
fn active(ui: &FretTester, editor: NodeId, expected: Option<NodeId>) {
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(
        ui.tree.semantic_node(editor).unwrap().active_descendant,
        expected
    );
    let native = Projection::new(ui);
    assert_eq!(native.update.focus, native.id(editor));
    assert_eq!(
        native.node(editor).active_descendant(),
        expected.map(|id| native.id(id))
    );
}

fn begin_preedit(ui: &mut FretTester, editor: NodeId) {
    assert!(
        ui.dispatch(InputEvent::ImePreedit {
            text: "🌿葉".into(),
            selection_utf16: Some(Utf16Range::new(2, 3)),
        })
        .consumed
    );
    frame(ui);
    check_preedit(ui, editor);
}

fn check_preedit(ui: &FretTester, editor: NodeId) {
    assert_eq!(
        ui.tree.marked_range_utf16(editor),
        Some(Utf16Range::new(0, 3))
    );
    assert_eq!(
        ui.tree.selected_range_utf16(editor),
        Some(Utf16Range::new(2, 3))
    );
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "🌿葉");
    assert_eq!(collection(ui, editor).inline_input_value(), "🌿葉");
    assert_eq!(collection(ui, editor).filter_query(), "");
}

fn open_combo(ui: &mut FretTester) -> NodeId {
    let trigger = part(ui, "combobox", "trigger");
    Projection::new(ui).invoke(ui, trigger);
    let editor = part(ui, "combobox", "input");
    assert_eq!(ui.tree.focused(), Some(editor));
    assert!(ui.tree.layers().contains(part(ui, "combobox", "content")));
    editor
}

#[test]
fn combobox_late_receipt_during_ime_keeps_the_popup_editor_and_commit_token() {
    let mut ui = mount(
        COMBOBOX,
        &[("picked", UiValue::Null), ("replaced", false.into())],
    );
    let editor = open_combo(&mut ui);
    let aster = option(&ui, "Aster");
    active(&ui, editor, Some(aster));
    assert!(press(&mut ui, KeyCode::Enter).consumed);
    let write = commit(&mut ui, "picked", UiValue::U64(1));
    assert_eq!(control(&ui, "combobox").accepted_value(), &UiValue::Null);

    begin_preedit(&mut ui, editor);
    let token = ui.tree.capture_ime_commit(editor).unwrap();
    assert!(press(&mut ui, KeyCode::Enter).consumed);
    assert!(ui.take_output().actions().is_empty());
    accept(&mut ui, &write, UiValue::U64(1));
    check_preedit(&ui, editor);
    assert_eq!(ui.tree.capture_ime_commit(editor), Some(token));
    active(&ui, editor, Some(aster));
    assert_eq!(Projection::new(&ui).node(aster).is_selected(), Some(true));

    assert!(ui.dispatch(InputEvent::TextCommit("Birch".into())).consumed);
    frame(&mut ui);
    active(&ui, editor, Some(option(&ui, "Birch")));
    assert_eq!(collection(&ui, editor).filter_query(), "Birch");
    assert_eq!(ui.tree.marked_range_utf16(editor), None);
    assert_eq!(control(&ui, "combobox").accepted_value(), &UiValue::U64(1));
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn tag_input_late_receipt_adds_a_chip_without_replacing_ime_preedit() {
    let existing = UiValue::List([UiValue::U64(2)].into());
    let picked = UiValue::List([UiValue::U64(2), UiValue::U64(1)].into());
    let mut ui = mount(TAGS, &[("picked", existing.clone())]);
    let editor = part(&ui, "combobox", "input");
    focus(&mut ui, editor);
    assert!(press(&mut ui, KeyCode::Arrow(NavDirection::Down)).consumed);
    let aster = option(&ui, "Aster");
    Projection::new(&ui).invoke(&mut ui, aster);
    let write = commit(&mut ui, "picked", picked.clone());
    assert_eq!(control(&ui, "combobox").accepted_value(), &existing);

    focus(&mut ui, editor);
    begin_preedit(&mut ui, editor);
    let token = ui.tree.capture_ime_commit(editor).unwrap();
    accept(&mut ui, &write, picked.clone());
    check_preedit(&ui, editor);
    assert_eq!(ui.tree.capture_ime_commit(editor), Some(token));
    let remove = one(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Remove Aster")),
    );
    let native = Projection::new(&ui);
    assert!(native.node(remove).supports_action(Action::Click));
    assert_eq!(native.update.focus, native.id(editor));
    assert_eq!(native.node(aster).is_selected(), Some(true));
    assert!(ui.dispatch(InputEvent::TextCommit("Cedar".into())).consumed);
    frame(&mut ui);
    active(&ui, editor, Some(option(&ui, "Cedar")));
    assert_eq!(control(&ui, "combobox").accepted_value(), &picked);
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn controlled_combobox_remembers_the_opening_arrow_across_a_delayed_receipt() {
    let source = COMBOBOX
        .replace(
            "extern replaced: Bool",
            "extern replaced: Bool\nextern shown: Bool?",
        )
        .replace(
            "app::Combobox(
",
            "app::Combobox(open <=> shown,
",
        );
    for (opening, ignored, expected) in [
        (NavDirection::Up, NavDirection::Down, "Birch"),
        (NavDirection::Down, NavDirection::Up, "Aster"),
    ] {
        let mut ui = mount(
            &source,
            &[
                ("picked", UiValue::Null),
                ("replaced", false.into()),
                ("shown", false.into()),
            ],
        );
        let trigger = part(&ui, "combobox", "trigger");
        let panel = part(&ui, "combobox", "content");
        focus(&mut ui, trigger);
        let stroke = |direction| {
            fret_core::KeyStroke::logical(KeyCode::Arrow(direction), Default::default())
        };
        // Both inputs arrive before the next frame and the host answers on a later one.
        for direction in [opening, ignored] {
            ui.dispatch(InputEvent::KeyDown {
                stroke: stroke(direction),
                repeat: false,
            });
            ui.dispatch(InputEvent::KeyUp {
                stroke: stroke(direction),
            });
        }
        frame(&mut ui);
        let request = commit(&mut ui, "shown", true.into());
        let UiAction::SetPath {
            source,
            tx,
            source_kind: ChangeSource::Keyboard,
            ..
        } = request
        else {
            panic!("controlled open must originate from keyboard navigation");
        };
        assert!(!ui.tree.layers().contains(panel));
        assert_eq!(ui.tree.focused(), Some(trigger));
        let path = ui.store.path("shown");
        assert!(ui.store.set(path, true.into()));
        let revision = ui.store.revision(path).unwrap();
        assert!(ui.base.settle_collection_open_request(
            &ui.tree,
            ui.tree.occupant_id(source).unwrap(),
            tx,
            SettlementOutcome::Applied { revision },
        ));
        frame(&mut ui);
        assert!(ui.tree.layers().contains(panel));
        active(
            &ui,
            part(&ui, "combobox", "input"),
            Some(option(&ui, expected)),
        );
        assert!(ui.take_output().actions().is_empty());
    }
}

#[test]
fn combobox_replaces_remote_rows_mid_preedit_and_commits_only_the_new_query() {
    let mut ui = mount(
        COMBOBOX,
        &[("picked", UiValue::Null), ("replaced", false.into())],
    );
    let editor = open_combo(&mut ui);
    let panel = part(&ui, "combobox", "content");
    let retired = option(&ui, "Aster");
    begin_preedit(&mut ui, editor);
    let token = ui.tree.capture_ime_commit(editor).unwrap();
    set(&mut ui, "replaced", true);
    assert!(ui.tree.kind(retired).is_none());
    check_preedit(&ui, editor);
    assert_eq!(ui.tree.capture_ime_commit(editor), Some(token));
    assert_eq!(ui.tree.focused(), Some(editor));
    assert!(ui.take_output().actions().is_empty());

    assert!(
        ui.dispatch(InputEvent::TextCommit("Dogwood".into()))
            .consumed
    );
    frame(&mut ui);
    let dogwood = option(&ui, "Dogwood");
    active(&ui, editor, Some(dogwood));
    assert_eq!(collection(&ui, editor).filter_query(), "Dogwood");
    assert_eq!(ui.tree.marked_range_utf16(editor), None);
    Projection::new(&ui).invoke(&mut ui, dogwood);
    let write = commit(&mut ui, "picked", UiValue::U64(4));
    accept(&mut ui, &write, UiValue::U64(4));
    ui.pump_until_settled().unwrap();
    assert!(!ui.tree.layers().contains(panel));
    assert_eq!(ui.tree.focused(), Some(part(&ui, "combobox", "trigger")));
}

#[test]
fn combobox_enter_neither_selects_nor_reannounces_empty_or_disabled_results() {
    for (query, result_count) in [
        ("zzq", "0 results available"),
        ("First", "1 result available"),
    ] {
        let mut ui = mount(
            COMBOBOX,
            &[("picked", UiValue::Null), ("replaced", false.into())],
        );
        let editor = open_combo(&mut ui);
        let mut announcements = ui.tree.subscribe_a11y_announcements(ui.root());
        assert!(ui.dispatch(InputEvent::TextCommit(query.into())).consumed);
        frame(&mut ui);
        let messages = announcements.pull(&ui.tree);
        assert_eq!(messages.len(), 1, "query {query}");
        assert_eq!(messages[0].text(), result_count);
        active(&ui, editor, None);
        let native = Projection::new(&ui);
        if query == "zzq" {
            let empty = native.node(part(&ui, "combobox", "empty"));
            assert_eq!(
                (empty.role(), empty.live()),
                (Role::Status, Some(Live::Polite))
            );
        } else {
            let disabled = native.node(option(&ui, "First"));
            assert!(disabled.is_disabled());
            assert!(!disabled.supports_action(Action::Click));
        }
        press(&mut ui, KeyCode::Enter);
        assert!(ui.tree.layers().contains(part(&ui, "combobox", "content")));
        active(&ui, editor, None);
        assert!(announcements.pull(&ui.tree).is_empty());
        assert!(ui.take_output().actions().is_empty());
        assert_eq!(control(&ui, "combobox").accepted_value(), &UiValue::Null);
    }
}

#[test]
fn rtl_autocomplete_preserves_string_commits_and_ime_across_host_receipts() {
    let mut ui = mount(
        r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Autocomplete } from "@fret_ui/app/core"

extern picked: String

export component Main() {
    col(w: 100%, h: 100%, pad: 16px) {
        Autocomplete(
            value <=> picked,
            label: "Species",
            options: [
                { id: 1u64, label: "Aster", value: "Aster" },
                { id: 2u64, label: "Birch", value: "Birch", disabled: true },
            ],
        )
    }
}
"#,
        &[("picked", "".into())],
    );
    ui.store.set_system_locale(Some("ar"), Direction::Rtl);
    frame(&mut ui);
    let editor = part(&ui, "autocomplete", "input");
    let popup = part(&ui, "autocomplete", "content");
    press(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(editor));
    assert!(ui.tree.resolved_layout_direction(editor).is_rtl());
    assert!(press(&mut ui, KeyCode::Arrow(NavDirection::Down)).consumed);
    let aster = option(&ui, "Aster");
    let birch = option(&ui, "Birch");
    let native = Projection::new(&ui);
    assert!(native.node(birch).is_disabled());
    assert!(!native.node(birch).supports_action(Action::Click));
    active(&ui, editor, Some(aster));
    let click = |ui: &mut FretTester, target| {
        let point = center(ui, target);
        for phase in [
            PointerPhase::Move([0.0; 2]),
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            ui.dispatch(phase.at(PointerId::Mouse, point));
        }
        frame(ui);
    };
    click(&mut ui, birch);
    assert!(ui.take_output().actions().is_empty());
    active(&ui, editor, Some(aster));

    for accepted in [false, true] {
        click(&mut ui, aster);
        let write = commit(&mut ui, "picked", UiValue::from("Aster"));
        assert!(matches!(
            write,
            UiAction::SetPath {
                source_kind: ChangeSource::Mouse,
                ..
            }
        ));
        assert_eq!(
            control(&ui, "autocomplete").accepted_value().as_str(),
            Some("")
        );
        begin_preedit(&mut ui, editor);
        let token = ui.tree.capture_ime_commit(editor).unwrap();
        assert!(press(&mut ui, KeyCode::Enter).consumed);
        assert!(ui.take_output().actions().is_empty());
        active(&ui, editor, Some(aster));
        if accepted {
            accept(&mut ui, &write, UiValue::from("Aster"));
            assert_eq!(
                control(&ui, "autocomplete").accepted_value(),
                &UiValue::from("Aster")
            );
        } else {
            reject(&mut ui, &write);
            assert!(matches!(
                control(&ui, "autocomplete").issue(),
                Some(WriteIssue::Rejected(_))
            ));
            assert_eq!(
                control(&ui, "autocomplete").accepted_value().as_str(),
                Some("")
            );
        }
        assert!(ui.tree.layers().contains(popup));
        active(&ui, editor, Some(aster));
        assert_eq!(
            Projection::new(&ui).node(aster).is_selected(),
            Some(accepted)
        );
        check_preedit(&ui, editor);
        assert_eq!(ui.tree.capture_ime_commit(editor), Some(token));
        assert!(
            ui.dispatch(InputEvent::ImePreedit {
                text: "".into(),
                selection_utf16: None
            })
            .consumed
        );
        frame(&mut ui);
        assert_eq!(ui.tree.marked_range_utf16(editor), None);
        assert!(ui.take_output().actions().is_empty());
    }

    assert!(
        ui.dispatch(InputEvent::TextCommit("Local draft".into()))
            .consumed
    );
    frame(&mut ui);
    active(&ui, editor, None);
    assert_eq!(collection(&ui, editor).filter_query(), "Local draft");
    assert!(press(&mut ui, KeyCode::Enter).consumed);
    let write = commit(&mut ui, "picked", "Local draft".into());
    assert!(matches!(
        write,
        UiAction::SetPath {
            source_kind: ChangeSource::Keyboard,
            ..
        }
    ));
    frame(&mut ui);
    active(&ui, editor, None);
    assert_eq!(
        control(&ui, "autocomplete").accepted_value(),
        &UiValue::from("Aster")
    );
    accept(&mut ui, &write, "Local draft".into());
    ui.pump_until_settled().unwrap();
    active(&ui, editor, None);
    assert_eq!(
        control(&ui, "autocomplete").accepted_value().as_str(),
        Some("Local draft")
    );
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "Local draft");
    assert!(!ui.tree.layers().contains(popup));
    assert!(ui.take_output().actions().is_empty());
}

const SELECT: &str = r#"@fret(1)

import { light } from "@fret_ui/app/themes"

import "@fret_ui/app/core" as app

extern picked: RowKey?

extern locked: Bool

export component Main() {
    col(w: 100%, h: 100%, pad: 16px) {
        app::Select(
            value <=> picked,
            label: "Species",
            options: [
            { id: 1u64, label: "Aster" }, { id: 2u64, label: "Birch", disabled: locked },
            { id: 3u64, label: "Cedar" },
        ],
        )
    }
}
"#;

#[test]
fn select_keeps_a_disabled_selection_and_its_checkmark_while_navigation_skips_it() {
    let mut ui = mount(
        SELECT,
        &[("picked", UiValue::U64(2)), ("locked", false.into())],
    );
    let trigger = part(&ui, "select", "trigger");
    Projection::new(&ui).invoke(&mut ui, trigger);
    let birch = option(&ui, "Birch");
    let aster = option(&ui, "Aster");
    let cedar = option(&ui, "Cedar");
    active(&ui, trigger, Some(birch));
    let contents = ui.tree.children(birch).to_vec();
    let aster_contents = ui.tree.children(aster).to_vec();
    assert_eq!(
        contents.len(),
        2,
        "selected option renders its label and checkmark container"
    );
    assert_eq!(
        aster_contents.len(),
        2,
        "unselected option keeps stable label + checkmark structure without DOM churn"
    );
    let birch_check = contents[1];
    let aster_check = aster_contents[1];
    assert!(
        ui.tree
            .pseudo_state(birch)
            .contains(fret_core::PseudoState::SELECTED)
    );
    assert_eq!(ui.tree.style(birch_check).unwrap().opacity, 1.0);
    assert!(
        !ui.tree
            .pseudo_state(aster)
            .contains(fret_core::PseudoState::SELECTED)
    );
    assert_eq!(ui.tree.style(aster_check).unwrap().opacity, 0.0);

    set(&mut ui, "locked", true);
    assert!(
        ui.tree.is_painted(birch),
        "disabling the selected row hid it: row={:?}, trigger={:?}, overlay={:?}",
        ui.tree.semantic_flags(birch),
        ui.tree.semantic_flags(trigger),
        collection(&ui, trigger).open_state(&ui.tree)
    );
    let found = Finder::Role(SemanticsRole::Option)
        .and(Finder::Label("Birch"))
        .find(&ui.snapshot());
    assert_eq!(
        found,
        [birch],
        "selected option semantics after the change: {:?}",
        ui.tree.semantic_node(birch)
    );
    assert_eq!(ui.tree.children(birch), contents);
    assert!(
        ui.tree
            .pseudo_state(birch)
            .contains(fret_core::PseudoState::SELECTED)
    );
    assert_eq!(ui.tree.style(birch_check).unwrap().opacity, 1.0);
    let native = Projection::new(&ui);
    assert_eq!(native.node(birch).is_selected(), Some(true));
    assert!(native.node(birch).is_disabled());
    assert!(!native.node(birch).supports_action(Action::Click));
    assert_eq!(ui.tree.state_attr(birch, "data-selected"), Some("true"));
    assert!(
        matches!(ui.tree.text_content(part(&ui, "select", "value_label")), Some(fret_core::text::TextContent::Plain(text)) if text == "Birch")
    );
    press(&mut ui, KeyCode::Home);
    active(&ui, trigger, Some(aster));
    press(&mut ui, KeyCode::Arrow(NavDirection::Down));
    active(&ui, trigger, Some(cedar));
    assert!(ui.take_output().actions().is_empty());

    set(&mut ui, "locked", false);
    press(&mut ui, KeyCode::Arrow(NavDirection::Up));
    active(&ui, trigger, Some(birch));
    assert!(
        Projection::new(&ui)
            .node(birch)
            .supports_action(Action::Click)
    );
    assert_eq!(control(&ui, "select").accepted_value(), &UiValue::U64(2));
}

// The official Select has no close_on_select parameter. The Base port is exercised directly.
const PERSISTENT_SELECT: &str = r#"@fret(1)

extern picked: String?

export component Main() {
    col(w: 100%, h: 100%, pad: 16px) {
        select(value <=> picked, close_on_select: false) {
            button(a11y_label: "Species", w: 160px, h: 28px) @wire(headless::Select::Trigger) as part trigger
            col(w: 160px) @wire(headless::Select::Content) as part content {
                text("Aster", item_key: "aster", h: 28px) @wire(headless::Select::Option) as part option
                text("Birch", item_key: "birch", h: 28px) @wire(headless::Select::Option) as part option
            }
        }
    }
}
"#;

#[test]
fn select_keep_open_preserves_authority_on_same_value_veto_and_acceptance() {
    let mut ui = mount(PERSISTENT_SELECT, &[("picked", "aster".into())]);
    let trigger = part(&ui, "select", "trigger");
    let panel = part(&ui, "select", "content");
    focus(&mut ui, trigger);
    press(&mut ui, KeyCode::Enter);
    let aster = option(&ui, "Aster");
    let birch = option(&ui, "Birch");
    press(&mut ui, KeyCode::Enter);
    assert!(ui.take_output().actions().is_empty());
    active(&ui, trigger, Some(aster));
    press(&mut ui, KeyCode::Arrow(NavDirection::Down));
    press(&mut ui, KeyCode::Enter);
    let veto = commit(&mut ui, "picked", "birch".into());
    reject(&mut ui, &veto);
    assert!(matches!(
        control(&ui, "select").issue(),
        Some(WriteIssue::Rejected(_))
    ));
    active(&ui, trigger, Some(birch));
    let native = Projection::new(&ui);
    assert_eq!(native.node(aster).is_selected(), Some(true));
    assert_eq!(native.node(birch).is_selected(), Some(false));

    press(&mut ui, KeyCode::Enter);
    let approved = commit(&mut ui, "picked", "birch".into());
    accept(&mut ui, &approved, "birch".into());
    assert!(ui.tree.layers().contains(panel));
    active(&ui, trigger, Some(birch));
    let native = Projection::new(&ui);
    assert_eq!(native.node(aster).is_selected(), Some(false));
    assert_eq!(native.node(birch).is_selected(), Some(true));
    press(&mut ui, KeyCode::Enter);
    assert!(ui.take_output().actions().is_empty());
    assert!(ui.tree.layers().contains(panel));
}

const REMOTE_TAGS: &str = r#"@fret(1)
import { TagInput, light, AppTokens } from "@fret_ui/app"
extern page: Int
extern current: Int
extern busy: Bool
extern failure: String
extern empty_page: Bool
action retry_search()
action create_tag(String)
export component Main() {
    state picked: List<RowKey> = [1u64, 2u64]
    col(w:100vw,h:100vh,pad:20dp,bg:$AppTokens.surface.base) @theme(apply: light) {
        TagInput(value <=> picked, label: "Project tags", local_filter: false,
            items: empty_page ? [] : page == 0 ? [{id:1u64,label:"Design"}] : [{id:3u64,label:"Build"}],
            selected_items: [{id:1u64,label:"Design"},{id:2u64,label:"Core",removable:false,reason:"Required by policy"}],
            results_revision:page,query_revision:current,loading:busy,load_error:failure) {
            on retry => emit retry_search()
            on create(query) => emit create_tag(query)
        }
    }
}"#;

#[test]
fn remote_tag_matrix_retains_metadata_across_stale_pages_error_retry_and_empty() {
    #[cfg(feature = "golden")]
    let mut sheet = crate::matrix_capture::Sheet::default();
    let mut ui = super::mount_at(
        REMOTE_TAGS,
        &[
            ("page", 0_i64.into()),
            ("current", 0_i64.into()),
            ("busy", false.into()),
            ("failure", "".into()),
            ("empty_page", false.into()),
        ],
        (424., 308.),
        |_| {},
    );
    ui.set_environment(
        fret_data::SurfaceEnvironment::new(ui.viewport(), 96., 1.).with_hud_scale(2.),
    );
    let editor = part(&ui, "combobox", "input");
    focus(&mut ui, editor);
    press(&mut ui, KeyCode::Arrow(NavDirection::Down));
    super::advance(&mut ui, 180);
    let ink = ui.tree.bounds(editor).unwrap();
    let frame_bounds = ui.tree.bounds(ui.tree.parent(editor).unwrap()).unwrap();
    assert!(
        ink.height >= 20. && frame_bounds.y + frame_bounds.height - ink.y - ink.height >= 5.,
        "{ink:?} {frame_bounds:?}"
    );
    let loading = part(&ui, "combobox", "loading");
    let empty = part(&ui, "combobox", "empty");
    assert_eq!(collection(&ui, editor).results_revision(), Some(0));
    assert!(ui.dispatch(InputEvent::TextCommit("b".into())).consumed);
    frame(&mut ui);
    assert_eq!(collection(&ui, editor).query_revision(), 1);
    assert!(collection(&ui, editor).loading());
    set(&mut ui, "current", 1_i64);
    assert!(ui.tree.is_painted(loading));
    assert!(!ui.tree.is_painted(empty));
    #[cfg(feature = "golden")]
    sheet.push(&mut ui);
    set(&mut ui, "page", 1_i64);
    assert_eq!(collection(&ui, editor).results_revision(), Some(1));
    let chips = super::parts(control(&ui, "combobox"), "chip").collect::<Vec<_>>();
    assert_eq!(chips.len(), 2);
    let native = Projection::new(&ui);
    assert_eq!(ui.tree.state_attr(chips[0], "data-label"), Some("Design"));
    assert_eq!(native.node(chips[0]).value(), Some("Design"));
    assert_eq!(
        native.node(chips[1]).description(),
        Some("Required by policy")
    );
    assert!(native.node(chips[1]).is_disabled());
    assert!(
        native
            .node(one(&ui, Finder::Label("Remove Core")))
            .is_disabled()
    );
    let build = option(&ui, "Build");
    active(&ui, editor, Some(build));
    set(&mut ui, "page", 0_i64);
    assert!(collection(&ui, editor).loading());
    assert_eq!(collection(&ui, editor).results_revision(), Some(1));
    press(&mut ui, KeyCode::Enter);
    assert!(ui.take_output().actions().is_empty());
    set(&mut ui, "empty_page", true);
    set(&mut ui, "failure", "Search unavailable");
    set(&mut ui, "page", 1_i64);
    assert!(collection(&ui, editor).results_error());
    assert!(!ui.tree.is_painted(empty));
    assert!(!ui.tree.is_painted(loading));
    let retry = one(
        &ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label("Retry")),
    );
    #[cfg(feature = "golden")]
    sheet.push(&mut ui);
    Projection::new(&ui).invoke(&mut ui, retry);
    assert!(
        matches!(ui.take_output().actions(),[UiAction::Trigger{action,..}] if ui.store.action_interner().resolve(*action)==Some("retry_search"))
    );
    set(&mut ui, "busy", true);
    assert!(ui.tree.is_painted(loading));
    set(&mut ui, "failure", "");
    set(&mut ui, "busy", false);
    assert!(ui.tree.is_painted(empty));
    assert!(!ui.tree.is_painted(loading));
    assert!(chips.iter().all(|&chip| ui.tree.is_painted(chip)));
    #[cfg(feature = "golden")]
    {
        sheet.push(&mut ui);
        sheet.save("taginput-states.png", 3);
    }
    focus(&mut ui, editor);
    assert_eq!(collection(&ui, editor).filter_query(), "b");
    assert!(press(&mut ui, KeyCode::Enter).consumed);
    let actions = ui.take_output().into_actions();
    assert!(
        matches!(actions.as_slice(),[UiAction::Trigger{action,payload:Some(query),..}] if ui.store.action_interner().resolve(*action)==Some("create_tag") && query.as_str()==Some("b")),
        "{actions:?}"
    );
}

#[test]
fn local_tag_create_preserves_the_typed_query() {
    let mut ui = super::mount(
        r#"@fret(1)
import { TagInput } from "@fret_ui/app"
action create_tag(String)
export component Main() {
    state picked: List<RowKey> = []
    TagInput(items:[{id:1u64,label:"Design"}],value <=> picked) {
        on create(query) => emit create_tag(query)
    }
}"#,
        &[],
    );
    let editor = part(&ui, "combobox", "input");
    focus(&mut ui, editor);
    assert!(
        ui.dispatch(InputEvent::TextCommit("Travel".into()))
            .consumed
    );
    frame(&mut ui);
    assert_eq!(collection(&ui, editor).filter_query(), "Travel");
    assert!(press(&mut ui, KeyCode::Enter).consumed);
    let actions = ui.take_output().into_actions();
    assert!(
        matches!(actions.as_slice(),[UiAction::Trigger{action,payload:Some(query),..}] if ui.store.action_interner().resolve(*action)==Some("create_tag") && query.as_str()==Some("Travel")),
        "{actions:?}"
    );
}

#[test]
fn remote_tag_matrix_rejects_stale_aba_pages_and_retries_a_vetoed_removal() {
    let selected = UiValue::List([UiValue::U64(1), UiValue::U64(2)].into());
    let remaining = UiValue::List([UiValue::U64(1)].into());
    let mut ui = mount(
        r#"@fret(1)
import { TagInput } from "@fret_ui/app"
extern picked: List<RowKey>
extern batch: Int
export component Main() {
    TagInput(value <=> picked, local_filter:false, results_revision:batch,
        selected_items:[{id:1u64,label:"Policy",removable:false,reason:"Required"},
                        {id:2u64,label:"Design"}],
        items:batch == 3 ? [{id:3u64,label:"Current"}] : [{id:4u64,label:"Superseded"}])
}"#,
        &[("picked", selected.clone()), ("batch", 0_i64.into())],
    );
    let editor = part(&ui, "combobox", "input");
    focus(&mut ui, editor);
    press(&mut ui, KeyCode::Arrow(NavDirection::Left));
    press(&mut ui, KeyCode::Delete);
    let removal = commit(&mut ui, "picked", remaining.clone());
    let mut announcements = ui.tree.subscribe_a11y_announcements(ui.root());
    for (revision, query) in [(1, "A"), (2, "B"), (3, "A")] {
        if revision > 1 {
            assert!(ui.tree.set_text_selection_utf16(editor, [0, 1]));
        }
        assert!(ui.dispatch(InputEvent::TextCommit(query.into())).consumed);
        frame(&mut ui);
        assert_eq!(collection(&ui, editor).query_revision(), revision);
        assert!(collection(&ui, editor).loading());
        press(&mut ui, KeyCode::Enter);
        assert!(ui.take_output().actions().is_empty());
        assert!(announcements.pull(&ui.tree).is_empty());
    }
    set(&mut ui, "batch", 3_i64);
    active(&ui, editor, Some(option(&ui, "Current")));
    assert_eq!(announcements.pull(&ui.tree).len(), 1);
    for late in [1_i64, 2] {
        set(&mut ui, "batch", late);
        assert_eq!(collection(&ui, editor).results_revision(), Some(3));
        assert!(collection(&ui, editor).loading());
        press(&mut ui, KeyCode::Enter);
        assert!(ui.take_output().actions().is_empty());
        assert!(announcements.pull(&ui.tree).is_empty());
    }
    set(&mut ui, "batch", 3_i64);
    assert!(announcements.pull(&ui.tree).is_empty());
    reject(&mut ui, &removal);
    assert_eq!(control(&ui, "combobox").accepted_value(), &selected);
    assert_eq!(ui.tree.focused(), Some(editor));
    assert_eq!(ui.tree.text_edit(editor).unwrap().draft(), "A");
    assert_eq!(super::parts(control(&ui, "combobox"), "option").count(), 1);
    assert_eq!(super::parts(control(&ui, "combobox"), "chip").count(), 2);
    assert!(ui.tree.set_text_selection_utf16(editor, [0, 0]));
    for expected in ["Design", "Policy"] {
        press(&mut ui, KeyCode::Arrow(NavDirection::Left));
        let chip = ui
            .tree
            .semantic_node(editor)
            .unwrap()
            .active_descendant
            .unwrap();
        assert_eq!(ui.tree.state_attr(chip, "data-label"), Some(expected));
    }
    press(&mut ui, KeyCode::Delete);
    assert!(ui.take_output().actions().is_empty());
    press(&mut ui, KeyCode::Arrow(NavDirection::Right));
    press(&mut ui, KeyCode::Delete);
    let retry = commit(&mut ui, "picked", remaining.clone());
    accept(&mut ui, &retry, remaining);
    assert_eq!(super::parts(control(&ui, "combobox"), "chip").count(), 1);
    assert_eq!(collection(&ui, editor).filter_query(), "A");
    assert_eq!(ui.tree.focused(), Some(editor));
}

#[test]
fn remote_states_are_exclusive_with_only_results_revision_bound() {
    for component in ["TagInput", "Combobox"] {
        let source = r#"@fret(1)
import { COMPONENT } from "@fret_ui/app"
extern page: Int
extern failure: String
extern busy: Bool
extern no_rows: Bool
action again()
export component Main() {
    COMPONENT(local_filter:false, results_revision:page, loading:busy, load_error:failure,
        items:no_rows ? [] : [{id:1u64,label:"Result"}]) { on retry => emit again() }
}"#
        .replace("COMPONENT", component);
        let mut ui = mount(
            &source,
            &[
                ("page", 0_i64.into()),
                ("failure", "".into()),
                ("busy", false.into()),
                ("no_rows", false.into()),
            ],
        );
        let editor = if component == "Combobox" {
            open_combo(&mut ui)
        } else {
            let editor = part(&ui, "combobox", "input");
            focus(&mut ui, editor);
            press(&mut ui, KeyCode::Arrow(NavDirection::Down));
            editor
        };
        let check = |ui: &FretTester, state: &str| {
            let native = Projection::new(ui);
            let nodes = || native.update.nodes.iter().map(|(_, n)| n);
            let loading = state == "loading";
            let failed = state == "error";
            let empty = state == "empty";
            assert_eq!(collection(ui, editor).loading(), loading);
            assert_eq!(collection(ui, editor).results_error(), failed);
            for (name, visible) in [("loading", loading), ("empty", empty)] {
                let node = part(ui, "combobox", name);
                assert_eq!(
                    ui.tree.is_painted(node),
                    visible,
                    "{component} {state} {name}"
                );
                assert_eq!(native.bridge.published_id(node).is_some(), visible);
                if visible {
                    assert_eq!(native.node(node).live(), Some(Live::Polite));
                }
            }
            assert_eq!(
                nodes().filter(|n| n.role() == Role::Alert).count(),
                usize::from(failed),
                "{component} {state}"
            );
            assert_eq!(
                nodes()
                    .filter(|n| n.role() == Role::Button && n.label() == Some("Retry"))
                    .count(),
                usize::from(failed)
            );
            assert_eq!(
                nodes().filter(|n| n.role() == Role::ListBoxOption).count(),
                usize::from(state == "results")
            );
            for row in super::parts(control(ui, "combobox"), "option") {
                assert_eq!(ui.tree.is_painted(row), state == "results");
            }
            if loading || failed {
                assert!(native.node(editor).active_descendant().is_none());
            }
        };
        super::advance(&mut ui, 180);
        check(&ui, "results");
        set(&mut ui, "failure", "Timeout");
        check(&ui, "error");
        let retry = one(
            &ui,
            Finder::Role(SemanticsRole::Button).and(Finder::Label("Retry")),
        );
        Projection::new(&ui).invoke(&mut ui, retry);
        assert!(
            matches!(ui.take_output().actions(),[UiAction::Trigger{action,..}] if ui.store.action_interner().resolve(*action)==Some("again"))
        );
        set(&mut ui, "busy", true);
        check(&ui, "loading");
        set(&mut ui, "busy", false);
        check(&ui, "error");
        focus(&mut ui, editor);
        assert!(ui.dispatch(InputEvent::TextCommit("q".into())).consumed);
        frame(&mut ui);
        assert_eq!(collection(&ui, editor).query_revision(), 1);
        check(&ui, "loading");
        set(&mut ui, "failure", "");
        set(&mut ui, "page", 1_i64);
        check(&ui, "results");
        set(&mut ui, "no_rows", true);
        check(&ui, "empty");
    }
}

#[test]
fn native_tag_create_uses_committed_ime_and_never_infers_remote_from_empty_items() {
    for remote in [false, true] {
        let source = r#"@fret(1)
import { TagInput } from "@fret_ui/app"
action created(String)
export component Main() {
    state tags: List<RowKey> = [7u64]
    TagInput(items:[], remote:REMOTE, value <=> tags) { on create(query) => emit created(query) }
}"#
        .replace("REMOTE", if remote { "true" } else { "false" });
        let mut ui = mount(&source, &[]);
        assert_eq!(
            super::parts(control(&ui, "combobox"), "chip").count(),
            usize::from(remote)
        );
        let input = part(&ui, "combobox", "input");
        focus(&mut ui, input);
        begin_preedit(&mut ui, input);
        press(&mut ui, KeyCode::Enter);
        assert!(ui.take_output().actions().is_empty());
        assert!(ui.dispatch(InputEvent::TextCommit("绿叶".into())).consumed);
        frame(&mut ui);
        assert_eq!(collection(&ui, input).filter_query(), "绿叶");
        press(&mut ui, KeyCode::Enter);
        assert!(
            matches!(ui.take_output().actions(),[UiAction::Trigger{action,payload:Some(value),..}] if ui.store.action_interner().resolve(*action)==Some("created") && value.as_str()==Some("绿叶"))
        );
    }
}

#[test]
fn chip_policy_follows_keys_through_removal_reorder_and_withdrawal() {
    let mut ui = mount(
        r#"@fret(1)
import { TagInput } from "@fret_ui/app"
extern withdrawn: Bool
extern unlocked: Bool
extern picked: List<RowKey>
export component Main() {
    TagInput(items:[],value <=> picked,remove_prefix:"Delete",
        selected_items:unlocked ? [{id:1u64,label:"Free"}] : withdrawn ? [] : [{id:1u64,label:"Core",removable:false,reason:"Policy"},{id:2u64,label:"UI"}])
}"#,
        &[
            ("withdrawn", false.into()),
            ("unlocked", false.into()),
            (
                "picked",
                UiValue::List([2_u64.into(), 7_u64.into(), 1_u64.into()].into()),
            ),
        ],
    );
    let check = |ui: &FretTester, key: u64, name: &str, locked: bool| {
        let keyed = |name| {
            super::parts(control(ui, "combobox"), name)
                .find(|&n| {
                    ui.mounted().unwrap().active_prop(&ui.store, n, "item-key") == Some(key.into())
                })
                .unwrap()
        };
        let (chip, button) = (keyed("chip"), keyed("chip_remove"));
        let access = Projection::new(ui);
        assert_eq!(access.node(chip).value(), Some(name));
        assert_eq!(
            access.node(button).label(),
            Some(format!("Delete {name}").as_str())
        );
        assert_eq!(access.node(button).is_disabled(), locked);
        assert_eq!(access.node(chip).is_disabled(), locked);
        for (icon, shown) in [("lock_icon", locked), ("remove_icon", !locked)] {
            assert_eq!(
                ui.tree
                    .is_painted(ui.tree.find_by_key(button, icon).unwrap()),
                shown,
                "{key} {icon}"
            );
        }
        button
    };
    check(&ui, 1, "Core", true);
    check(&ui, 7, "7", false);
    let remove = check(&ui, 2, "UI", false);
    Projection::new(&ui).invoke(&mut ui, remove);
    let remaining = UiValue::List([7_u64.into(), 1_u64.into()].into());
    let edit = commit(&mut ui, "picked", remaining.clone());
    accept(&mut ui, &edit, remaining);
    set(
        &mut ui,
        "picked",
        UiValue::List([1_u64.into(), 7_u64.into()].into()),
    );
    check(&ui, 1, "Core", true);
    set(&mut ui, "withdrawn", true);
    check(&ui, 1, "1", true);
    set(&mut ui, "unlocked", true);
    check(&ui, 1, "Free", false);
    check(&ui, 7, "7", false);
    assert!(ui.take_output().actions().is_empty());
}

#[test]
fn empty_non_virtual_select_remains_enabled_and_shows_empty_label() {
    let mut ui = mount(
        r#"@fret(1)
import { Select } from "@fret_ui/app/core"
extern picked: RowKey?
export component Main() {
    col(w: 100%, h: 100%, pad: 16px) {
        Select::<RowKey>(
            value <=> picked,
            label: "Empty picker",
            empty_label: "Nothing here",
        )
    }
}"#,
        &[("picked", UiValue::Null)],
    );
    let trigger = part(&ui, "select", "trigger");
    assert!(
        !ui.tree
            .pseudo_state(trigger)
            .contains(fret_core::PseudoState::DISABLED)
    );
    let pt = center(&ui, trigger);
    ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
    frame(&mut ui);
    let empty = part(&ui, "select", "empty");
    assert_eq!(
        ui.tree.text_content(empty).map(|t| t.as_str()),
        Some("Nothing here")
    );
    assert!(ui.tree.eligibility(empty).is_painted());
}

#[test]
fn select_read_only_projects_pseudo_state() {
    let ui = mount(
        r#"@fret(1)
import { Select } from "@fret_ui/app/core"
extern picked: RowKey?
export component Main() {
    col(w: 100%, h: 100%, pad: 16px) {
        Select::<RowKey>(
            value <=> picked,
            label: "Locked",
            read_only: true,
            options: [{ id: 1u64, label: "Alpha" }],
        )
    }
}"#,
        &[("picked", 1u64.into())],
    );
    let trigger = part(&ui, "select", "trigger");
    assert!(
        ui.tree
            .pseudo_state(trigger)
            .contains(fret_core::PseudoState::READ_ONLY)
    );
}

#[test]
fn autocomplete_and_command_palette_render_async_states() {
    let mut ac = mount(
        r#"@fret(1)
import { Autocomplete } from "@fret_ui/app/core"
extern query: String
extern loading: Bool
export component Main() {
    col(w: 100%, h: 100%, pad: 16px) {
        Autocomplete(
            value <=> query,
            open: true,
            loading: loading,
            loading_label: "Fetching…",
            error: "Network offline",
        )
    }
}"#,
        &[("query", "".into()), ("loading", true.into())],
    );
    assert!(ac.tree.node_ids().any(|id| {
        ac.tree
            .text_content(id)
            .is_some_and(|t| t.as_str() == "Fetching…")
    }));
    // Loading suppresses stale error feedback until the request finishes.
    assert!(!ac.tree.node_ids().any(|id| {
        ac.tree
            .text_content(id)
            .is_some_and(|t| t.as_str() == "Network offline")
    }));
    let loading_path = ac.store.path("loading");
    let _ = ac.store.set(loading_path, false.into());
    ac.pump(std::time::Duration::ZERO).unwrap();
    assert!(ac.tree.node_ids().any(|id| {
        ac.tree
            .text_content(id)
            .is_some_and(|t| t.as_str() == "Network offline")
    }));

    let cp = mount(
        r#"@fret(1)
import { CommandPalette } from "@fret_ui/app/core"
extern shown: Bool
export component Main() {
    col(w: 100%, h: 100%, pad: 16px) {
        CommandPalette(
            open <=> shown,
            loading: true,
            error: "Search failed",
            placement_inset: 16dp,
            items: [{ id: 1u64, label: "Publish", disabled: true }],
        )
    }
}"#,
        &[("shown", true.into())],
    );
    assert!(cp.tree.node_ids().any(|id| {
        cp.tree
            .text_content(id)
            .is_some_and(|t| t.as_str() == "Search failed")
    }));
}
