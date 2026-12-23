#![forbid(unsafe_code)]

use super::*;

#[test]
fn toast_viewport_projects_mixed_settlements_onto_each_card_and_message() {
    use fret_base::{Toast, ToastOutcome};

    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { ToastViewport } from "@fret_ui/app"
export component Scene() {
    stack(size: 100%) {
        ToastViewport(tone: .Success, expanded: true)
    }
}"#,
        [400, 300],
    )
    .mount();
    let viewport = ui.base.control(keyed(&ui, "toast_viewport")).unwrap();
    let cases = [
        ("Saved", Some(ToastOutcome::Success), Some("success")),
        ("Upload failed", Some(ToastOutcome::Error), Some("danger")),
        ("Using viewport tone", None, None),
    ];
    for (message, outcome, _) in cases {
        let toast = Toast::new(if outcome.is_some() { "Pending" } else { message }, None);
        let id = ui.base.push_toast(&mut ui.tree, viewport, toast).unwrap();
        if let Some(outcome) = outcome {
            assert!(ui.base.settle_toast(
                &mut ui.tree, viewport, id, outcome, Toast::new(message, None),
            ));
        }
    }
    ui.pump(Duration::from_millis(300)).unwrap();
    for (message, _, tone) in cases {
        let text = required_text(&ui, message);
        let card = ui.tree.parent(text).unwrap();
        assert_eq!(ui.tree.state_attr(card, "data-tone"), tone);
        assert_eq!(ui.tree.state_attr(text, "data-tone"), tone);
    }
    capture_fixture(&mut ui, "toast-mixed-settlements.png");
}

#[test]
fn maximum_pin_wraps_inside_the_editor_without_secret_geometry_changes() {
    for (component, ty) in [("SecretPinInput", "Secret<String>"), ("PinInput", "String")] {
        let source = format!(
            r#"@fret(1)
import {{ {component}, AppTokens, light }} from "@fret_ui/app"
action finished() = "pin.finished"
export component Scene() {{
    state code: {ty} = ""
    col(w: 100%, pad: 4dp, bg: $AppTokens.surface.base) @theme(apply: light) {{
        {component}(value <=> code, length: 64, separator_at: 31, separator: "GROUP") {{ on complete => emit finished() }}
    }}
}}"#
        );
        for scale in [1., 2.] {
            let mut ui = SceneBuilder::new(&source, [240, 1500])
                .font_scale(scale)
                .mount();
            let editor = package_fixtures::field_editor(&ui);
            let outer = required_bounds(&ui, editor);
            capture_fixture(&mut ui, &format!("{component}-{scale}-empty.png"));
            let mut rects = Vec::new();
            for slot in package_fixtures::parts(&ui, "slot").chain([required_text(&ui, "GROUP")]) {
                let r = required_bounds(&ui, slot);
                assert!(
                    r.width >= 20.
                        && r.x >= outer.x - 1.
                        && r.y >= outer.y - 1.
                        && r.x + r.width <= outer.x + outer.width + 1.
                        && r.y + r.height <= outer.y + outer.height + 1.
                        && r.x + r.width <= 240.,
                    "{component} {scale}: {r:?} outside {outer:?}"
                );
                assert!(
                    rects.iter().all(|&old| !rects_overlap(r, old, 0.1)),
                    "{r:?}"
                );
                rects.push(r);
            }
            assert_eq!(rects.len(), 65);
            assert!(ui.tree.set_focus_in(ui.root(), editor));
            ui.dispatch(InputEvent::TextCommit("12345678".repeat(8).into()));
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(required_bounds(&ui, editor), outer);
            assert_eq!(ui.tree.text_edit(editor).unwrap().draft().len(), 64);
            assert_action(&mut ui, "pin.finished", None);
            if ty != "String" {
                assert_eq!(package_fixtures::parts(&ui, "caret").count(), 0);
                for id in package_fixtures::parts(&ui, "slot") {
                    assert_eq!(
                        ui.tree
                            .text_content(ui.tree.children(id)[0])
                            .unwrap()
                            .as_str(),
                        "•"
                    );
                    assert_eq!(ui.tree.state_attr(id, "data-filled"), None);
                }
            }
            capture_fixture(&mut ui, &format!("{component}-{scale}.png"));
        }
    }
}

