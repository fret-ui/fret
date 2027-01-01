use fret_core::{
    NavDirection,
    text::{FontWeight, TextContent},
};

use super::*;

const COLLECTION: &str = r#"@fret(1)
extern readonly enabled: Bool
extern readonly upper_group: Bool
extern readonly search_query: String?
extern readonly batch: Int?
extern readonly busy: Bool
extern readonly failed: Bool
extern chosen: String?
action create_option(String) = "choices.create"
export component Main() {
    col {
        CONTROL(key: "combo", value <=> chosen, EXTRA) {
            CREATE_EVENT
            EDITOR
            col(key: "options", w: 220px) @wire(headless::WIRE_TYPE::Content) as export part content {
                col(key: "empty_group") @wire(headless::WIRE_TYPE::Group) as export part group {
                    text("Empty", key: "empty_heading") @wire(headless::WIRE_TYPE::GroupLabel) as export part group_label
                }
                col(key: "top_group") @wire(headless::WIRE_TYPE::Group) as export part group {
                    frame(key: "top_separator", h: 1px) @wire(headless::WIRE_TYPE::GroupSeparator) as export part group_separator
                    text("Top", key: "top_heading") @wire(headless::WIRE_TYPE::GroupLabel) as export part group_label
                    if upper_group {
                        row(key: "birch", item_key: "birch-projects", w: 220px, h: 26px, hit: .opaque) @wire(headless::WIRE_TYPE::Option) as export part option {
                            text("Birch Projects", key: "birch_label", selectable: false) @wire(headless::WIRE_TYPE::OptionLabel) as export part option_label
                        }
                    }
                }
                col(key: "bottom_group") @wire(headless::WIRE_TYPE::Group) as export part group {
                    frame(key: "bottom_separator", h: 1px) @wire(headless::WIRE_TYPE::GroupSeparator) as export part group_separator
                    text("Bottom", key: "bottom_heading") @wire(headless::WIRE_TYPE::GroupLabel) as export part group_label
                    row(key: "silver", item_key: "silver", w: 220px, h: 26px, hit: .opaque) @wire(headless::WIRE_TYPE::Option) as export part option {
                        text("Silver Birch", key: "silver_label", selectable: false) @wire(headless::WIRE_TYPE::OptionLabel) as export part option_label
                    }
                    row(key: "cafe", item_key: "coffee", disabled: true, w: 220px, h: 26px, hit: .opaque) @wire(headless::WIRE_TYPE::Option) as export part option {
                        text("Café", key: "cafe_label", selectable: false) @wire(headless::WIRE_TYPE::OptionLabel) as export part option_label
                    }
                }
                text("No options", key: "empty") @wire(headless::WIRE_TYPE::Empty) as export part empty
                CREATE_ROW
            }
        }
    }
}
"#;

fn fixture(kind: &str, remote: bool) -> Fixture {
    fixture_source(kind, remote, COLLECTION)
}