#[test]
fn autocomplete_only_paints_the_current_feedback() {
    for (loading, revision, error, expected) in [
        (true, 0, "Old", "Wait"),
        (false, 1, "Old", "Wait"),
        (false, 0, "Old", "Old"),
        (false, 0, "", "Empty"),
    ] {
        let source = format!(
            r#"@fret(1)
import {{ Autocomplete }} from "@fret_ui/app"
export component Scene() {{
    state query: String = ""
    Autocomplete(value <=> query, open: true, loading: {loading}, results_revision: {revision}, loading_label: "Wait", error: "{error}", empty_label: "Empty")
}}"#
        );
        let mut ui = SceneBuilder::new(&source, [380, 340]).mount();
        ui.pump_until_settled().unwrap();
        for msg in ["Wait", "Old", "Empty"] {
            assert_eq!(
                find_plain_text(&ui.tree, msg).is_some_and(|node| ui.tree.is_painted(node)),
                msg == expected,
                "{msg} vs {expected}, revision {revision}"
            );
        }
    }
}

#[test]
fn compact_app_targets_in_both_directions() {
    const SOURCE: &str = r##"@fret(1)
import "@fret_ui/app" as app
export component Scene() {
    state code: Secret<String> = ""
    state search: String = "abc"
    state page: Int = 1
    col(w: 100%, pad: 8dp, gap: 6dp,bg:#FFFFFF) @theme(apply: app::compact) {
        app::CheckboxGroup(select_all_label: "A", items: [{id: 1u64,label: "C"}])
        app::Toggle(label: "T",size: .Icon)
        app::ToggleGroup(selected: 1u64, size: .Xs, items: [{id: 1u64,label: "G"},{id: 2u64,label: "H"}])
        app::Input(label: "I")
        app::SearchInput(label: "S")
        app::SearchInput(label: "F", query <=> search)
        app::PasswordInput(label: "P",value <=> code)
        app::PasswordInput(label: "R",value <=> code,allow_reveal: true)
        app::NumberField(value: 2.0)
        app::Rating(count: 3, key: "stars")
        app::Tabs(items: [{id: 1u64,label: "N"}])
        app::Tabs(items: [{id: 1u64,label: "V"}],orientation: .Vertical)
        app::Pagination(page <=> page, page_count: 2)
    }
}"##;
    for dir in [Direction::Ltr, Direction::Rtl] {
        let mut ui = SceneBuilder::new(SOURCE, [540, 1300])
            .pointer_coarse()
            .direction(dir)
            .mount();
        for (name, count) in [("item", 6), ("decrease", 1), ("increase", 1), ("tab", 2)] {
            let mut rects = Vec::new();
            for id in package_fixtures::parts(&ui, name) {
                let r = required_bounds(&ui, id);
                assert!(r.width >= 44. && r.height >= 44., "{name}: {r:?}");
                assert!(rects.iter().all(|&old| !rects_overlap(old, r, 0.1)));
                rects.push(r);
            }
            assert_eq!(rects.len(), count, "{name}");
        }
        for (label, id) in [
            ("A", keyed(&ui, "checkbox_group_all")),
            (
                "T",
                only(
                    &ui,
                    Finder::Label("T").and(Finder::Role(SemanticsRole::Button)),
                ),
            ),
            (
                "Page 2",
                only(
                    &ui,
                    Finder::Label("Page 2").and(Finder::Role(SemanticsRole::Button)),
                ),
            ),
        ] {
            let r = required_bounds(&ui, id);
            assert!(r.width >= 44. && r.height >= 44., "{label}: {r:?}");
        }
        let editors: Vec<_> = package_fixtures::parts(&ui, "input")
            .filter(|&id| ui.tree.text_content(id).is_some())
            .collect();
        for id in &editors {
            assert!(required_bounds(&ui, *id).height >= 44.);
        }
        assert!(editors.len() >= 5, "{editors:?}");
        assert_eq!(
            ui.tree.style(keyed(&ui, "stars")).unwrap().cursor,
            Some(CursorIcon::Default)
        );
        let clear_count = package_fixtures::parts(&ui, "clear")
            .filter(|&id| ui.tree.is_painted(id))
            .count();
        assert_eq!(
            clear_count, 1,
            "only the populated search field has a clear button"
        );
        // Secret editors redact semantic labels. Compare the actual control frames by key.
        for key in ["search_input", "password_input"] {
            let frames: Vec<_> = editors
                .iter()
                .filter(|&&id| ui.tree.key(id) == Some(key))
                .map(|&id| required_bounds(&ui, ui.tree.parent(id).unwrap()).height)
                .collect();
            assert_eq!(frames.len(), 2, "{key}");
            assert_eq!(frames[0], frames[1], "{key}");
        }
        capture_fixture(&mut ui, &format!("targets-{dir:?}.png"));
    }
}

#[test]
fn overlay_triggers_and_navigation_respect_coarse_minima() {
    let source = r#"@fret(1)
import "@fret_ui/app" as app
export component Scene() {
    state page: Int = 1
    col(w: 100%, pad: 8dp, gap: 4dp) @theme(apply: app::compact) {
        app::Accordion(items: [{id: 1u64, label: "A"}],expanded: 1u64)
        app::Collapsible(label: "B", open: false)
        app::Breadcrumb(interactive: true, items: [{id: 1u64, label: "C"},{id: 2u64, label: "D"}])
        app::ConfirmDialog(trigger_label: "E")
        app::AlertDialog(trigger_label: "F")
        app::Dialog(trigger_label: "G")
        app::Sheet(open: false,trigger_label: "H")
        app::Drawer(open: false,trigger_label: "I")
        app::Menu(open: false,trigger_label: "J")
        app::ContextMenu(label: "K")
        app::Popover(trigger_label: "L")
        app::HoverCard(trigger_label: "M")
        app::Carousel(page <=> page, slides: [{id:1u64,label:"1"},{id:2u64,label:"2"}],show_autoplay_toggle: true, autoplay: 5.0)
    }
}"#;
    for dir in [Direction::Ltr, Direction::Rtl] {
        let ui = SceneBuilder::new(source, [540, 1300])
            .pointer_coarse()
            .direction(dir)
            .mount();
        let link = required_bounds(&ui, keyed(&ui, "breadcrumb-link"));
        assert!(link.width >= 44. && link.height >= 44., "{link:?}");
        for (part, min) in [
            ("trigger", 11),
            ("previous", 1),
            ("next", 1),
            ("dot", 2),
            ("autoplay_toggle", 1),
        ] {
            let mut count = 0;
            for id in package_fixtures::parts(&ui, part).filter(|&id| ui.tree.is_painted(id)) {
                let r = required_bounds(&ui, id);
                assert!(
                    r.width >= 44. && r.height >= 44.,
                    "{part} {:?}: {r:?}",
                    ui.tree.semantic_node(id).and_then(|s| s.label.clone())
                );
                count += 1;
            }
            assert!(count >= min, "{part} {count}");
        }
    }
}