fn fixture_source(kind: &str, remote: bool, source: &str) -> Fixture {
    let combo = kind == "combobox";
    let editor = if kind == "select" {
        r#"row(key: "search", w: 220px, h: 26px, hit: .opaque) @wire(headless::WIRE_TYPE::Trigger) as export part trigger"#
    } else {
        r#"text_input(key: "search", w: 220px, h: 26px) @wire(headless::WIRE_TYPE::Input) as export part input"#
    };
    let create_row = r#"row(key: "create_row", w: 220px, h: 26px, hit: .opaque) @wire(headless::WIRE_TYPE::CreateOption) as export part create_option {
        text(key: "create_caption", selectable: false) @wire(headless::WIRE_TYPE::CreateLabel) as export part create_label
    }"#;
    let extra = match (kind, remote) {
        ("select", _) => "query: search_query",
        ("combobox", true) => {
            r#"creatable: enabled, create_label_template: "Add ‹{query}›", local_filter: false, results_revision: batch, loading: busy, error: failed"#
        }
        ("combobox", false) => r#"creatable: enabled, create_label_template: "Add ‹{query}›""#,
        _ => "",
    };
    let source = source
        .replace("CONTROL", kind)
        .replace(", EXTRA", if extra.is_empty() { "" } else { ", EXTRA" })
        .replace("EXTRA", extra)
        .replace("EDITOR", editor)
        .replace("CREATE_ROW", if combo { create_row } else { "" })
        .replace(
            "WIRE_TYPE",
            match kind {
                "select" => "Select",
                "combobox" => "Combobox",
                "autocomplete" => "Autocomplete",
                "command_palette" => "CommandPalette",
                _ => unreachable!("{kind}"),
            },
        )
        .replace(
            "CREATE_EVENT",
            if combo {
                "on create(query) => emit create_option(query)"
            } else {
                ""
            },
        );
    let mut store = DataStore::new();
    for (name, value) in [
        ("enabled", true.into()),
        ("upper_group", true.into()),
        ("batch", 0_i64.into()),
        ("busy", false.into()),
        ("failed", false.into()),
    ] {
        let path = store.path(name);
        assert!(store.set(path, value), "{name}");
    }
    let mut fixture = Fixture::mount(&source, store);
    fixture.open();
    fixture
}

fn editor_query(fixture: &mut Fixture, query: &str) {
    let search = fixture.node("search");
    let len = fixture
        .tree
        .text_edit(search)
        .unwrap()
        .draft()
        .encode_utf16()
        .count();
    assert!(fixture.tree.set_text_selection_utf16(search, [0, len]));
    if query.is_empty() {
        fixture.key(KeyCode::Backspace);
    } else {
        fixture.event(InputEvent::TextCommit(query.into()));
    }
}

fn set(fixture: &mut Fixture, name: &str, value: impl Into<UiValue>) {
    let path = fixture.store.path(name);
    assert!(fixture.store.set(path, value.into()));
    fixture.flush();
}

fn assert_groups(fixture: &Fixture, top: bool, bottom: bool) {
    for (group, visible, first) in [("top", top, true), ("bottom", bottom, !top)] {
        let group_node = fixture.node(&format!("{group}_group"));
        let separator = fixture.node(&format!("{group}_separator"));
        assert_eq!(fixture.tree.is_painted(group_node), visible);
        assert_eq!(fixture.tree.is_painted(separator), visible && !first);
        assert_eq!(
            fixture.tree.state_attr(group_node, "data-group-position"),
            visible.then_some(if first { "first" } else { "subsequent" }),
        );
        if visible {
            let node = fixture.tree.semantic_node(group_node).unwrap();
            assert_eq!(node.role, SemanticsRole::Group);
            assert_eq!(
                node.labelled_by,
                Some(fixture.node(&format!("{group}_heading")))
            );
        }
    }
    assert!(!fixture.tree.is_painted(fixture.node("empty_group")));
}

#[test]
fn combobox_autocomplete_and_select_reproject_groups_and_unicode_match_spans() {
    for kind in ["combobox", "autocomplete", "select"] {
        let mut fixture = fixture(kind, false);
        assert_groups(&fixture, true, true);

        if kind == "select" {
            set(&mut fixture, "search_query", "fé");
        } else {
            editor_query(&mut fixture, "fé");
        }
        assert_groups(&fixture, false, true);
        assert_eq!(
            fixture
                .tree
                .state_attr(fixture.node("cafe"), "data-match-graphemes"),
            Some("2:4")
        );
        match fixture.tree.text_content(fixture.node("cafe_label")) {
            Some(TextContent::Rich(rich)) => {
                assert_eq!(rich.text().as_str(), "Café");
                assert_eq!(rich.spans().len(), 1);
                assert_eq!(&rich.text()[rich.spans()[0].range()], "fé");
                assert_eq!(rich.spans()[0].weight(), Some(FontWeight::new(700.0)));
            }
            other => panic!("{kind}: {other:?}"),
        }

        if kind == "select" {
            set(&mut fixture, "search_query", UiValue::Null);
        } else {
            editor_query(&mut fixture, "");
        }
        assert_groups(&fixture, true, true);
        assert!(matches!(
            fixture.tree.text_content(fixture.node("cafe_label")),
            Some(TextContent::Plain("Café"))
        ));
        set(&mut fixture, "upper_group", false);
        assert_groups(&fixture, false, true);
        set(&mut fixture, "upper_group", true);
        assert_groups(&fixture, true, true);
    }
}