#[test]
fn localized_shortcuts_and_required_tags_refresh_on_the_live_form() {
    let source = r#"@fret(1)
import { Kbd, UndoToast, Form, TagInput } from "@fret_ui/app"
export component Scene() {
    state tags: List<RowKey> = []
    col(w:100%, gap: 12dp) {
        Kbd(chord: "Primary+ArrowUp", platform: .Control)
        UndoToast(binding: {chord:{key:"Z",primary:true},mac:true})
        Form(show_submit:true,submit_label:"Save") {
            TagInput(value <=> tags,required:true,items:[{id:1u64,label:"Design"}])
        }
    }
}"#;
    let mut ui = SceneBuilder::new(source, [480, 480]).mount();
    for (locale, arrow, undo, required) in [
        (
            "fr",
            "Contrôle Flèche haut",
            "Commande Z",
            "Ce champ est obligatoire.",
        ),
        (
            "de",
            "Steuerung Pfeil nach oben",
            "Befehlstaste Z",
            "Dieses Feld ist erforderlich.",
        ),
    ] {
        ui.store.set_system_locale(Some(locale), Direction::Ltr);
        ui.pump(Duration::ZERO).unwrap();
        for (cap, spoken) in [("Ctrl+↑", arrow), ("⌘Z", undo)] {
            let id = required_text(&ui, cap);
            assert_eq!(
                ui.tree.semantic_node(id).unwrap().label.as_deref(),
                Some(spoken)
            );
        }
        assert!(
            ui.tree
                .node_ids()
                .any(|id| ui.tree.semantic_node(id).is_some_and(|s| s
                    .properties
                    .as_ref()
                    .is_some_and(|p| p.keyshortcuts.as_deref() == Some("Meta+Z"))))
        );
        ui.click(
            &Finder::Label("Save").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        ui.pump_until_settled().unwrap();
        let id = required_text(&ui, required);
        assert!(ui.tree.is_painted(id));
        assert_eq!(
            ui.tree
                .semantic_error_message_target(ui.tree.focused().unwrap()),
            Some(id)
        );
    }
}

#[test]
fn eager_results_expand_and_list_rows_expose_their_subtitles() {
    let source = r#"@fret(1)
import { CommandPalette, ListRow } from "@fret_ui/app"
export component Scene() {
    col(w:100%) {
        ListRow(title:"Report", subtitle:"Archived")
        ListRow(title:"Report", subtitle:"Shared",item_key:1u64)
        CommandPalette(presentation:.Embedded,open:true,items:[
            {id:1u64,label:"Remove",detail:"Details of a long action that can wrap",disabled:true,disabled_reason:"Reason for disabling this command is missing permissions"},
            {id:2u64,label:"Next"}
        ])
    }
}"#;
    let mut ui = SceneBuilder::new(source, [680, 800]).mount();
    let mut metrics = ViewportMetrics::new([680., 800.]);
    metrics.root_font_size *= 2.;
    ui.set_viewport(metrics);
    ui.pump_until_settled().unwrap();
    let mut rows: Vec<_> = package_fixtures::parts(&ui, "option")
        .map(|id| required_bounds(&ui, id))
        .collect();
    rows.sort_by(|a, b| a.y.total_cmp(&b.y));
    assert_eq!(rows.len(), 2);
    let r = required_bounds(&ui, package_fixtures::part(&ui, "disabled_reason"));
    assert!(
        rows[0].height > 88.
            && r.y + r.height <= rows[0].y + rows[0].height
            && !rects_overlap(rows[0], rows[1], 0.1),
        "{rows:?}, {r:?}"
    );
    for subtitle in ["Archived", "Shared"] {
        assert!(
            ui.tree
                .node_ids()
                .any(|node| ui
                    .tree
                    .semantic_node(node)
                    .is_some_and(|s| s.label.as_deref() == Some("Report")
                        && s.description.as_deref() == Some(subtitle))),
            "{subtitle}"
        );
    }
}

fn assert_contrast(a: [u8; 4], b: [u8; 4]) {
    let ratio = contrast_ratio(pixel_luminance(a), pixel_luminance(b));
    assert!(ratio >= 3., "{a:?} against {b:?}: {ratio}");
}

#[test]
fn invalid_solid_selection_and_keyboard_focus_have_separate_edges() {
    for theme in ["light", "dark", "high_contrast"] {
        let source = format!(
            r#"@fret(1)
import {{ Button, HoldButton, AppTokens, {theme} }} from "@fret_ui/app"
export component Scene() {{
    col(size:100%,pad:18dp,gap:14dp,bg:$AppTokens.surface.base) @theme(apply:{theme}) {{
        Button(label:"Save",aria_invalid:true,selected:true)
        HoldButton(label:"Hold",aria_invalid:true,selected:true)
        Button(label:"Outline",variant:.Outline,aria_invalid:true,selected:true)
    }}
}}"#
        );
        let mut ui = SceneBuilder::new(&source, [240, 220]).mount();
        for label in ["Save", "Hold", "Outline"] {
            let node = only(
                &ui,
                Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
            );
            let r = required_bounds(&ui, node);
            key_down(&mut ui, KeyCode::Tab);
            assert_eq!(ui.tree.focused(), Some(node));
            for pressed in [false, true] {
                if pressed {
                    key_down(&mut ui, KeyCode::Space);
                }
                let image = CpuGoldenRenderer::default().capture(&ui).unwrap().image;
                let x = (r.x + r.width * 0.5) as u32;
                let y = r.y.round() as u32;
                let pixel = |y| image.pixel(x, y).unwrap();
                assert_contrast(pixel(y - 3), pixel(y - 7));
                assert_contrast(pixel(y + 1), pixel(y + 5));
                if !pressed && label == "Save" {
                    save_fixture_capture(&image, &format!("buttons-{theme}.png"));
                }
            }
            ui.dispatch(InputEvent::KeyUp {
                stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
            });
            ui.pump(Duration::ZERO).unwrap();
        }
    }
}

#[test]
fn undo_track_fill_and_panel_have_pairwise_contrast() {
    let source = r#"@fret(1)
import { UndoToast, high_contrast, AppTokens } from "@fret_ui/app"
export component Scene() {
    col(size:100%,pad:12dp,bg:$AppTokens.surface.base) @theme(apply:high_contrast) {
        UndoToast(remaining:0.5,binding:{chord:{key:"Z",primary:true}})
    }
}"#;
    let ui = SceneBuilder::new(source, [440, 180]).mount();
    let r = required_bounds(&ui, keyed(&ui, "remaining_track"));
    let image = CpuGoldenRenderer::default().capture(&ui).unwrap().image;
    save_fixture_capture(&image, "countdown.png");
    let pixel = |x: f32, y: f32| {
        image
            .pixel((r.x + x * r.width) as u32, (r.y + y) as u32)
            .unwrap()
    };
    let (fill, track, panel) = (pixel(0.25, 1.), pixel(0.75, 1.), pixel(0.75, 4.));
    assert_contrast(fill, track);
    assert_contrast(fill, panel);
    assert_contrast(track, panel);
}

#[test]
fn open_menu_and_toast_actions_use_coarse_bounds() {
    let mut ui=SceneBuilder::new(r#"@fret(1)
import { Menu, compact } from "@fret_ui/app"
export component Scene() {
    col(w:100%) @theme(apply:compact) {
        Menu(open:true,items:[{id:1u64,label:"A"},{id:2u64,label:"B",kind:.Checkbox},{id:3u64,label:"C",kind:.Radio,group:"g"},{id:4u64,label:"D",items:[{id:5u64,label:"E"}]}])
    }
}"#,[420,450]).pointer_coarse().mount();
    ui.pump_until_settled().unwrap();
    let mut entries = 0;
    for id in package_fixtures::parts(&ui, "entry").filter(|&id| ui.tree.is_painted(id)) {
        let r = required_bounds(&ui, id);
        assert!(r.height >= 44. && r.width >= 44., "{r:?}");
        entries += 1;
    }
    assert!(entries >= 4, "{entries}");
    let mut ui = SceneBuilder::new(
        r#"@fret(1)
import { ToastViewport, compact } from "@fret_ui/app"
export component Scene() {
    stack(size:100%) @theme(apply:compact) {
        ToastViewport(action_label:"A",expand_label:"B",expanded:true)
    }
}"#,
        [420, 350],
    )
    .pointer_coarse()
    .mount();
    let controller = ui.base.control(keyed(&ui, "toast_viewport")).unwrap();
    for text in ["First", "Second"] {
        let mut toast = fret_base::Toast::new(text, None);
        toast.action = Some(ui.store.action_interner_mut().intern("open"));
        ui.base.push_toast(&mut ui.tree, controller, toast).unwrap();
    }
    ui.pump(Duration::from_millis(300)).unwrap();
    for part in ["toast_action", "toast_dismiss", "trigger"] {
        let node = package_fixtures::parts(&ui, part)
            .find(|&id| ui.tree.is_painted(id))
            .unwrap();
        let r = required_bounds(&ui, node);
        if part == "toast_dismiss" {
            assert_eq!([r.width, r.height], [36.; 2]);
            for dy in [-3., 39.] {
                assert_eq!(ui.tree.hit_test(ui.root(), [r.x + 18., r.y + dy]), Some(node));
            }
        } else {
            assert!(r.width >= 44. && r.height >= 44., "{part}: {r:?}");
        }
    }
}

#[test]
fn autocomplete_waits_for_the_batch_matching_the_edited_query() {
    let source = r#"@fret(1)
import { Autocomplete } from "@fret_ui/app"
extern revision: Int
export component Scene() {
    state query:String = ""
    col(w:380dp, h:280dp,pad:12dp) {
        Autocomplete(
            w: 340dp, value <=> query, open: true, local_filter: false,
            results_revision: revision, loading_label: "Wait", items: [{id: 1u64, label: "Result"}]
        )
    }
}"#;
    let mut store = DataStore::new();
    let revision = store.path("revision");
    assert!(store.set(revision, 0.into()));
    let mut ui = SceneBuilder::new(source, [400, 300]).store(store).mount();
    let input = only(&ui, Finder::Role(SemanticsRole::ComboBox));
    assert!(ui.tree.set_focus_in(ui.root(), input));
    ui.dispatch(InputEvent::TextCommit("abc".into()));
    ui.pump_until_settled().unwrap();
    capture_fixture(&mut ui, "loading.png");
    required_text(&ui, "Wait");
    assert!(find_plain_text(&ui.tree, "Result").is_none());
    assert!(ui.store.set(revision, 1.into()));
    ui.pump_until_settled().unwrap();
    capture_fixture(&mut ui, "results.png");
    required_text(&ui, "Result");
    assert!(find_plain_text(&ui.tree, "Wait").is_none());
}