#[test]
fn option_highlights_use_visible_utf8_and_preserve_authored_rich_text() {
    let source = COLLECTION
        .replace(
            r#"item_key: "coffee""#,
            r#"item_key: "coffee", a11y_label: "Coffee Café""#,
        )
        .replace(
            r#"text("Silver Birch","#,
            r#"rich_text(rich([span("Silver "), span("Birch", font_weight: 600)]),"#,
        );
    for kind in ["select", "combobox"] {
        let mut f = fixture_source(kind, false, &source);
        let cafe = f.node("cafe_label");
        let silver = f.node("silver_label");
        for query in ["", "Coffee", "fé", "Birch", ""] {
            if kind == "select" {
                set(&mut f, "search_query", query);
            } else if !query.is_empty()
                || !f
                    .runtime
                    .collection(f.control)
                    .unwrap()
                    .filter_query()
                    .is_empty()
            {
                editor_query(&mut f, query);
            }
            if query == "fé" {
                let Some(TextContent::Rich(text)) = f.tree.text_content(cafe) else {
                    panic!("missing visible match")
                };
                assert_eq!(text.text(), "Café");
                assert_eq!(&text.text()[text.spans()[0].range()], "fé");
            } else {
                assert!(matches!(
                    f.tree.text_content(cafe),
                    Some(TextContent::Plain("Café"))
                ));
            }
            if query == "Coffee" {
                assert!(f.tree.is_painted(f.node("cafe")));
                assert_eq!(
                    f.tree
                        .semantic_node(f.node("cafe"))
                        .unwrap()
                        .label
                        .as_deref(),
                    Some("Coffee Café")
                );
            }
            let Some(TextContent::Rich(text)) = f.tree.text_content(silver) else {
                panic!("authored spans lost")
            };
            assert_eq!(text.text(), "Silver Birch");
            assert!(
                text.spans()
                    .iter()
                    .any(|span| span.weight() == Some(FontWeight::new(600.0)))
            );
        }
    }
}

fn create_actions(fixture: &mut Fixture) -> Vec<(ChangeSource, String)> {
    let create = fixture.store.action_interner_mut().intern("choices.create");
    fixture
        .store
        .publish_frame(&mut fixture.tree, [])
        .unwrap()
        .into_actions()
        .map(|action| match action {
            UiAction::Trigger {
                action,
                source_kind,
                payload: Some(payload),
                ..
            } if action == create => (source_kind, payload.as_str().unwrap().to_owned()),
            other => panic!("unexpected action {other:?}"),
        })
        .collect()
}

#[test]
fn combobox_create_is_an_active_descendant_and_requests_the_same_controlled_action() {
    let mut fixture = fixture("combobox", false);
    assert!(!fixture.tree.is_painted(fixture.node("create_row")));
    editor_query(&mut fixture, "  bir  ");
    let editor = fixture.node("search");
    let create = fixture.node("create_row");
    let active = |fixture: &Fixture| {
        fixture
            .tree
            .semantic_node(editor)
            .unwrap()
            .active_descendant
    };
    for (key, expected) in [
        (KeyCode::Home, "birch"),
        (KeyCode::Arrow(NavDirection::Down), "silver"),
        (KeyCode::Arrow(NavDirection::Down), "create_row"),
        (KeyCode::Arrow(NavDirection::Up), "silver"),
        (KeyCode::End, "create_row"),
    ] {
        fixture.key(key);
        assert_eq!(active(&fixture), Some(fixture.node(expected)), "{expected}");
        let collection = fixture.runtime.collection(fixture.control).unwrap();
        let option = match expected {
            "birch" => Some("birch-projects"),
            "silver" => Some("silver"),
            _ => None,
        };
        assert_eq!(collection.highlighted_key(), option);
        assert_eq!(
            collection.highlighted_value().and_then(UiValue::as_str),
            option
        );
        assert_eq!(collection.highlighted_row_key().is_some(), option.is_some());
    }
    assert_eq!(fixture.tree.state_attr(create, "data-active"), Some("true"));
    let semantics = fixture.tree.semantic_node(create).unwrap();
    assert_eq!(semantics.role, SemanticsRole::Option);
    assert_eq!(semantics.label.as_deref(), Some("Add ‹bir›"));
    assert!(matches!(
        fixture.tree.text_content(fixture.node("create_caption")),
        Some(TextContent::Plain("Add ‹bir›"))
    ));

    fixture.key(KeyCode::Enter);
    assert_eq!(
        create_actions(&mut fixture),
        [(ChangeSource::Keyboard, "bir".into())]
    );
    fixture.flush(); // Host leaves the model as-is.
    fixture.click("create_row");
    assert_eq!(
        create_actions(&mut fixture),
        [(ChangeSource::Mouse, "bir".into())]
    );
    fixture.flush();
    let collection = fixture.runtime.collection(fixture.control).unwrap();
    assert_eq!(collection.filter_query(), "  bir  ");
    assert_eq!(fixture.tree.focused(), Some(editor));
    assert_eq!(active(&fixture), Some(create));
    assert_eq!(
        fixture
            .runtime
            .state(fixture.control)
            .unwrap()
            .accepted_value(),
        &UiValue::Null
    );
    assert!(collection.open_state(&fixture.tree).presented);
}

#[test]
fn combobox_create_requires_an_unmatched_committed_query() {
    let mut fixture = fixture("combobox", false);
    let create = fixture.node("create_row");
    for query in ["  ", "BIRCH-PROJECTS", " cAFÉ ", "COFFEE"] {
        editor_query(&mut fixture, query);
        assert!(!fixture.tree.is_painted(create), "{query}");
    }
    editor_query(&mut fixture, "New label");
    assert!(fixture.tree.is_painted(create));
    assert!(!fixture.tree.is_painted(fixture.node("empty")));
    fixture.key(KeyCode::End);
    fixture.event(InputEvent::ImePreedit {
        text: "あ".into(),
        selection_utf16: None,
    });
    assert!(
        fixture
            .tree
            .marked_range_utf16(fixture.node("search"))
            .is_some()
    );
    fixture.key(KeyCode::Enter);
    assert!(create_actions(&mut fixture).is_empty());

    fixture.event(InputEvent::TextCommit("あ".into()));
    set(&mut fixture, "enabled", false);
    assert!(!fixture.tree.is_painted(create));
    fixture.key(KeyCode::Enter);
    assert!(create_actions(&mut fixture).is_empty());
}

#[test]
fn combobox_create_waits_for_a_current_successful_remote_page() {
    let mut fixture = fixture("combobox", true);
    let create = fixture.node("create_row");
    editor_query(&mut fixture, "new");
    let revision = fixture
        .runtime
        .collection(fixture.control)
        .unwrap()
        .query_revision();
    fixture.key(KeyCode::End);
    fixture.key(KeyCode::Enter);
    assert!(create_actions(&mut fixture).is_empty());
    assert!(!fixture.tree.is_painted(create));
    set(&mut fixture, "busy", true);
    set(&mut fixture, "batch", revision as i64);
    assert!(!fixture.tree.is_painted(create));
    set(&mut fixture, "failed", true);
    set(&mut fixture, "busy", false);
    assert!(!fixture.tree.is_painted(create));
    fixture.key(KeyCode::Enter);
    assert!(create_actions(&mut fixture).is_empty());
    set(&mut fixture, "failed", false);
    assert!(fixture.tree.is_painted(create));
    fixture.key(KeyCode::End);
    fixture.key(KeyCode::Enter);
    assert_eq!(
        create_actions(&mut fixture),
        [(ChangeSource::Keyboard, "new".into())]
    );
}
